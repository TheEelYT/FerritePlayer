use std::{
    io::{self, Cursor, Read, Seek, SeekFrom},
    net::{IpAddr, Ipv6Addr},
    sync::Arc,
    time::Duration,
};

use reqwest::{
    Client, StatusCode,
    dns::{Name, Resolve, Resolving},
    header::{self, HeaderMap, HeaderValue},
    redirect::Policy,
};
use tokio::{runtime::Handle, sync::mpsc, time::timeout};
use tokio_util::sync::CancellationToken;
use url::{Host, Url};

use crate::{Error, MediaStream, Result};

mod budget;
mod icy;
mod proxy;
pub(crate) use budget::TransferBudget;
pub use proxy::WebProxy;
use proxy::{ProxyClient, ProxyResponse};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const CHUNK_BYTES: usize = 16 * 1024;
const QUEUE_CHUNKS: usize = 4;
const MAX_REDIRECTS: usize = 5;
pub(crate) const OPEN_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) struct HttpSource {
    client: WebClient,
}

#[derive(Clone)]
struct WebClient {
    transport: Transport,
    allow_private: bool,
    read_timeout: Duration,
}

#[derive(Clone)]
enum Transport {
    Direct(Client),
    Proxy(ProxyClient),
}

struct Response {
    url: Url,
    body: ResponseBody,
}

enum ResponseBody {
    Direct(reqwest::Response),
    Proxy(ProxyResponse),
}

impl Response {
    fn status(&self) -> StatusCode {
        match &self.body {
            ResponseBody::Direct(response) => response.status(),
            ResponseBody::Proxy(response) => response.status(),
        }
    }

    fn headers(&self) -> &HeaderMap {
        match &self.body {
            ResponseBody::Direct(response) => response.headers(),
            ResponseBody::Proxy(response) => response.headers(),
        }
    }

    fn content_length(&self) -> Option<u64> {
        match &self.body {
            ResponseBody::Direct(response) => response.content_length(),
            ResponseBody::Proxy(response) => response.content_length(),
        }
    }

    async fn chunk(&mut self) -> io::Result<Option<bytes::Bytes>> {
        match &mut self.body {
            ResponseBody::Direct(response) => response.chunk().await.map_err(request_error),
            ResponseBody::Proxy(response) => response.chunk().await,
        }
    }
}

impl WebClient {
    fn new(allow_private: bool, proxy: WebProxy, read_timeout: Duration) -> Result<Self> {
        let transport = if let Some(proxy) = ProxyClient::new(proxy)? {
            Transport::Proxy(proxy)
        } else {
            Transport::Direct(
                Client::builder()
                    .tls_backend_native()
                    .no_proxy()
                    .redirect(Policy::none())
                    .referer(false)
                    .connect_timeout(CONNECT_TIMEOUT)
                    .read_timeout(read_timeout)
                    .pool_max_idle_per_host(0)
                    .dns_resolver(Arc::new(HttpDns { allow_private }))
                    .build()
                    .map_err(request_error)
                    .map_err(|error| Error::Source(error.to_string()))?,
            )
        };
        Ok(Self {
            transport,
            allow_private,
            read_timeout,
        })
    }

    async fn get(&self, mut url: Url, headers: HeaderMap, follow: bool) -> io::Result<Response> {
        let mut headers = headers;
        headers.remove(header::PROXY_AUTHORIZATION);
        let mut redirects = 0;
        loop {
            validate_url(&url, self.allow_private).map_err(io::Error::other)?;
            let body = match &self.transport {
                Transport::Direct(client) => ResponseBody::Direct(
                    client
                        .get(url.clone())
                        .headers(headers.clone())
                        .send()
                        .await
                        .map_err(request_error)?,
                ),
                Transport::Proxy(client) => ResponseBody::Proxy(
                    client
                        .get(
                            &url,
                            headers.clone(),
                            self.allow_private,
                            CONNECT_TIMEOUT,
                            self.read_timeout,
                        )
                        .await?,
                ),
            };
            let response = Response { url, body };
            if !follow
                || !matches!(
                    response.status(),
                    StatusCode::MOVED_PERMANENTLY
                        | StatusCode::FOUND
                        | StatusCode::SEE_OTHER
                        | StatusCode::TEMPORARY_REDIRECT
                        | StatusCode::PERMANENT_REDIRECT
                )
            {
                return Ok(response);
            }
            let Some(location) = response.headers().get(header::LOCATION) else {
                return Ok(response);
            };
            if redirects == MAX_REDIRECTS {
                return Err(io::Error::other("HTTP redirect limit reached"));
            }
            url = location
                .to_str()
                .ok()
                .and_then(|location| response.url.join(location).ok())
                .ok_or_else(|| io::Error::other("invalid HTTP redirect location"))?;
            if response.url.scheme() == "https" && url.scheme() != "https" {
                return Err(io::Error::other("HTTPS redirect to an insecure URL"));
            }
            if url.origin() != response.url.origin() {
                headers.remove(header::AUTHORIZATION);
                headers.remove(header::COOKIE);
            }
            redirects += 1;
        }
    }
}

fn identity_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    headers
}

impl HttpSource {
    pub(crate) fn new(allow_private: bool, proxy: WebProxy) -> Result<Self> {
        Self::with_read_timeout(allow_private, proxy, Duration::from_secs(10))
    }

    fn with_read_timeout(
        allow_private: bool,
        proxy: WebProxy,
        read_timeout: Duration,
    ) -> Result<Self> {
        Ok(Self {
            client: WebClient::new(allow_private, proxy, read_timeout)?,
        })
    }

    pub(crate) async fn open(
        &self,
        input: &str,
        cancel: CancellationToken,
        budget: TransferBudget,
    ) -> Result<MediaStream> {
        budget
            .allow_request()
            .map_err(|error| budget.classify(Error::Io(error)))?;
        if input.len() > 8_192 {
            return Err(Error::Source("HTTP URL exceeds 8 KiB".into()));
        }
        let url = Url::parse(input).map_err(|error| Error::Source(error.to_string()))?;
        let mut headers = identity_headers();
        headers.insert("icy-metadata", HeaderValue::from_static("1"));
        let response = self
            .client
            .get(url, headers, true)
            .await
            .map_err(|error| Error::Source(error.to_string()))?;
        if response.status() != StatusCode::OK {
            return Err(Error::Source(format!(
                "unexpected HTTP status {}",
                response.status()
            )));
        }
        if !identity_encoding(&response) {
            return Err(Error::Source(
                "HTTP audio requires identity encoding".into(),
            ));
        }
        let station = icy::station_name(response.headers());
        let interval = icy::metadata_interval(response.headers())?;
        let identity = HttpIdentity::from_response(&response);
        let body = HttpReader::start(response, cancel.clone(), budget.clone());
        let stream = match (interval, identity) {
            (Some(interval), _) => MediaStream::new(icy::IcyReader::new(body, interval)),
            (None, Some(identity)) => MediaStream::from_http_range(RangeReader {
                body: Some(body),
                identity,
                client: self.client.clone(),
                cancel,
                budget: budget.clone(),
                runtime: Handle::current(),
                position: 0,
            }),
            (None, None) => MediaStream::new(body),
        };
        Ok(stream.with_http(budget, station))
    }
}

fn identity_encoding(response: &Response) -> bool {
    response
        .headers()
        .get_all(header::CONTENT_ENCODING)
        .iter()
        .all(|header| header.as_bytes().eq_ignore_ascii_case(b"identity"))
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct HttpIdentity {
    url: Url,
    etag: HeaderValue,
    length: u64,
}

impl HttpIdentity {
    fn from_response(response: &Response) -> Option<Self> {
        let accepts_bytes = response
            .headers()
            .get_all(header::ACCEPT_RANGES)
            .iter()
            .any(|value| {
                value.to_str().is_ok_and(|value| {
                    value
                        .split(',')
                        .any(|range| range.trim().eq_ignore_ascii_case("bytes"))
                })
            });
        let etag = response.headers().get(header::ETAG)?;
        if !accepts_bytes || !strong_etag(etag) {
            return None;
        }
        Some(Self {
            url: response.url.clone(),
            etag: etag.clone(),
            length: response.content_length()?,
        })
    }

    async fn replace_body(&self, client: &WebClient, start: u64) -> io::Result<Response> {
        let mut headers = identity_headers();
        headers.insert(
            header::RANGE,
            format!("bytes={start}-")
                .parse()
                .map_err(io::Error::other)?,
        );
        headers.insert(header::IF_RANGE, self.etag.clone());
        let response = client.get(self.url.clone(), headers, false).await?;
        let expected_range = format!("bytes {start}-{}/{}", self.length - 1, self.length);
        let headers = response.headers();
        if response.status() != StatusCode::PARTIAL_CONTENT
            || !identity_encoding(&response)
            || headers.contains_key("icy-metaint")
            || headers.get(header::ETAG) != Some(&self.etag)
            || headers
                .get(header::CONTENT_RANGE)
                .map(HeaderValue::as_bytes)
                != Some(expected_range.as_bytes())
            || response
                .content_length()
                .is_some_and(|length| length != self.length - start)
        {
            return Err(io::Error::other(
                "server did not return the requested range of the same audio",
            ));
        }
        Ok(response)
    }
}

fn strong_etag(tag: &HeaderValue) -> bool {
    let bytes = tag.as_bytes();
    (2..=1_024).contains(&bytes.len())
        && bytes.first() == Some(&b'"')
        && bytes.last() == Some(&b'"')
        && bytes[1..bytes.len() - 1]
            .iter()
            .all(|&byte| matches!(byte, 0x21 | 0x23..=0x7e | 0x80..=0xff))
}

pub(crate) struct RangeReader {
    body: Option<HttpReader>,
    identity: HttpIdentity,
    client: WebClient,
    cancel: CancellationToken,
    budget: TransferBudget,
    runtime: Handle,
    position: u64,
}

impl RangeReader {
    pub(crate) fn identity(&self) -> &HttpIdentity {
        &self.identity
    }
}

impl Read for RangeReader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let remaining = self.identity.length - self.position;
        let limit = (output.len() as u64).min(remaining) as usize;
        if limit == 0 {
            return Ok(0);
        }
        let body = self.body.as_mut().ok_or(io::ErrorKind::UnexpectedEof)?;
        let count = body.read(&mut output[..limit])?;
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for RangeReader {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let next = match position {
            SeekFrom::Start(start) => Some(start),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
            SeekFrom::End(offset) => self.identity.length.checked_add_signed(offset),
        }
        .filter(|&next| next <= self.identity.length)
        .ok_or(io::ErrorKind::InvalidInput)?;

        self.body = if next == self.identity.length {
            None
        } else {
            // Seek runs on a blocking media worker. Requests and body transport
            // still execute through the Tokio runtime and honor cancellation.
            Some(self.runtime.block_on(async {
                self.budget.allow_request()?;
                let response = tokio::select! {
                    biased;
                    _ = self.cancel.cancelled() => return Err(io::Error::other("HTTP seek cancelled")),
                    response = timeout(OPEN_TIMEOUT, self.identity.replace_body(&self.client, next)) => {
                        response.map_err(|_| io::ErrorKind::TimedOut)??
                    }
                };
                Ok::<_, io::Error>(HttpReader::start(response, self.cancel.clone(), self.budget.clone()))
            })?)
        };
        self.position = next;
        Ok(next)
    }
}

async fn fetch(
    mut response: Response,
    send: mpsc::Sender<io::Result<Vec<u8>>>,
    cancel: CancellationToken,
    budget: TransferBudget,
) {
    // Backpressure comes from the decoder. Unblock its synchronous reader on cancellation.
    tokio::select! {
        biased;
        _ = cancel.cancelled() => {}
        _ = send.closed() => {}
        _ = async {
            loop {
                match response.chunk().await {
                    Ok(Some(chunk)) => {
                        let admitted = budget.admit(chunk.len());
                        if admitted < chunk.len() {
                            // Close the origin before waiting on a full decoder queue.
                            drop(response);
                            if queue_body(&send, &chunk[..admitted]).await {
                                let _ = send.send(Err(budget.error())).await;
                            }
                            return;
                        }
                        if !queue_body(&send, &chunk).await {
                            return;
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        let _ = send.send(Err(error)).await;
                        break;
                    }
                }
            }
        } => {}
    }
}

async fn queue_body(send: &mpsc::Sender<io::Result<Vec<u8>>>, data: &[u8]) -> bool {
    for bytes in data.chunks(CHUNK_BYTES) {
        if send.send(Ok(bytes.to_vec())).await.is_err() {
            return false;
        }
    }
    true
}

struct HttpReader {
    recv: mpsc::Receiver<io::Result<Vec<u8>>>,
    current: Cursor<Vec<u8>>,
}

impl HttpReader {
    fn start(response: Response, cancel: CancellationToken, budget: TransferBudget) -> Self {
        let (send, recv) = mpsc::channel(QUEUE_CHUNKS);
        tokio::spawn(fetch(response, send, cancel, budget));
        Self {
            recv,
            current: Cursor::new(Vec::new()),
        }
    }
}

impl Read for HttpReader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        loop {
            let read = self.current.read(output)?;
            if read != 0 {
                return Ok(read);
            }
            let Some(chunk) = self.recv.blocking_recv() else {
                return Ok(0);
            };
            self.current = Cursor::new(chunk?);
        }
    }
}

struct HttpDns {
    allow_private: bool,
}

impl Resolve for HttpDns {
    fn resolve(&self, name: Name) -> Resolving {
        let allow_private = self.allow_private;
        Box::pin(async move {
            // The client connects to these validated addresses directly.
            let addresses = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                .take(32)
                .filter(move |address| allow_private || public_ip(address.ip()))
                .collect::<Vec<_>>();
            if addresses.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "no allowed HTTP destination",
                )
                .into());
            }
            Ok(Box::new(addresses.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

fn validate_url(url: &Url, allow_private: bool) -> std::result::Result<(), &'static str> {
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("expected an HTTP(S) URL without user information");
    }
    if !allow_private {
        let allowed = match url.host() {
            Some(Host::Ipv4(ip)) => public_ip(IpAddr::V4(ip)),
            Some(Host::Ipv6(ip)) => public_ip(IpAddr::V6(ip)),
            Some(Host::Domain(host)) => host.trim_end_matches('.').contains('.'),
            None => false,
        };
        if !allowed {
            return Err("non-public HTTP destination denied");
        }
    }
    Ok(())
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, d] = ip.octets();
            if (a, b, c, d) == (168, 63, 129, 16) {
                return false; // Azure platform virtual IP
            }
            !matches!(
                (a, b, c),
                (0 | 10 | 127 | 224..=255, _, _)
                    | (100, 64..=127, _)
                    | (169, 254, _)
                    | (172, 16..=31, _)
                    | (192, 0, 0 | 2)
                    | (192, 88, 99)
                    | (192, 168, _)
                    | (198, 18 | 19, _)
                    | (198, 51, 100)
                    | (203, 0, 113)
            )
        }
        IpAddr::V6(ip) => public_ipv6(ip),
    }
}

fn public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(ip) = ip.to_ipv4_mapped() {
        return public_ip(IpAddr::V4(ip));
    }
    let [first, second, ..] = ip.segments();
    (0x2000..=0x3fff).contains(&first)
        && !matches!(
            (first, second),
            (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, _)
        )
}

fn request_error(error: reqwest::Error) -> io::Error {
    io::Error::other(error.without_url())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn range_bodies_share_one_transfer_budget() {
        use std::num::NonZeroU64;

        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };

        timeout(Duration::from_secs(5), async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let url = format!("http://{}/audio", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                for (expected_range, response) in [
                    (false, "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nETag: \"range\"\r\nContent-Length: 8\r\nConnection: close\r\n\r\n12345678"),
                    (true, "HTTP/1.1 206 Partial Content\r\nETag: \"range\"\r\nContent-Range: bytes 4-7/8\r\nContent-Length: 4\r\nConnection: close\r\n\r\n5678"),
                ] {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut header = Vec::new();
                    while !header.ends_with(b"\r\n\r\n") {
                        assert!(header.len() < 8192);
                        header.push(socket.read_u8().await.unwrap());
                    }
                    let request = String::from_utf8(header).unwrap().to_ascii_lowercase();
                    assert_eq!(request.contains("range: bytes=4-"), expected_range);
                    socket.write_all(response.as_bytes()).await.unwrap();
                }
            });
            let source = HttpSource::new(true, WebProxy::Direct).unwrap();
            let mut media = source.open(
                &url,
                CancellationToken::new(),
                TransferBudget::new(NonZeroU64::new(10)),
            ).await.unwrap();
            tokio::task::spawn_blocking(move || {
                let mut full = [0; 8];
                let mut filled = 0;
                while filled != full.len() {
                    let count = media.read(&mut full[filled..]).unwrap();
                    assert_ne!(count, 0);
                    filled += count;
                }
                assert_eq!(&full, b"12345678");
                assert_eq!(media.seek(SeekFrom::Start(4)).unwrap(), 4);
                let mut partial = [0; 2];
                let mut filled = 0;
                while filled != partial.len() {
                    let count = media.read(&mut partial[filled..]).unwrap();
                    assert_ne!(count, 0);
                    filled += count;
                }
                assert_eq!(&partial, b"56");
                assert!(matches!(
                    media.read(&mut partial).unwrap_err().get_ref().unwrap().downcast_ref::<Error>(),
                    Some(Error::HttpByteLimit { limit: 10 })
                ));
            }).await.unwrap();
            server.await.unwrap();
        }).await.unwrap();
    }

    #[tokio::test]
    async fn a_stalled_http_body_times_out() {
        use tokio::{io::AsyncWriteExt, net::TcpListener};

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/tone", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            std::future::pending::<()>().await;
        });
        let source =
            HttpSource::with_read_timeout(true, WebProxy::Direct, Duration::from_millis(100))
                .unwrap();
        let mut audio = source
            .open(&url, CancellationToken::new(), TransferBudget::default())
            .await
            .unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            tokio::task::spawn_blocking(move || audio.read(&mut [0; 1])),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(result.is_err());
        let error = result.unwrap_err();
        assert!(
            error
                .get_ref()
                .and_then(|source| source.downcast_ref::<reqwest::Error>())
                .unwrap()
                .is_timeout()
        );
        server.abort();
    }

    #[test]
    fn rejects_non_public_literals_and_non_web_urls() {
        for url in [
            "http://127.1/a",
            "http://2130706433/a",
            "http://169.254.169.254/a",
            "http://100.64.0.2/a",
            "http://168.63.129.16/a",
            "http://[::ffff:127.0.0.1]/a",
            "http://[fc00::1]/a",
            "http://[2001:db8::1]/a",
            "http://localhost/a",
            "file:///a.wav",
            "https://user:pass@example.com/a",
        ] {
            assert!(
                validate_url(&Url::parse(url).unwrap(), false).is_err(),
                "{url}"
            );
        }
        assert!(validate_url(&Url::parse("https://example.com/a").unwrap(), false).is_ok());
        assert!(validate_url(&Url::parse("http://127.0.0.1/a").unwrap(), true).is_ok());
    }
}
