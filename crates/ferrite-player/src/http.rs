use std::{
    io::{self, Cursor, Read, Seek, SeekFrom},
    net::{IpAddr, Ipv6Addr},
    sync::Arc,
    time::Duration,
};

use reqwest::{
    Client, Response, StatusCode,
    dns::{Name, Resolve, Resolving},
    header::{self, HeaderValue},
    redirect::Policy,
};
use tokio::{runtime::Handle, sync::mpsc, time::timeout};
use tokio_util::sync::CancellationToken;
use url::{Host, Url};

use crate::{Error, MediaStream, Result};

const CHUNK_BYTES: usize = 16 * 1024;
const QUEUE_CHUNKS: usize = 4;
const MAX_REDIRECTS: usize = 5;
pub(crate) const OPEN_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) struct HttpSource {
    client: Client,
    range_client: Client,
    allow_private: bool,
}

impl HttpSource {
    pub(crate) fn new(allow_private: bool) -> Result<Self> {
        Self::with_read_timeout(allow_private, Duration::from_secs(10))
    }

    fn with_read_timeout(allow_private: bool, read_timeout: Duration) -> Result<Self> {
        let redirects = Policy::custom(move |attempt| {
            if attempt.previous().len() > MAX_REDIRECTS {
                return attempt.error("HTTP redirect limit reached");
            }
            if let Err(reason) = validate_url(attempt.url(), allow_private) {
                return attempt.error(reason);
            }
            if attempt
                .previous()
                .last()
                .is_some_and(|previous| previous.scheme() == "https")
                && attempt.url().scheme() != "https"
            {
                return attempt.error("HTTPS redirect to an insecure URL");
            }
            attempt.follow()
        });
        let build = |policy| {
            Client::builder()
                .tls_backend_native()
                .no_proxy()
                .redirect(policy)
                .referer(false)
                .connect_timeout(Duration::from_secs(5))
                .read_timeout(read_timeout)
                .pool_max_idle_per_host(0)
                .dns_resolver(Arc::new(HttpDns { allow_private }))
                .build()
                .map_err(request_error)
        };
        Ok(Self {
            client: build(redirects)?,
            // Keep a validator tied to the final URL from the initial request.
            range_client: build(Policy::none())?,
            allow_private,
        })
    }

    pub(crate) async fn open(&self, input: &str, cancel: CancellationToken) -> Result<MediaStream> {
        if input.len() > 8_192 {
            return Err(Error::Source("HTTP URL exceeds 8 KiB".into()));
        }
        let url = Url::parse(input).map_err(|error| Error::Source(error.to_string()))?;
        validate_url(&url, self.allow_private).map_err(|reason| Error::Source(reason.into()))?;
        let response = self
            .client
            .get(url)
            .header(header::ACCEPT_ENCODING, "identity")
            .send()
            .await
            .map_err(request_error)?
            .error_for_status()
            .map_err(request_error)?;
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
        let identity = HttpIdentity::from_response(&response);
        let body = HttpReader::start(response, cancel.clone());
        Ok(match identity {
            Some(identity) => MediaStream::from_http_range(RangeReader {
                body: Some(body),
                identity,
                client: self.range_client.clone(),
                cancel,
                runtime: Handle::current(),
                position: 0,
            }),
            None => MediaStream::new(body),
        })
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
            url: response.url().clone(),
            etag: etag.clone(),
            length: response.content_length()?,
        })
    }

    async fn replace_body(&self, client: &Client, start: u64) -> io::Result<Response> {
        let response = client
            .get(self.url.clone())
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::RANGE, format!("bytes={start}-"))
            .header(header::IF_RANGE, self.etag.clone())
            .send()
            .await
            .map_err(|error| io::Error::other(error.without_url()))?;
        let expected_range = format!("bytes {start}-{}/{}", self.length - 1, self.length);
        let headers = response.headers();
        if response.status() != StatusCode::PARTIAL_CONTENT
            || !identity_encoding(&response)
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
    client: Client,
    cancel: CancellationToken,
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
                let response = tokio::select! {
                    biased;
                    _ = self.cancel.cancelled() => return Err(io::Error::other("HTTP seek cancelled")),
                    response = timeout(OPEN_TIMEOUT, self.identity.replace_body(&self.client, next)) => {
                        response.map_err(|_| io::ErrorKind::TimedOut)??
                    }
                };
                Ok::<_, io::Error>(HttpReader::start(response, self.cancel.clone()))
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
                        for bytes in chunk.chunks(CHUNK_BYTES) {
                            if send.send(Ok(bytes.to_vec())).await.is_err() {
                                return;
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        let _ = send.send(Err(io::Error::other(error.without_url()))).await;
                        break;
                    }
                }
            }
        } => {}
    }
}

struct HttpReader {
    recv: mpsc::Receiver<io::Result<Vec<u8>>>,
    current: Cursor<Vec<u8>>,
}

impl HttpReader {
    fn start(response: Response, cancel: CancellationToken) -> Self {
        let (send, recv) = mpsc::channel(QUEUE_CHUNKS);
        tokio::spawn(fetch(response, send, cancel));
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

fn request_error(error: reqwest::Error) -> Error {
    Error::Source(error.without_url().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let source = HttpSource::with_read_timeout(true, Duration::from_millis(100)).unwrap();
        let mut audio = source.open(&url, CancellationToken::new()).await.unwrap();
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
