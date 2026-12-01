//! Warms up hot reload for apps run as the `ycode` Flutter device.
//!
//! The first hot reload of a session rebuilds the widget tree through code
//! the app has never run (every element's and render object's `reassemble`),
//! so the Dart VM compiles all of it first: on arm64 macOS that reassemble
//! takes 5.2 s instead of 0.7 s, and on an x86-64 laptop 22 to 30 s instead
//! of 3.5 s. Once an isolate has drawn its first frame, this calls the
//! framework's own `ext.flutter.reassemble` once, which compiles that code
//! while the developer is still looking at the app, so the first reload is
//! as fast as later ones.
//!
//! The Flutter tool attaches the Dart Development Service (DDS) to the VM
//! service address the engine logs, and DDS refuses to start if another
//! client already holds a connection. So this only polls the address with
//! plain HTTP requests, which the VM service answers with a redirect to DDS
//! once DDS is up, and then talks to DDS like DevTools does. Without DDS
//! (`ycode flutter run`, `flutter run --no-dds`) nothing happens.
//!
//! Opt in with `YCODE_FLUTTER_WARM_UP=1` on x86-64 Windows, where an automatic
//! reassemble can block input for several seconds. `YCODE_FLUTTER_WARM_UP=0`
//! disables it on any host.

use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The engine's line that gives the VM service address.
const LISTENING: &str = "The Dart VM service is listening on ";

static ENABLED: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);

/// Enables warming up for this process according to the host default and override.
pub fn enable() {
    let enabled_by_default = !cfg!(all(windows, target_arch = "x86_64"));
    if std::env::var("YCODE_FLUTTER_WARM_UP").map_or(enabled_by_default, |value| value != "0") {
        ENABLED.store(true, Ordering::Relaxed);
    }
}

/// Looks at one line the guest logged; the first that gives the VM service
/// address starts the warm-up thread.
pub fn observe_log(message: &str) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let Some(url) = vm_service_url(message) else { return };
    if STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    let url = url.to_owned();
    let _ = thread::Builder::new()
        .name("ycode-flutter-warm-up".into())
        .spawn(move || {
            if let Err(error) = warm_up(&url) {
                trace(&format!("stopped: {error}"));
            }
        });
}

fn trace(message: &str) {
    if std::env::var_os("YCODE_TRACE_WARM_UP").is_some() {
        eprintln!("ycode warm-up: {message}");
    }
}

fn vm_service_url(message: &str) -> Option<&str> {
    let start = message.find(LISTENING)? + LISTENING.len();
    let url = message[start..].split_whitespace().next()?;
    url.starts_with("http://").then_some(url)
}

/// `http://host:port/path` split into the address and the path.
fn split_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("http://").or_else(|| url.strip_prefix("ws://"))?;
    match rest.find('/') {
        Some(slash) => Some((&rest[..slash], &rest[slash..])),
        None => Some((rest, "/")),
    }
}

fn warm_up(url: &str) -> Result<(), String> {
    let dds = wait_for_dds(url)?;
    trace(&format!("DDS at {dds}"));
    let mut service = Service::connect(&dds)?;
    service.call("streamListen", json!({ "streamId": "Isolate" }))?;
    let mut pending: HashMap<String, Option<Instant>> = HashMap::new();
    let mut warmed: HashSet<String> = HashSet::new();
    let vm = service.call("getVM", json!({}))?;
    for isolate in vm["isolates"].as_array().into_iter().flatten() {
        if let Some(id) = isolate["id"].as_str() {
            pending.insert(id.to_owned(), None);
        }
    }
    loop {
        for event in service.take_events() {
            let Some(id) = event["isolate"]["id"].as_str() else { continue };
            match event["kind"].as_str() {
                Some("IsolateStart" | "IsolateRunnable") if !warmed.contains(id) => {
                    pending.entry(id.to_owned()).or_insert(None);
                }
                Some("IsolateExit") => {
                    pending.remove(id);
                    warmed.remove(id);
                }
                _ => {}
            }
        }
        let ids: Vec<String> = pending.keys().cloned().collect();
        for id in ids {
            let since = pending[&id];
            match since {
                None => {
                    let reply = service.call(
                        "ext.flutter.didSendFirstFrameRasterizedEvent",
                        json!({ "isolateId": id }),
                    );
                    // The extension is missing until the framework binding
                    // starts, and in isolates that aren't Flutter's.
                    if reply.is_ok_and(|reply| reply["enabled"] == "true") {
                        pending.insert(id, Some(Instant::now()));
                    }
                }
                // Let the frames right after the first one finish.
                Some(at) if at.elapsed() >= Duration::from_secs(1) => {
                    let started = Instant::now();
                    let reply = service.call("ext.flutter.reassemble", json!({ "isolateId": id }));
                    trace(&format!(
                        "reassembled {id} in {:.2} s: {}",
                        started.elapsed().as_secs_f64(),
                        if reply.is_ok() { "ok" } else { "failed" }
                    ));
                    pending.remove(&id);
                    warmed.insert(id);
                }
                Some(_) => {}
            }
        }
        service.wait_for_events(Duration::from_millis(500))?;
    }
}

/// Polls the VM service until it redirects to DDS, and returns DDS's
/// WebSocket address. Gives up once the VM service stops answering.
fn wait_for_dds(url: &str) -> Result<String, String> {
    let (address, path) = split_url(url).ok_or_else(|| format!("bad VM service address {url}"))?;
    let mut failures = 0;
    loop {
        thread::sleep(Duration::from_millis(500));
        match http_get(address, path) {
            Ok((302 | 303 | 307, Some(location))) => {
                return dds_websocket(&location).ok_or_else(|| format!("unexpected DDS redirect {location}"));
            }
            Ok(_) => failures = 0,
            Err(error) => {
                failures += 1;
                if failures >= 10 {
                    return Err(error);
                }
            }
        }
    }
}

/// The DDS WebSocket address from the VM service's redirect, which is either
/// DDS's own address or its DevTools page with the address in `uri=`.
fn dds_websocket(location: &str) -> Option<String> {
    if let Some(start) = location.find("uri=") {
        let encoded = location[start + 4..].split('&').next()?;
        let decoded = url::form_urlencoded::parse(format!("u={encoded}").as_bytes()).next()?.1.into_owned();
        return decoded.starts_with("ws://").then_some(decoded);
    }
    let (address, path) = split_url(location)?;
    let base = path.trim_end_matches('/');
    Some(format!("ws://{address}{base}/ws"))
}

/// One HTTP GET: the status and the `Location` header.
fn http_get(address: &str, path: &str) -> Result<(u16, Option<String>), String> {
    let mut stream = TcpStream::connect(address).map_err(|error| error.to_string())?;
    stream.set_read_timeout(Some(Duration::from_secs(10))).map_err(|error| error.to_string())?;
    write!(stream, "GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")
        .map_err(|error| error.to_string())?;
    let head = read_head(&mut stream)?;
    parse_head(&head).ok_or_else(|| "bad HTTP response".into())
}

fn read_head(stream: &mut impl Read) -> Result<String, String> {
    let mut head = Vec::new();
    let mut byte = [0u8];
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => head.push(byte[0]),
            Err(error) => return Err(error.to_string()),
        }
        if head.len() > 64 * 1024 {
            return Err("HTTP header too long".into());
        }
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

fn parse_head(head: &str) -> Option<(u16, Option<String>)> {
    let mut lines = head.split("\r\n");
    let status = lines.next()?.split_whitespace().nth(1)?.parse().ok()?;
    let location = lines.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim().eq_ignore_ascii_case("location").then(|| value.trim().to_owned())
    });
    Some((status, location))
}

/// A JSON-RPC connection to the VM service (through DDS) over a WebSocket.
struct Service {
    stream: TcpStream,
    messages: mpsc::Receiver<Value>,
    events: Vec<Value>,
    next_id: u64,
}

impl Service {
    fn connect(ws_url: &str) -> Result<Self, String> {
        let (address, path) = split_url(ws_url).ok_or_else(|| format!("bad address {ws_url}"))?;
        let mut stream = TcpStream::connect(address).map_err(|error| error.to_string())?;
        let mut key = [0u8; 16];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut key)
            .map_err(|_| "no random bytes".to_string())?;
        let key = base64(&key);
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: {address}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )
        .map_err(|error| error.to_string())?;
        let head = read_head(&mut stream)?;
        if parse_head(&head).map(|(status, _)| status) != Some(101) {
            return Err(format!("WebSocket refused: {}", head.lines().next().unwrap_or("")));
        }
        let (sender, messages) = mpsc::channel();
        let mut reader = BufReader::new(stream.try_clone().map_err(|error| error.to_string())?);
        let mut ponger = stream.try_clone().map_err(|error| error.to_string())?;
        thread::spawn(move || {
            while let Ok((opcode, payload)) = read_message(&mut reader) {
                match opcode {
                    1 => match serde_json::from_slice(&payload) {
                        Ok(value) => {
                            if sender.send(value).is_err() {
                                break;
                            }
                        }
                        Err(_) => continue,
                    },
                    8 => break,
                    9 if write_frame(&mut ponger, 10, &payload).is_err() => break,
                    _ => {}
                }
            }
        });
        Ok(Self { stream, messages, events: Vec::new(), next_id: 0 })
    }

    /// Calls a method and returns its result, keeping events that arrive in
    /// between for `take_events`.
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = format!("ycode-{}", self.next_id);
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        write_frame(&mut self.stream, 1, request.to_string().as_bytes()).map_err(|error| error.to_string())?;
        loop {
            // A reassemble on a slow host can take most of a minute.
            let message = self
                .messages
                .recv_timeout(Duration::from_secs(600))
                .map_err(|_| "the VM service connection closed".to_string())?;
            if message["id"] == id.as_str() {
                return match message.get("result") {
                    Some(result) => Ok(result.clone()),
                    None => Err(message["error"]["message"].as_str().unwrap_or("error").to_owned()),
                };
            }
            if message["method"] == "streamNotify" {
                self.events.push(message["params"]["event"].clone());
            }
        }
    }

    fn wait_for_events(&mut self, timeout: Duration) -> Result<(), String> {
        match self.messages.recv_timeout(timeout) {
            Ok(message) => {
                if message["method"] == "streamNotify" {
                    self.events.push(message["params"]["event"].clone());
                }
                Ok(())
            }
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(()),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("the VM service connection closed".into()),
        }
    }

    fn take_events(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.events)
    }
}

/// Reads one whole (possibly fragmented) message from the server.
fn read_message(reader: &mut impl Read) -> std::io::Result<(u8, Vec<u8>)> {
    let mut opcode = None;
    let mut payload = Vec::new();
    loop {
        let mut head = [0u8; 2];
        reader.read_exact(&mut head)?;
        let fin = head[0] & 0x80 != 0;
        let frame_opcode = head[0] & 0x0f;
        let mut length = u64::from(head[1] & 0x7f);
        if length == 126 {
            let mut bytes = [0u8; 2];
            reader.read_exact(&mut bytes)?;
            length = u64::from(u16::from_be_bytes(bytes));
        } else if length == 127 {
            let mut bytes = [0u8; 8];
            reader.read_exact(&mut bytes)?;
            length = u64::from_be_bytes(bytes);
        }
        let mask = if head[1] & 0x80 != 0 {
            let mut bytes = [0u8; 4];
            reader.read_exact(&mut bytes)?;
            Some(bytes)
        } else {
            None
        };
        let start = payload.len();
        payload.resize(start + length as usize, 0);
        reader.read_exact(&mut payload[start..])?;
        if let Some(mask) = mask {
            for (index, byte) in payload[start..].iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
        }
        // Control frames can come between the fragments of a message.
        if frame_opcode >= 8 {
            let control = payload.split_off(start);
            return Ok((frame_opcode, control));
        }
        if frame_opcode != 0 {
            opcode = Some(frame_opcode);
        }
        if fin {
            return Ok((opcode.unwrap_or(1), payload));
        }
    }
}

/// Writes one masked frame, as clients must.
fn write_frame(stream: &mut impl Write, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut frame = vec![0x80 | opcode];
    match payload.len() {
        length @ 0..=125 => frame.push(0x80 | length as u8),
        length @ 126..=0xffff => {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(length as u16).to_be_bytes());
        }
        length => {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(length as u64).to_be_bytes());
        }
    }
    // The mask only guards proxies against forged requests; this connection
    // goes to the local DDS, so a fixed mask is enough.
    let mask = [0x59, 0x63, 0x6f, 0x64];
    frame.extend_from_slice(&mask);
    frame.extend(payload.iter().enumerate().map(|(index, byte)| byte ^ mask[index % 4]));
    stream.write_all(&frame)?;
    stream.flush()
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for index in 0..4 {
            if index <= chunk.len() {
                out.push(TABLE[(n >> (18 - 6 * index)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_vm_service_address_in_the_engine_log() {
        assert_eq!(
            vm_service_url("flutter: The Dart VM service is listening on http://127.0.0.1:53243/A4KthK8uWaA=/"),
            Some("http://127.0.0.1:53243/A4KthK8uWaA=/")
        );
        assert_eq!(vm_service_url("flutter: hello"), None);
    }

    #[test]
    fn follows_the_vm_service_redirect_to_dds() {
        assert_eq!(
            dds_websocket(
                "http://127.0.0.1:57278/ZmjKXtRo1Ck=/devtools/?uri=ws%3A%2F%2F127.0.0.1%3A57278%2FZmjKXtRo1Ck%3D%2Fws"
            )
            .as_deref(),
            Some("ws://127.0.0.1:57278/ZmjKXtRo1Ck=/ws")
        );
        assert_eq!(
            dds_websocket("http://127.0.0.1:57278/ZmjKXtRo1Ck=/").as_deref(),
            Some("ws://127.0.0.1:57278/ZmjKXtRo1Ck=/ws")
        );
    }

    #[test]
    fn parses_status_and_location() {
        let head = "HTTP/1.1 302 Found\r\ncontent-length: 0\r\nLocation: http://127.0.0.1:1/x=/\r\n\r\n";
        assert_eq!(parse_head(head), Some((302, Some("http://127.0.0.1:1/x=/".into()))));
        assert_eq!(parse_head("HTTP/1.1 200 OK\r\n\r\n"), Some((200, None)));
    }

    #[test]
    fn encodes_websocket_keys() {
        assert_eq!(base64(b"the sample nonce"), "dGhlIHNhbXBsZSBub25jZQ==");
        assert_eq!(base64(b"ab"), "YWI=");
    }

    #[test]
    fn frames_round_trip() {
        let mut bytes = Vec::new();
        let long = vec![b'x'; 70_000];
        write_frame(&mut bytes, 1, b"{}").unwrap();
        write_frame(&mut bytes, 1, &long).unwrap();
        let mut reader = &bytes[..];
        assert_eq!(read_message(&mut reader).unwrap(), (1, b"{}".to_vec()));
        assert_eq!(read_message(&mut reader).unwrap(), (1, long));
    }
}
