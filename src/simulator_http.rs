//! A small HTTP/1.1 client on the host for `NSURLSession` data tasks.
//!
//! Each request opens one connection (`Connection: close`), over rustls with
//! the webpki-roots Mozilla roots for `https`, follows redirects as
//! `NSURLSession` does by default, and reads `Content-Length`, chunked, and
//! close-delimited bodies. It doesn't ask for compressed bodies. Failures map
//! to `NSURLErrorDomain` codes. [`NetworkMode::Offline`] fails requests to
//! hosts other than loopback with `NSURLErrorNotConnectedToInternet`.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::simulator_net::{self, NetworkMode};

/// `NSURLErrorDomain` codes.
pub const TIMED_OUT: i64 = -1001;
pub const UNSUPPORTED_URL: i64 = -1002;
pub const CANNOT_FIND_HOST: i64 = -1003;
pub const CANNOT_CONNECT_TO_HOST: i64 = -1004;
pub const NETWORK_CONNECTION_LOST: i64 = -1005;
pub const HTTP_TOO_MANY_REDIRECTS: i64 = -1007;
pub const NOT_CONNECTED_TO_INTERNET: i64 = -1009;
pub const BAD_SERVER_RESPONSE: i64 = -1011;
pub const SECURE_CONNECTION_FAILED: i64 = -1200;
pub const SERVER_CERTIFICATE_UNTRUSTED: i64 = -1202;
pub const CANCELLED: i64 = -999;

const MAX_REDIRECTS: usize = 16;
const MAX_BODY: usize = 64 * 1024 * 1024;
const USER_AGENT: &str = "Runner/1 CFNetwork/3826.500.111.2.2 Darwin/24.5.0";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// `timeoutInterval`, in seconds.
    pub timeout: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    /// The URL of the final response, after redirects.
    pub url: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub code: i64,
    pub description: String,
}

impl Failure {
    fn new(code: i64) -> Self {
        let description = match code {
            TIMED_OUT => "The request timed out.",
            UNSUPPORTED_URL => "unsupported URL",
            CANNOT_FIND_HOST => "A server with the specified hostname could not be found.",
            CANNOT_CONNECT_TO_HOST => "Could not connect to the server.",
            NETWORK_CONNECTION_LOST => "The network connection was lost.",
            HTTP_TOO_MANY_REDIRECTS => "too many HTTP redirects",
            NOT_CONNECTED_TO_INTERNET => "The Internet connection appears to be offline.",
            SERVER_CERTIFICATE_UNTRUSTED => "The certificate for this server is invalid.",
            SECURE_CONNECTION_FAILED => {
                "An SSL error has occurred and a secure connection to the server cannot be made."
            }
            CANCELLED => "cancelled",
            _ => "The server returned a bad response.",
        };
        Self {
            code,
            description: description.to_owned(),
        }
    }
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Performs `request`, following redirects.
pub fn fetch(request: Request, mode: NetworkMode) -> Result<Response, Failure> {
    fetch_with_limit(request, mode, MAX_BODY)
}

/// [`fetch`] with a larger body limit, in bytes, for downloads such as a
/// Flutter engine.
pub fn fetch_with_limit(
    mut request: Request,
    mode: NetworkMode,
    max_body: usize,
) -> Result<Response, Failure> {
    for _ in 0..=MAX_REDIRECTS {
        let response = fetch_once(&request, mode, max_body)?;
        let location = response.header("Location").map(str::to_owned);
        let Some(location) =
            location.filter(|_| matches!(response.status, 301 | 302 | 303 | 307 | 308))
        else {
            return Ok(response);
        };
        let base = url::Url::parse(&request.url).map_err(|_| Failure::new(UNSUPPORTED_URL))?;
        request.url = base
            .join(&location)
            .map_err(|_| Failure::new(BAD_SERVER_RESPONSE))?
            .to_string();
        if response.status == 303
            || (matches!(response.status, 301 | 302) && request.method == "POST")
        {
            request.method = "GET".into();
            request.body.clear();
            request
                .headers
                .retain(|(key, _)| !key.eq_ignore_ascii_case("Content-Type"));
        }
    }
    Err(Failure::new(HTTP_TOO_MANY_REDIRECTS))
}

trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

fn fetch_once(request: &Request, mode: NetworkMode, max_body: usize) -> Result<Response, Failure> {
    let (mut reader, status, headers) = open(request, mode)?;
    let no_body = request.method == "HEAD" || status == 204 || status == 304;
    let body = if no_body {
        Vec::new()
    } else {
        read_body(&mut reader, &headers, max_body)?
    };
    Ok(Response {
        // The URL as parsed, which normalizes it as NSURL does.
        url: url::Url::parse(&request.url).map_or_else(|_| request.url.clone(), |url| url.to_string()),
        status,
        headers,
        body,
    })
}

type Head = (BufReader<Box<dyn Stream>>, u16, Vec<(String, String)>);

/// Sends `request` and reads the response's status and headers, leaving the
/// body in the reader.
fn open(request: &Request, mode: NetworkMode) -> Result<Head, Failure> {
    let url = url::Url::parse(&request.url).map_err(|_| Failure::new(UNSUPPORTED_URL))?;
    let secure = match url.scheme() {
        "http" => false,
        "https" => true,
        _ => return Err(Failure::new(UNSUPPORTED_URL)),
    };
    let host = url.host_str().ok_or(Failure::new(UNSUPPORTED_URL))?;
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    let port = url
        .port_or_known_default()
        .ok_or(Failure::new(UNSUPPORTED_URL))?;
    let addresses = match simulator_net::resolve(bare_host, mode) {
        Ok(addresses) => addresses,
        Err(_) if mode == NetworkMode::Offline => {
            return Err(Failure::new(NOT_CONNECTED_TO_INTERNET));
        }
        Err(_) => return Err(Failure::new(CANNOT_FIND_HOST)),
    };
    let timeout = if request.timeout.is_finite() && request.timeout > 0.0 {
        Duration::from_secs_f64(request.timeout.min(86_400.0))
    } else {
        Duration::from_secs(60)
    };
    let mut last = Failure::new(CANNOT_CONNECT_TO_HOST);
    let mut tcp = None;
    for ip in addresses {
        if mode == NetworkMode::Offline && !ip.is_loopback() {
            last = Failure::new(NOT_CONNECTED_TO_INTERNET);
            continue;
        }
        match TcpStream::connect_timeout(&SocketAddr::new(ip, port), timeout) {
            Ok(stream) => {
                tcp = Some(stream);
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                last = Failure::new(TIMED_OUT);
            }
            Err(_) => {}
        }
    }
    let tcp = tcp.ok_or(last)?;
    let _ = tcp.set_read_timeout(Some(timeout));
    let _ = tcp.set_write_timeout(Some(timeout));
    let _ = tcp.set_nodelay(true);
    let mut stream: Box<dyn Stream> = if secure {
        let name = match bare_host.parse::<IpAddr>() {
            Ok(ip) => rustls::pki_types::ServerName::IpAddress(ip.into()),
            Err(_) => rustls::pki_types::ServerName::try_from(bare_host.to_owned())
                .map_err(|_| Failure::new(UNSUPPORTED_URL))?,
        };
        let connection = rustls::ClientConnection::new(tls_config(), name)
            .map_err(|_| Failure::new(SECURE_CONNECTION_FAILED))?;
        Box::new(rustls::StreamOwned::new(connection, tcp))
    } else {
        Box::new(tcp)
    };

    let mut head = format!(
        "{} {} HTTP/1.1\r\n",
        request.method,
        &url[url::Position::BeforePath..url::Position::AfterQuery]
    );
    let has = |name: &str| {
        request
            .headers
            .iter()
            .any(|(key, _)| key.eq_ignore_ascii_case(name))
    };
    let host_header = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    head += &format!("Host: {host_header}\r\n");
    for (name, value) in [
        ("User-Agent", USER_AGENT),
        ("Accept", "*/*"),
        ("Accept-Language", "en-US,en;q=0.9"),
    ] {
        if !has(name) {
            head += &format!("{name}: {value}\r\n");
        }
    }
    for (name, value) in &request.headers {
        if !["Host", "Connection", "Content-Length", "Accept-Encoding"]
            .iter()
            .any(|skip| name.eq_ignore_ascii_case(skip))
        {
            head += &format!("{name}: {value}\r\n");
        }
    }
    if !request.body.is_empty() || matches!(request.method.as_str(), "POST" | "PUT" | "PATCH") {
        head += &format!("Content-Length: {}\r\n", request.body.len());
    }
    head += "Connection: close\r\n\r\n";
    let mut message = head.into_bytes();
    message.extend_from_slice(&request.body);
    stream
        .write_all(&message)
        .and_then(|()| stream.flush())
        .map_err(|error| io_failure(&error))?;

    let mut reader = BufReader::new(stream);
    loop {
        let (status, headers) = read_head(&mut reader)?;
        if (100..200).contains(&status) && status != 101 {
            continue;
        }
        return Ok((reader, status, headers));
    }
}

/// Downloads `url` with GET into `writer`, following redirects, without
/// holding the body in memory, for archives such as a Flutter SDK. Calls
/// `progress` with the bytes so far and the total when the server says it.
/// Returns the number of bytes written.
pub fn download(
    url: &str,
    mode: NetworkMode,
    writer: &mut impl Write,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<u64, String> {
    let mut request = Request {
        method: "GET".into(),
        url: url.into(),
        timeout: 600.0,
        ..Default::default()
    };
    for _ in 0..=MAX_REDIRECTS {
        let (mut reader, status, headers) =
            open(&request, mode).map_err(|failure| format!("{url}: {}", failure.description))?;
        let header = |name: &str| {
            headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        };
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let location = header("Location").ok_or_else(|| format!("{url}: a redirect without a location."))?;
            request.url = url::Url::parse(&request.url)
                .and_then(|base| base.join(location))
                .map_err(|error| format!("{url}: {error}"))?
                .to_string();
            continue;
        }
        if status != 200 {
            return Err(format!("{}: HTTP {status}.", request.url));
        }
        if header("Transfer-Encoding").is_some_and(|value| value.to_ascii_lowercase().contains("chunked")) {
            return Err(format!("{}: chunked downloads are unsupported.", request.url));
        }
        let total = header("Content-Length").and_then(|value| value.parse::<u64>().ok());
        let mut buffer = vec![0; 1 << 20];
        let mut written = 0_u64;
        loop {
            let read = match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                // Servers often close TLS connections without close_notify.
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(format!("{}: {error}", request.url)),
            };
            writer
                .write_all(&buffer[..read])
                .map_err(|error| format!("Could not save the download: {error}"))?;
            written += read as u64;
            progress(written, total);
            if total == Some(written) {
                break;
            }
        }
        if total.is_some_and(|total| total != written) {
            return Err(format!("{}: the download ended early.", request.url));
        }
        return Ok(written);
    }
    Err(format!("{url}: too many redirects."))
}

fn tls_config() -> Arc<rustls::ClientConfig> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = rustls::RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            let config = rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .expect("ring supports the default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
            Arc::new(config)
        })
        .clone()
}

fn io_failure(error: &io::Error) -> Failure {
    if let Some(tls) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    {
        return Failure::new(match tls {
            rustls::Error::InvalidCertificate(_) => SERVER_CERTIFICATE_UNTRUSTED,
            _ => SECURE_CONNECTION_FAILED,
        });
    }
    match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Failure::new(TIMED_OUT),
        io::ErrorKind::InvalidData => Failure::new(SECURE_CONNECTION_FAILED),
        _ => Failure::new(NETWORK_CONNECTION_LOST),
    }
}

fn read_line(reader: &mut impl BufRead) -> Result<String, Failure> {
    let mut line = Vec::new();
    let read = reader
        .take(64 * 1024)
        .read_until(b'\n', &mut line)
        .map_err(|error| io_failure(&error))?;
    if read == 0 {
        return Err(Failure::new(NETWORK_CONNECTION_LOST));
    }
    while matches!(line.last(), Some(b'\n' | b'\r')) {
        line.pop();
    }
    Ok(String::from_utf8_lossy(&line).into_owned())
}

#[allow(clippy::type_complexity)]
fn read_head(reader: &mut impl BufRead) -> Result<(u16, Vec<(String, String)>), Failure> {
    let status_line = read_line(reader)?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or_default();
    let status = parts
        .next()
        .and_then(|code| code.parse::<u16>().ok())
        .filter(|_| version.starts_with("HTTP/"))
        .ok_or(Failure::new(BAD_SERVER_RESPONSE))?;
    let mut headers = Vec::new();
    loop {
        let line = read_line(reader)?;
        if line.is_empty() {
            break;
        }
        if headers.len() > 256 {
            return Err(Failure::new(BAD_SERVER_RESPONSE));
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_owned(), value.trim().to_owned()));
        }
    }
    Ok((status, headers))
}

fn read_body(
    reader: &mut impl BufRead,
    headers: &[(String, String)],
    max_body: usize,
) -> Result<Vec<u8>, Failure> {
    let header = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    };
    let mut body = Vec::new();
    if header("Transfer-Encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
    {
        loop {
            let line = read_line(reader)?;
            let size = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16)
                .map_err(|_| Failure::new(BAD_SERVER_RESPONSE))?;
            if size == 0 {
                // Trailers end with an empty line.
                while !read_line(reader)?.is_empty() {}
                return Ok(body);
            }
            if body.len() + size > max_body {
                return Err(Failure::new(BAD_SERVER_RESPONSE));
            }
            let start = body.len();
            body.resize(start + size, 0);
            reader
                .read_exact(&mut body[start..])
                .map_err(|error| io_failure(&error))?;
            read_line(reader)?;
        }
    }
    if let Some(length) = header("Content-Length") {
        let length = length
            .parse::<usize>()
            .ok()
            .filter(|length| *length <= max_body)
            .ok_or(Failure::new(BAD_SERVER_RESPONSE))?;
        body.resize(length, 0);
        reader
            .read_exact(&mut body)
            .map_err(|error| io_failure(&error))?;
        return Ok(body);
    }
    match reader.take(max_body as u64).read_to_end(&mut body) {
        Ok(_) => Ok(body),
        // Servers often close TLS connections without close_notify.
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(body),
        Err(error) => Err(io_failure(&error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn serve(responses: Vec<&'static [u8]>) -> (u16, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for response in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if let Some(value) = line.strip_prefix("Content-Length: ") {
                        length = value.trim().parse().unwrap();
                    }
                    request += &line;
                    if line == "\r\n" {
                        break;
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                request += &String::from_utf8(body).unwrap();
                requests.push(request);
                stream.write_all(response).unwrap();
            }
            requests
        });
        (port, handle)
    }

    #[test]
    fn posts_and_follows_redirects_and_chunks() {
        let (port, server) = serve(vec![
            b"HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/plain\r\n\r\n5\r\nhello\r\n3\r\n-ok\r\n0\r\n\r\n",
        ]);
        let response = fetch(
            Request {
                method: "POST".into(),
                url: format!("http://localhost:{port}/start?x=1"),
                headers: vec![("Content-Type".into(), "text/plain".into())],
                body: b"ping".to_vec(),
                timeout: 10.0,
            },
            NetworkMode::Offline,
        )
        .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"hello-ok");
        assert_eq!(response.header("content-type"), Some("text/plain"));
        assert_eq!(response.url, format!("http://localhost:{port}/next"));
        let requests = server.join().unwrap();
        assert!(requests[0].starts_with("POST /start?x=1 HTTP/1.1\r\n"));
        assert!(requests[0].contains(&format!("Host: localhost:{port}\r\n")));
        assert!(requests[0].ends_with("\r\n\r\nping"));
        // A 302 after POST continues as GET without the body.
        assert!(requests[1].starts_with("GET /next HTTP/1.1\r\n"));
        assert!(!requests[1].contains("Content-Type"));
    }

    #[test]
    fn reads_close_delimited_bodies() {
        let (port, server) = serve(vec![b"HTTP/1.0 404 Not Found\r\n\r\nmissing"]);
        let response = fetch(
            Request {
                method: "GET".into(),
                url: format!("http://127.0.0.1:{port}/"),
                ..Request::default()
            },
            NetworkMode::Online,
        )
        .unwrap();
        assert_eq!(
            (response.status, response.body.as_slice()),
            (404, b"missing".as_slice())
        );
        server.join().unwrap();
    }

    #[test]
    fn maps_failures_to_url_errors() {
        let get = |url: &str, mode| {
            fetch(
                Request {
                    method: "GET".into(),
                    url: url.into(),
                    ..Request::default()
                },
                mode,
            )
            .unwrap_err()
            .code
        };
        let closed = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert_eq!(
            get(&format!("http://127.0.0.1:{closed}/"), NetworkMode::Online),
            CANNOT_CONNECT_TO_HOST
        );
        assert_eq!(
            get("https://example.com/", NetworkMode::Offline),
            NOT_CONNECTED_TO_INTERNET
        );
        assert_eq!(
            get("http://192.0.2.1/", NetworkMode::Offline),
            NOT_CONNECTED_TO_INTERNET
        );
        assert_eq!(
            get("ftp://example.com/", NetworkMode::Online),
            UNSUPPORTED_URL
        );
    }
}
