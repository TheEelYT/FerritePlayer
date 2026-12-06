use std::{
    env, io,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::{Method, Request, Response, body::Incoming, client::conn::http1, upgrade};
use hyper_util::rt::TokioIo;
use ipnet::IpNet;
use percent_encoding::percent_decode_str;
use reqwest::{
    StatusCode,
    header::{self, HeaderMap, HeaderValue},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpStream, lookup_host},
    task::JoinHandle,
    time::timeout,
};
use url::{Host, Position, Url};

use crate::{Error, Result};

use super::public_ip;

/// Selects routing for FerritePlayer's HTTP(S) requests.
pub enum WebProxy {
    /// Ignore environment proxies and connect directly.
    Direct,
    /// Read the standard HTTP_PROXY, HTTPS_PROXY, ALL_PROXY and NO_PROXY
    /// environment variables and their lowercase forms at manager creation.
    FromEnvironment,
    /// Route both schemes through this operator-configured HTTP(S) proxy.
    /// The URL can include credentials for Basic proxy authentication.
    Url(String),
}

#[derive(Clone)]
pub(super) struct ProxyClient(Arc<ProxySettings>);

struct ProxySettings {
    http: Option<Endpoint>,
    https: Option<Endpoint>,
    exclusions: Vec<Exclusion>,
    tls: tokio_native_tls::TlsConnector,
}

struct Endpoint {
    host: String,
    port: u16,
    https: bool,
    authorization: Option<HeaderValue>,
}

enum Exclusion {
    All,
    Domain(String),
    Network(IpNet),
}

impl ProxyClient {
    pub(super) fn new(config: WebProxy) -> Result<Option<Self>> {
        Self::with_environment(config, |name| match env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(env::VarError::NotUnicode(_)) => {
                Err(Error::InvalidConfig("proxy environment value is not UTF-8"))
            }
        })
    }

    fn with_environment(
        config: WebProxy,
        read: impl Fn(&str) -> Result<Option<String>>,
    ) -> Result<Option<Self>> {
        let get = |upper, lower| {
            if let Some(value) = read(upper)?.filter(|value| !value.trim().is_empty()) {
                Ok::<_, Error>(Some(value))
            } else {
                Ok(read(lower)?.filter(|value| !value.trim().is_empty()))
            }
        };
        let (http, https) = match config {
            WebProxy::Direct => return Ok(None),
            WebProxy::Url(url) => (Some(url.clone()), Some(url)),
            WebProxy::FromEnvironment => {
                let all = get("ALL_PROXY", "all_proxy")?;
                (
                    get("HTTP_PROXY", "http_proxy")?.or_else(|| all.clone()),
                    get("HTTPS_PROXY", "https_proxy")?.or(all),
                )
            }
        };
        if http.is_none() && https.is_none() {
            return Ok(None);
        }
        let http = http.as_deref().map(Endpoint::parse).transpose()?;
        let https = https.as_deref().map(Endpoint::parse).transpose()?;
        let exclusions = get("NO_PROXY", "no_proxy")?
            .as_deref()
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(Exclusion::parse)
            .collect::<Result<_>>()?;
        let tls = native_tls::TlsConnector::new()
            .map_err(|_| Error::InvalidConfig("could not initialize proxy TLS"))?
            .into();
        Ok(Some(Self(Arc::new(ProxySettings {
            http,
            https,
            exclusions,
            tls,
        }))))
    }

    pub(super) async fn get(
        &self,
        url: &Url,
        mut headers: HeaderMap,
        allow_private: bool,
        connect_timeout: Duration,
        read_timeout: Duration,
    ) -> io::Result<ProxyResponse> {
        let endpoint = self.route(url)?;
        let io = timeout(connect_timeout, self.connect(endpoint, url, allow_private))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "web proxy tunnel timed out"))??;

        headers.insert(
            header::HOST,
            url[Position::BeforeHost..Position::AfterPort]
                .parse()
                .map_err(|_| io::Error::other("invalid web origin authority"))?,
        );
        headers.insert(header::CONNECTION, HeaderValue::from_static("close"));
        let mut request = Request::get(&url[Position::BeforePath..Position::AfterQuery])
            .body(Empty::<Bytes>::new())
            .map_err(|_| io::Error::other("invalid web request target"))?;
        *request.headers_mut() = headers;
        let (response, connection) = timeout(read_timeout, send(io, request))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "proxied response timed out"))??;
        Ok(ProxyResponse {
            response,
            connection,
            read_timeout,
        })
    }

    fn route(&self, url: &Url) -> io::Result<&Endpoint> {
        let endpoint = match url.scheme() {
            "http" => self.0.http.as_ref(),
            "https" => self.0.https.as_ref(),
            _ => None,
        }
        .ok_or_else(|| {
            io::Error::other("web proxy is configured without a route for this scheme")
        })?;
        if self.0.exclusions.iter().any(|rule| rule.matches(url)) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "NO_PROXY conflicts with required web proxy routing",
            ));
        }
        Ok(endpoint)
    }

    async fn connect(&self, endpoint: &Endpoint, url: &Url, allow_private: bool) -> io::Result<Io> {
        let addresses = origin_addresses(url, allow_private).await?;
        // CONNECT always carries a validated IP rather than a DNS name.
        // In particular, the proxy cannot resolve the origin a second time.
        let mut rejection = None;
        for address in addresses {
            match self.tunnel(endpoint, address).await {
                Ok(io) => {
                    if url.scheme() == "https" {
                        let name = host_name(url)?;
                        let tls = self.0.tls.connect(name, io).await.map_err(|_| {
                            io::Error::other("HTTPS origin TLS verification or handshake failed")
                        })?;
                        return Ok(Box::new(tls));
                    }
                    return Ok(io);
                }
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Err(error),
                Err(error) => rejection = Some(error),
            }
        }
        Err(rejection.unwrap_or_else(|| io::Error::other("no usable web proxy tunnel")))
    }

    async fn tunnel(&self, endpoint: &Endpoint, address: SocketAddr) -> io::Result<Io> {
        let socket = TcpStream::connect((endpoint.host.as_str(), endpoint.port))
            .await
            .map_err(|_| io::Error::other("could not connect to the web proxy"))?;
        let io: Io = if endpoint.https {
            let socket = self
                .0
                .tls
                .connect(&endpoint.host, socket)
                .await
                .map_err(|_| io::Error::other("web proxy TLS verification or handshake failed"))?;
            Box::new(socket)
        } else {
            Box::new(socket)
        };
        let authority = address.to_string();
        let mut builder = Request::builder()
            .method(Method::CONNECT)
            .uri(&authority)
            .header(header::HOST, &authority);
        if let Some(auth) = &endpoint.authorization {
            builder = builder.header(header::PROXY_AUTHORIZATION, auth);
        }
        let request = builder
            .body(Empty::<Bytes>::new())
            .map_err(|_| io::Error::other("invalid proxy tunnel target"))?;
        let (response, _connection) = send(io, request).await?;
        if response.status() == StatusCode::PROXY_AUTHENTICATION_REQUIRED {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "web proxy authentication failed",
            ));
        }
        if !response.status().is_success() {
            return Err(io::Error::other(format!(
                "web proxy rejected CONNECT with status {}",
                response.status().as_u16()
            )));
        }
        let upgraded = upgrade::on(response)
            .await
            .map_err(|_| io::Error::other("web proxy did not open the CONNECT tunnel"))?;
        Ok(Box::new(TokioIo::new(upgraded)))
    }
}

impl Endpoint {
    fn parse(text: &str) -> Result<Self> {
        let invalid = || {
            Error::InvalidConfig("expected an HTTP(S) proxy URL with no path, query or fragment")
        };
        let url = Url::parse(text.trim()).map_err(|_| invalid())?;
        if !matches!(url.scheme(), "http" | "https")
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(invalid());
        }
        let host = host_name(&url).map_err(|_| invalid())?.to_owned();
        let port = url
            .port_or_known_default()
            .filter(|port| *port != 0)
            .ok_or_else(invalid)?;
        let authorization = if url.username().is_empty() && url.password().is_none() {
            None
        } else {
            let bad_auth = || Error::InvalidConfig("invalid web proxy credentials");
            let user = percent_decode_str(url.username())
                .decode_utf8()
                .map_err(|_| bad_auth())?;
            let pass = percent_decode_str(url.password().unwrap_or_default())
                .decode_utf8()
                .map_err(|_| bad_auth())?;
            if user.contains(':') || user.chars().chain(pass.chars()).any(char::is_control) {
                return Err(bad_auth());
            }
            let mut auth: HeaderValue =
                format!("Basic {}", STANDARD.encode(format!("{user}:{pass}")))
                    .parse()
                    .map_err(|_| bad_auth())?;
            auth.set_sensitive(true);
            Some(auth)
        };
        Ok(Self {
            host,
            port,
            https: url.scheme() == "https",
            authorization,
        })
    }
}

impl Exclusion {
    fn parse(value: &str) -> Result<Self> {
        if value == "*" {
            return Ok(Self::All);
        }
        if let Ok(network) = value.parse::<IpNet>() {
            return Ok(Self::Network(network));
        }
        if let Ok(ip) = value
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
        {
            return Ok(Self::Network(ip.into()));
        }
        match Host::parse(value.trim_matches('.')) {
            Ok(Host::Domain(host)) if !host.is_empty() && !host.contains('*') => {
                Ok(Self::Domain(host))
            }
            _ => Err(Error::InvalidConfig("invalid NO_PROXY entry")),
        }
    }

    fn matches(&self, url: &Url) -> bool {
        match (self, url.host()) {
            (Self::All, _) => true,
            (Self::Domain(domain), Some(Host::Domain(host))) => {
                let host = host.trim_end_matches('.');
                host == domain
                    || host
                        .strip_suffix(domain)
                        .is_some_and(|prefix| prefix.ends_with('.'))
            }
            (Self::Network(network), Some(Host::Ipv4(ip))) => network.contains(&IpAddr::V4(ip)),
            (Self::Network(network), Some(Host::Ipv6(ip))) => network.contains(&IpAddr::V6(ip)),
            _ => false,
        }
    }
}

fn host_name(url: &Url) -> io::Result<&str> {
    url.host_str()
        .map(|host| host.trim_start_matches('[').trim_end_matches(']'))
        .ok_or_else(|| io::Error::other("web host is missing"))
}

async fn origin_addresses(url: &Url, allow_private: bool) -> io::Result<Vec<SocketAddr>> {
    let port = url
        .port_or_known_default()
        .ok_or_else(|| io::Error::other("web origin port is missing"))?;
    let addresses: Vec<_> = lookup_host((host_name(url)?, port))
        .await
        .map_err(|_| io::Error::other("could not resolve the web origin"))?
        .take(32)
        .filter(|address| allow_private || public_ip(address.ip()))
        .collect();
    if addresses.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "no allowed HTTP destination",
        ));
    }
    Ok(addresses)
}

trait AsyncIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncIo for T {}
type Io = Box<dyn AsyncIo>;

struct ConnectionTask(JoinHandle<()>);

impl Drop for ConnectionTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn send(
    io: Io,
    request: Request<Empty<Bytes>>,
) -> io::Result<(Response<Incoming>, ConnectionTask)> {
    let mut builder = http1::Builder::new();
    builder.max_buf_size(32 * 1024);
    let (mut sender, connection) = builder
        .handshake(TokioIo::new(io))
        .await
        .map_err(|_| io::Error::other("proxied HTTP connection setup failed"))?;
    let task = ConnectionTask(tokio::spawn(async move {
        let _ = connection.with_upgrades().await;
    }));
    let response = sender
        .send_request(request)
        .await
        .map_err(|_| io::Error::other("proxied HTTP request failed"))?;
    Ok((response, task))
}

pub(super) struct ProxyResponse {
    response: Response<Incoming>,
    connection: ConnectionTask,
    read_timeout: Duration,
}

impl ProxyResponse {
    pub(super) fn status(&self) -> StatusCode {
        self.response.status()
    }

    pub(super) fn headers(&self) -> &HeaderMap {
        self.response.headers()
    }

    pub(super) fn content_length(&self) -> Option<u64> {
        self.response
            .headers()
            .get(header::CONTENT_LENGTH)?
            .to_str()
            .ok()?
            .parse()
            .ok()
    }

    pub(super) async fn chunk(&mut self) -> io::Result<Option<Bytes>> {
        // Keep the connection task alive until consumption, error, or drop.
        let _connection = &self.connection;
        loop {
            let frame = timeout(self.read_timeout, self.response.body_mut().frame())
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "proxied response body stalled")
                })?;
            let Some(frame) = frame else {
                return Ok(None);
            };
            let frame = frame.map_err(|_| io::Error::other("proxied response body failed"))?;
            if let Ok(bytes) = frame.into_data() {
                return Ok(Some(bytes));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    const TEST_TIMEOUT: Duration = Duration::from_secs(4);

    fn config(proxy: WebProxy, values: &[(&str, &str)]) -> Result<Option<ProxyClient>> {
        ProxyClient::with_environment(proxy, |name| {
            Ok(values
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned()))
        })
    }

    fn url(value: &str) -> Url {
        Url::parse(value).unwrap()
    }

    async fn head(socket: &mut TcpStream) -> String {
        let mut bytes = Vec::new();
        while !bytes.ends_with(b"\r\n\r\n") {
            assert!(bytes.len() < 8192);
            bytes.push(socket.read_u8().await.unwrap());
        }
        String::from_utf8(bytes).unwrap().to_ascii_lowercase()
    }

    async fn accept_tunnel(listener: &TcpListener, authority: &str) -> (TcpStream, String) {
        let (mut socket, _) = listener.accept().await.unwrap();
        let connect = head(&mut socket).await;
        assert!(
            connect.starts_with(&format!("connect {authority} http/1.1\r\n")),
            "{connect}"
        );
        socket
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await
            .unwrap();
        let request = head(&mut socket).await;
        assert!(!request.contains("proxy-authorization"));
        (socket, request)
    }

    #[test]
    fn proxy_environment_selects_routes_and_rejects_bypass() {
        let none = config(WebProxy::FromEnvironment, &[("NO_PROXY", "*")]).unwrap();
        assert!(none.is_none());
        let proxy = config(
            WebProxy::FromEnvironment,
            &[
                ("http_proxy", "http://localhost:8181"),
                ("HTTP_PROXY", "http://localhost:8282"),
                ("all_proxy", "https://localhost:8383"),
                ("no_proxy", ".example.com,10.0.0.0/8,::1"),
            ],
        )
        .unwrap()
        .unwrap();
        assert_eq!(proxy.route(&url("http://example.net")).unwrap().port, 8282);
        assert_eq!(proxy.route(&url("https://example.net")).unwrap().port, 8383);
        assert!(proxy.route(&url("https://service.example.com")).is_err());
        assert!(proxy.route(&url("http://10.1.2.3")).is_err());
        assert!(proxy.route(&url("http://[::1]")).is_err());
        assert!(proxy.route(&url("http://notexample.com")).is_ok());
        let one_scheme = config(
            WebProxy::FromEnvironment,
            &[("HTTPS_PROXY", "http://localhost:8484")],
        )
        .unwrap()
        .unwrap();
        assert!(one_scheme.route(&url("http://example.net")).is_err());
        let explicit = config(
            WebProxy::Url("http://localhost:8585".into()),
            &[("HTTPS_PROXY", "invalid"), ("NO_PROXY", "*")],
        )
        .unwrap()
        .unwrap();
        assert!(explicit.route(&url("https://example.net")).is_err());
        assert_eq!(explicit.0.https.as_ref().unwrap().port, 8585);
        assert!(config(WebProxy::FromEnvironment, &[("ALL_PROXY", "file:///proxy")]).is_err());
    }

    #[tokio::test]
    async fn proxied_redirects_and_ranges_follow_one_policy() {
        use super::super::{HttpIdentity, Transport, WebClient, identity_headers};
        timeout(TEST_TIMEOUT, async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let proxy = format!("http://user:p%3Ass@127.0.0.1:{port}");
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let connect = head(&mut socket).await;
                assert!(connect.starts_with("connect 93.184.216.34:80 http/1.1"));
                assert!(connect.contains("proxy-authorization: basic dxnlcjpwonnz"));
                socket.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await.unwrap();
                let request = head(&mut socket).await;
                assert!(request.starts_with("get /redirect http/1.1"));
                assert!(!request.contains("proxy-authorization"));
                socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://1.1.1.1/audio?track=valid\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                drop(socket);

                let (mut socket, request) = accept_tunnel(&listener, "1.1.1.1:80").await;
                assert!(request.starts_with("get /audio?track=valid http/1.1"));
                assert!(request.contains("host: 1.1.1.1"));
                assert!(!request.contains("authorization: bearer"));
                socket.write_all(b"HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nETag: \"same\"\r\nContent-Length: 4\r\nConnection: close\r\n\r\n1234").await.unwrap();
                drop(socket);

                let (mut socket, request) = accept_tunnel(&listener, "1.1.1.1:80").await;
                assert!(request.starts_with("get /audio?track=valid http/1.1"));
                assert!(request.contains("range: bytes=2-"));
                assert!(request.contains("if-range: \"same\""));
                socket.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-3/4\r\nETag: \"same\"\r\nContent-Length: 2\r\nConnection: close\r\n\r\n34").await.unwrap();
            });

            let transport = config(WebProxy::Url(proxy), &[]).unwrap().unwrap();
            let client = WebClient {
                transport: Transport::Proxy(transport),
                allow_private: false,
                read_timeout: TEST_TIMEOUT,
            };
            let mut headers = identity_headers();
            headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer dummy"));
            let mut response = client.get(url("http://93.184.216.34/redirect"), headers, true)
                .await.unwrap();
            let identity = HttpIdentity::from_response(&response).unwrap();
            assert_eq!(identity.url.as_str(), "http://1.1.1.1/audio?track=valid");
            assert_eq!(response.chunk().await.unwrap().unwrap().as_ref(), b"1234");
            let mut partial = identity.replace_body(&client, 2).await.unwrap();
            assert_eq!(partial.chunk().await.unwrap().unwrap().as_ref(), b"34");
            server.await.unwrap();
        }).await.unwrap();
    }

    #[tokio::test]
    async fn closed_proxy_returns_an_error_without_direct_origin_traffic() {
        use super::super::identity_headers;
        let origin = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let unavailable = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = unavailable.local_addr().unwrap();
        drop(unavailable);
        let proxy = config(WebProxy::Url(format!("http://{address}")), &[])
            .unwrap()
            .unwrap();
        let url = url(&format!("http://{}/audio", origin.local_addr().unwrap()));
        let result = proxy
            .get(&url, identity_headers(), true, TEST_TIMEOUT, TEST_TIMEOUT)
            .await;
        let Err(error) = result else {
            panic!("expected a proxy connection failure")
        };
        assert!(error.to_string().contains("connect to the web proxy"));
        assert!(
            timeout(Duration::from_millis(40), origin.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn https_connect_pins_the_address_and_requires_origin_tls() {
        use super::super::identity_headers;
        timeout(TEST_TIMEOUT, async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                assert!(
                    head(&mut socket)
                        .await
                        .starts_with("connect 93.184.216.34:443 http/1.1")
                );
                socket
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await
                    .unwrap();
                let tls_handshake = socket.read_u8().await.unwrap();
                assert_eq!(
                    tls_handshake, 22,
                    "origin request must start with a TLS handshake"
                );
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await
                    .unwrap();
            });
            let proxy = config(WebProxy::Url(format!("http://{address}")), &[])
                .unwrap()
                .unwrap();
            let result = proxy
                .get(
                    &url("https://93.184.216.34/audio"),
                    identity_headers(),
                    false,
                    TEST_TIMEOUT,
                    TEST_TIMEOUT,
                )
                .await;
            let Err(error) = result else {
                panic!("expected the origin TLS handshake to fail")
            };
            assert!(error.to_string().contains("origin TLS"));
            server.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn dns_policy_still_filters_private_origin_addresses() {
        assert!(
            origin_addresses(&url("http://localhost"), false)
                .await
                .is_err()
        );
        assert!(
            origin_addresses(&url("http://localhost"), true)
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn cross_origin_redirect_rechecks_destination_policy() {
        use super::super::{Transport, WebClient, identity_headers};
        timeout(TEST_TIMEOUT, async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = accept_tunnel(&listener, "93.184.216.34:80").await;
                socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1/audio\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                drop(socket);
                assert!(timeout(Duration::from_millis(75), listener.accept()).await.is_err());
            });
            let proxy = config(WebProxy::Url(format!("http://{address}")), &[]).unwrap().unwrap();
            let client = WebClient { transport: Transport::Proxy(proxy), allow_private: false, read_timeout: TEST_TIMEOUT };
            let result = client.get(url("http://93.184.216.34/audio"), identity_headers(), true).await;
            let Err(error) = result else { panic!("expected destination denial") };
            assert!(error.to_string().contains("non-public"));
            server.await.unwrap();
        }).await.unwrap();
    }
}
