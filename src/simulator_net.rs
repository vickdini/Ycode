//! Guest networking on the host.
//!
//! Guest BSD sockets keep their guest file descriptors in [`GuestVfs`], and the
//! Internet stream sockets among them are backed by host `std::net` sockets
//! here. Host sockets are always non-blocking: a connect runs on a short-lived
//! host thread, received bytes are pulled into a per-socket buffer, and bytes
//! the host cannot take yet wait in a send buffer. The guest sees the readiness
//! of these buffers through kqueue, `FIONREAD`, and `SO_ERROR`, with Darwin
//! errno values on every host (Windows socket errors and Linux errno values are
//! mapped through `std::io::ErrorKind`).
//!
//! The interpreter calls [`GuestVfs::pump_network`] while a guest thread waits
//! in `kevent`, and, when every guest thread is blocked and a host connection is
//! open, [`wait_for_host`] sleeps on the host in short steps so that guest time
//! follows real time until the next guest deadline or a socket becomes ready.
//! Apps that never open an Internet socket keep the existing virtual-time
//! scheduling.
//!
//! `YCODE_NETWORK=off` simulates a device without connectivity: connections to
//! addresses other than loopback fail with `ENETUNREACH`, and names other than
//! `localhost` don't resolve.
//!
//! The module also evaluates `SecTrust` objects for the Dart VM's
//! `SecurityContext` with webpki, using the Mozilla roots from webpki-roots in
//! place of the iOS trust store, plus any anchors the app sets.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, SocketAddrV4, SocketAddrV6, TcpListener,
    TcpStream, ToSocketAddrs,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::simulator_darwin::{AF_INET, AF_INET6, GuestFdKind, GuestVfs};

pub const EPIPE: i32 = 32;
pub const EAGAIN: i32 = 35;
pub const EINPROGRESS: i32 = 36;
pub const EALREADY: i32 = 37;
pub const EADDRINUSE: i32 = 48;
pub const EADDRNOTAVAIL: i32 = 49;
pub const ENETUNREACH: i32 = 51;
pub const ECONNABORTED: i32 = 53;
pub const ECONNRESET: i32 = 54;
pub const EISCONN: i32 = 56;
pub const ENOTCONN: i32 = 57;
pub const ETIMEDOUT: i32 = 60;
pub const ECONNREFUSED: i32 = 61;
pub const EHOSTUNREACH: i32 = 65;
const EACCES: i32 = 13;
const EINVAL: i32 = 22;
const EIO: i32 = 5;

/// `getaddrinfo` error for a name that doesn't resolve.
pub const EAI_NONAME: i32 = 8;

pub const SOCK_STREAM: i32 = 1;

/// How long a pending connect may take, as Darwin's TCP connection timeout.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(75);
/// The most received bytes buffered per socket before the host reads more.
const RECEIVE_BUFFER: usize = 1 << 20;
/// The most bytes buffered per socket for the host to send.
const SEND_BUFFER: usize = 512 * 1024;
/// How often the interpreter polls host sockets while guest threads run.
const PUMP_INTERVAL: Duration = Duration::from_millis(1);
/// How often listening sockets are polled when no connection is open; each
/// poll is an `accept` system call.
const LISTEN_PUMP_INTERVAL: Duration = Duration::from_millis(10);
/// The longest host sleep between readiness checks.
const WAIT_STEP: Duration = Duration::from_millis(1);
/// How long an idle wait for host sockets lasts when no guest deadline is due.
pub const IDLE_WAIT_NS: u64 = 50_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkMode {
    /// Host networking, as a device with Wi-Fi.
    Online,
    /// No connectivity: only loopback works.
    Offline,
}

impl NetworkMode {
    pub fn from_env() -> Self {
        match std::env::var("YCODE_NETWORK") {
            Ok(value)
                if matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "off" | "offline" | "none" | "0" | "false"
                ) =>
            {
                Self::Offline
            }
            _ => Self::Online,
        }
    }

    fn allows(self, ip: IpAddr) -> bool {
        self == Self::Online || ip.is_loopback() || ip.is_unspecified()
    }
}

/// Maps a host I/O error to a Darwin errno value.
pub fn darwin_errno(error: &io::Error) -> i32 {
    use io::ErrorKind::*;
    match error.kind() {
        ConnectionRefused => ECONNREFUSED,
        ConnectionReset => ECONNRESET,
        ConnectionAborted => ECONNABORTED,
        NotConnected => ENOTCONN,
        AddrInUse => EADDRINUSE,
        AddrNotAvailable => EADDRNOTAVAIL,
        BrokenPipe => EPIPE,
        WouldBlock => EAGAIN,
        TimedOut => ETIMEDOUT,
        PermissionDenied => EACCES,
        InvalidInput => EINVAL,
        NetworkUnreachable | NetworkDown => ENETUNREACH,
        HostUnreachable => EHOSTUNREACH,
        _ => EIO,
    }
}

/// Encodes a host address as a Darwin `sockaddr_in` or `sockaddr_in6`.
pub fn encode_sockaddr(address: SocketAddr) -> Vec<u8> {
    match address {
        SocketAddr::V4(v4) => {
            let mut bytes = vec![0_u8; 16];
            bytes[0] = 16;
            bytes[1] = AF_INET as u8;
            bytes[2..4].copy_from_slice(&v4.port().to_be_bytes());
            bytes[4..8].copy_from_slice(&v4.ip().octets());
            bytes
        }
        SocketAddr::V6(v6) => {
            let mut bytes = vec![0_u8; 28];
            bytes[0] = 28;
            bytes[1] = AF_INET6 as u8;
            bytes[2..4].copy_from_slice(&v6.port().to_be_bytes());
            bytes[4..8].copy_from_slice(&v6.flowinfo().to_be_bytes());
            bytes[8..24].copy_from_slice(&v6.ip().octets());
            bytes[24..28].copy_from_slice(&v6.scope_id().to_le_bytes());
            bytes
        }
    }
}

/// Decodes a Darwin `sockaddr_in` or `sockaddr_in6`.
pub fn decode_sockaddr(bytes: &[u8]) -> Option<SocketAddr> {
    let family = i32::from(*bytes.get(1)?);
    let port = u16::from_be_bytes(bytes.get(2..4)?.try_into().ok()?);
    if family == AF_INET {
        let ip: [u8; 4] = bytes.get(4..8)?.try_into().ok()?;
        Some(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::from(ip), port)))
    } else if family == AF_INET6 {
        let flow = u32::from_be_bytes(bytes.get(4..8)?.try_into().ok()?);
        let ip: [u8; 16] = bytes.get(8..24)?.try_into().ok()?;
        let scope = u32::from_le_bytes(bytes.get(24..28)?.try_into().ok()?);
        Some(SocketAddr::V6(SocketAddrV6::new(
            Ipv6Addr::from(ip),
            port,
            flow,
            scope,
        )))
    } else {
        None
    }
}

/// Resolves a host name with the host resolver, as `getaddrinfo` does.
pub fn resolve(name: &str, mode: NetworkMode) -> Result<Vec<IpAddr>, i32> {
    if let Ok(ip) = name.parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    if name.eq_ignore_ascii_case("localhost") {
        return Ok(vec![
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        ]);
    }
    if mode == NetworkMode::Offline {
        return Err(EAI_NONAME);
    }
    let mut addresses: Vec<IpAddr> = Vec::new();
    for address in (name, 0).to_socket_addrs().map_err(|_| EAI_NONAME)? {
        if !addresses.contains(&address.ip()) {
            addresses.push(address.ip());
        }
    }
    if addresses.is_empty() {
        Err(EAI_NONAME)
    } else {
        Ok(addresses)
    }
}

type ConnectResult = Arc<Mutex<Option<io::Result<TcpStream>>>>;

enum HostState {
    Connecting(ConnectResult),
    Connected(TcpStream),
    Listening(TcpListener, VecDeque<(TcpStream, SocketAddr)>),
    Failed,
}

/// Readiness of one kqueue filter on a host socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Readiness {
    /// The kevent `data` field: bytes or connections available, or space.
    pub data: u64,
    /// The connection is closed for this direction (`EV_EOF`).
    pub eof: bool,
    /// The pending socket error for an `EV_EOF` event, or 0.
    pub error: i32,
    /// Changes whenever the state an `EV_CLEAR` watch reports changes.
    pub generation: u64,
}

/// A guest Internet stream socket backed by a host socket.
pub struct HostSocket {
    state: HostState,
    received: VecDeque<u8>,
    sending: VecDeque<u8>,
    eof: bool,
    /// An error that ends the connection, reported by reads and writes.
    error: Option<i32>,
    /// The error `getsockopt(SO_ERROR)` reports and clears.
    pending_error: Option<i32>,
    read_generation: u64,
    write_generation: u64,
    local: Option<SocketAddr>,
    peer: Option<SocketAddr>,
    no_delay: bool,
    shutdown_write: bool,
}

impl HostSocket {
    fn new(state: HostState) -> Self {
        Self {
            state,
            received: VecDeque::new(),
            sending: VecDeque::new(),
            eof: false,
            error: None,
            pending_error: None,
            read_generation: 0,
            write_generation: 0,
            local: None,
            peer: None,
            no_delay: false,
            shutdown_write: false,
        }
    }

    fn connected(stream: TcpStream, peer: Option<SocketAddr>) -> Self {
        let _ = stream.set_nonblocking(true);
        let local = stream.local_addr().ok();
        let mut socket = Self::new(HostState::Connected(stream));
        socket.local = local;
        socket.peer = peer;
        socket.write_generation = 1;
        socket
    }

    /// Starts connecting to `address` on a host thread.
    pub fn connect(address: SocketAddr, mode: NetworkMode) -> Result<Self, i32> {
        if !mode.allows(address.ip()) {
            return Err(ENETUNREACH);
        }
        let result: ConnectResult = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&result);
        std::thread::Builder::new()
            .name("ycode-connect".into())
            .spawn(move || {
                let outcome = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT);
                *slot.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(outcome);
            })
            .map_err(|_| EAGAIN)?;
        let mut socket = Self::new(HostState::Connecting(result));
        socket.peer = Some(address);
        Ok(socket)
    }

    /// Binds and listens on `address`, as `bind` followed by `listen`.
    pub fn listen(address: SocketAddr) -> io::Result<Self> {
        let listener = TcpListener::bind(address)?;
        listener.set_nonblocking(true)?;
        let local = listener.local_addr().ok();
        let mut socket = Self::new(HostState::Listening(listener, VecDeque::new()));
        socket.local = local;
        Ok(socket)
    }

    /// Whether the socket is connecting or connected, so that guest time
    /// should follow real time while the app waits for it.
    pub fn is_stream(&self) -> bool {
        matches!(
            self.state,
            HostState::Connecting(_) | HostState::Connected(_)
        )
    }

    pub fn is_connecting(&self) -> bool {
        matches!(self.state, HostState::Connecting(_))
    }

    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.local
    }

    pub fn peer_addr(&self) -> Option<SocketAddr> {
        match self.state {
            HostState::Connected(_) => self.peer,
            _ => None,
        }
    }

    /// Moves data between the host socket and the guest buffers, completes a
    /// pending connect, and queues incoming connections.
    pub fn pump(&mut self) {
        match &mut self.state {
            HostState::Connecting(result) => {
                let outcome = result
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .take();
                match outcome {
                    None => {}
                    Some(Ok(stream)) => {
                        let _ = stream.set_nonblocking(true);
                        if self.no_delay {
                            let _ = stream.set_nodelay(true);
                        }
                        self.local = stream.local_addr().ok();
                        self.state = HostState::Connected(stream);
                        self.write_generation += 1;
                        self.pump();
                    }
                    Some(Err(error)) => {
                        let code = darwin_errno(&error);
                        self.fail(code);
                    }
                }
            }
            HostState::Connected(stream) => {
                let mut failure = None;
                while !self.sending.is_empty() {
                    let (front, _) = self.sending.as_slices();
                    match stream.write(front) {
                        Ok(0) => break,
                        Ok(count) => {
                            self.sending.drain(..count);
                            self.write_generation += 1;
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                        Err(error) => {
                            failure = Some(darwin_errno(&error));
                            break;
                        }
                    }
                }
                if self.shutdown_write && self.sending.is_empty() {
                    let _ = stream.shutdown(Shutdown::Write);
                }
                let mut buffer = [0_u8; 16 * 1024];
                while failure.is_none() && !self.eof && self.received.len() < RECEIVE_BUFFER {
                    match stream.read(&mut buffer) {
                        Ok(0) => {
                            self.eof = true;
                            self.read_generation += 1;
                        }
                        Ok(count) => {
                            self.received.extend(&buffer[..count]);
                            self.read_generation += 1;
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                        Err(error) => failure = Some(darwin_errno(&error)),
                    }
                }
                if let Some(code) = failure {
                    self.fail(code);
                }
            }
            HostState::Listening(listener, queue) => loop {
                match listener.accept() {
                    Ok(connection) => {
                        queue.push_back(connection);
                        self.read_generation += 1;
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            },
            HostState::Failed => {}
        }
    }

    fn fail(&mut self, code: i32) {
        self.state = HostState::Failed;
        self.sending.clear();
        self.error = Some(code);
        self.pending_error = Some(code);
        self.read_generation += 1;
        self.write_generation += 1;
    }

    /// Reads up to `limit` buffered bytes; empty at the end of the stream.
    pub fn read(&mut self, limit: usize) -> Result<Vec<u8>, i32> {
        self.pump();
        if !self.received.is_empty() {
            let count = limit.min(self.received.len());
            return Ok(self.received.drain(..count).collect());
        }
        if let Some(code) = self.error.take() {
            self.eof = true;
            self.pending_error = None;
            return Err(code);
        }
        match self.state {
            _ if self.eof => Ok(Vec::new()),
            HostState::Connecting(_) | HostState::Connected(_) => Err(EAGAIN),
            HostState::Failed => Ok(Vec::new()),
            HostState::Listening(..) => Err(ENOTCONN),
        }
    }

    /// Accepts up to the buffer's space from `bytes`.
    pub fn write(&mut self, bytes: &[u8]) -> Result<usize, i32> {
        self.pump();
        if let Some(code) = self.error {
            return Err(if code == ECONNRESET { code } else { EPIPE });
        }
        if self.shutdown_write {
            return Err(EPIPE);
        }
        let HostState::Connected(stream) = &mut self.state else {
            return Err(if self.is_connecting() {
                EAGAIN
            } else {
                ENOTCONN
            });
        };
        if bytes.is_empty() {
            return Ok(0);
        }
        let mut written = 0;
        if self.sending.is_empty() {
            loop {
                match stream.write(bytes) {
                    Ok(count) => {
                        written = count;
                        break;
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) => {
                        let code = darwin_errno(&error);
                        self.fail(code);
                        return Err(if code == ECONNRESET { code } else { EPIPE });
                    }
                }
            }
        }
        let queued = (bytes.len() - written).min(SEND_BUFFER - self.sending.len());
        self.sending.extend(&bytes[written..written + queued]);
        match written + queued {
            0 => Err(EAGAIN),
            count => Ok(count),
        }
    }

    /// Bytes `FIONREAD` reports.
    pub fn available(&mut self) -> usize {
        self.pump();
        match &self.state {
            HostState::Listening(_, queue) => queue.len(),
            _ => self.received.len(),
        }
    }

    /// Takes the error `getsockopt(SO_ERROR)` reports.
    pub fn take_error(&mut self) -> i32 {
        self.pump();
        self.pending_error.take().unwrap_or(0)
    }

    pub fn set_no_delay(&mut self, enabled: bool) {
        self.no_delay = enabled;
        if let HostState::Connected(stream) = &self.state {
            let _ = stream.set_nodelay(enabled);
        }
    }

    pub fn shutdown(&mut self, read: bool, write: bool) {
        if write {
            self.shutdown_write = true;
        }
        if let HostState::Connected(stream) = &self.state
            && read
        {
            let _ = stream.shutdown(Shutdown::Read);
        }
        self.pump();
    }

    /// Takes a queued incoming connection.
    pub fn accept(&mut self) -> Result<(HostSocket, SocketAddr), i32> {
        self.pump();
        let HostState::Listening(_, queue) = &mut self.state else {
            return Err(EINVAL);
        };
        let (stream, peer) = queue.pop_front().ok_or(EAGAIN)?;
        Ok((HostSocket::connected(stream, Some(peer)), peer))
    }

    /// Readiness for `EVFILT_READ`.
    pub fn read_readiness(&self) -> Option<Readiness> {
        let generation = self.read_generation;
        match &self.state {
            HostState::Listening(_, queue) => (!queue.is_empty()).then_some(Readiness {
                data: queue.len() as u64,
                eof: false,
                error: 0,
                generation,
            }),
            HostState::Connecting(_) => None,
            _ => {
                let closed = self.eof || self.error.is_some() || self.is_failed();
                (closed || !self.received.is_empty()).then_some(Readiness {
                    data: self.received.len() as u64,
                    eof: closed,
                    error: self.error.unwrap_or(0),
                    generation,
                })
            }
        }
    }

    /// Readiness for `EVFILT_WRITE`.
    pub fn write_readiness(&self) -> Option<Readiness> {
        let generation = self.write_generation;
        match &self.state {
            HostState::Connected(_) if self.error.is_none() => (self.sending.len() < SEND_BUFFER)
                .then_some(Readiness {
                    data: (SEND_BUFFER - self.sending.len()) as u64,
                    eof: self.shutdown_write,
                    error: 0,
                    generation,
                }),
            HostState::Connected(_) | HostState::Failed => Some(Readiness {
                data: 0,
                eof: true,
                error: self.error.unwrap_or(0),
                generation,
            }),
            _ => None,
        }
    }

    fn is_failed(&self) -> bool {
        matches!(self.state, HostState::Failed)
    }
}

impl Drop for HostSocket {
    fn drop(&mut self) {
        // Closing a socket still sends the bytes the guest wrote, as the
        // kernel does after close().
        if let HostState::Connected(stream) = &mut self.state
            && !self.sending.is_empty()
            && let Ok(stream) = stream.try_clone()
        {
            let bytes: Vec<u8> = self.sending.drain(..).collect();
            let _ = std::thread::Builder::new()
                .name("ycode-linger".into())
                .spawn(move || {
                    let mut stream = stream;
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                    let _ = stream.write_all(&bytes);
                });
        }
    }
}

/// A `SecPolicyRef` or `SecTrustRef` created by the guest.
pub enum SecObject {
    Policy {
        hostname: Option<String>,
    },
    Trust {
        chain: Vec<Vec<u8>>,
        hostname: Option<String>,
        anchors: Vec<Vec<u8>>,
        anchors_only: bool,
        result: Option<bool>,
    },
}

/// Host networking state kept with the guest file table.
pub struct NetState {
    pub mode: NetworkMode,
    last_pump: Option<Instant>,
    /// Security framework objects by guest address.
    pub security: HashMap<u64, SecObject>,
}

impl Default for NetState {
    fn default() -> Self {
        Self {
            mode: NetworkMode::from_env(),
            last_pump: None,
            security: HashMap::new(),
        }
    }
}

/// `SecTrustResultType` values.
pub const TRUST_RESULT_UNSPECIFIED: u32 = 4;
pub const TRUST_RESULT_RECOVERABLE_FAILURE: u32 = 5;

/// Checks a server certificate chain (leaf first) against `anchors`, and
/// against the built-in roots unless `anchors_only`, for TLS server
/// authentication of `hostname` at the host's current time.
pub fn evaluate_trust(
    chain: &[Vec<u8>],
    anchors: &[Vec<u8>],
    anchors_only: bool,
    hostname: Option<&str>,
) -> Result<(), String> {
    use rustls_pki_types::{CertificateDer, ServerName, TrustAnchor, UnixTime};
    let leaf = chain.first().ok_or("The certificate chain is empty.")?;
    let leaf = CertificateDer::from(leaf.as_slice());
    let end_entity = webpki::EndEntityCert::try_from(&leaf).map_err(|e| e.to_string())?;
    let custom: Vec<CertificateDer<'_>> = anchors
        .iter()
        .map(|der| CertificateDer::from(der.as_slice()))
        .collect();
    let mut roots: Vec<TrustAnchor<'_>> = custom
        .iter()
        .filter_map(|der| webpki::anchor_from_trusted_cert(der).ok())
        .collect();
    if !anchors_only {
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    }
    let intermediates: Vec<CertificateDer<'_>> = chain[1..]
        .iter()
        .map(|der| CertificateDer::from(der.as_slice()))
        .collect();
    end_entity
        .verify_for_usage(
            webpki::ALL_VERIFICATION_ALGS,
            &roots,
            &intermediates,
            UnixTime::now(),
            webpki::KeyUsage::server_auth(),
            None,
            None,
        )
        .map_err(|e| e.to_string())?;
    if let Some(hostname) = hostname {
        let name = ServerName::try_from(hostname).map_err(|e| e.to_string())?;
        end_entity
            .verify_is_valid_for_subject_name(&name)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

impl GuestVfs {
    /// Polls host sockets, at most every millisecond while a connection is
    /// open and every 10 milliseconds otherwise, unless `force`.
    pub fn pump_network(&mut self, force: bool) {
        let now = Instant::now();
        if !force && let Some(last) = self.net.last_pump {
            let elapsed = now.duration_since(last);
            if elapsed < PUMP_INTERVAL
                || (elapsed < LISTEN_PUMP_INTERVAL && !self.network_streams_open())
            {
                return;
            }
        }
        let mut any = false;
        for entry in self.extra_fds.values_mut() {
            if let GuestFdKind::Socket(socket) = entry
                && let Some(host) = socket.host.as_mut()
            {
                host.pump();
                any = true;
            }
        }
        self.net.last_pump = any.then_some(now);
    }

    /// Whether a host connection is open or opening, so that idle guest time
    /// should follow real time.
    pub fn network_streams_open(&self) -> bool {
        self.extra_fds.values().any(|entry| {
            matches!(entry, GuestFdKind::Socket(socket)
                if socket.host.as_ref().is_some_and(|host| host.is_stream()))
        })
    }

    /// Whether any host socket, including a listening one, is open.
    pub fn network_sockets_open(&self) -> bool {
        self.extra_fds
            .values()
            .any(|entry| matches!(entry, GuestFdKind::Socket(socket) if socket.host.is_some()))
    }
}

/// How long a blocking guest socket call may hold up the interpreter.
const BLOCKING_LIMIT: Duration = Duration::from_secs(120);

impl GuestVfs {
    fn host_socket(&mut self, fd: i32) -> Option<&mut crate::simulator_darwin::GuestSocket> {
        match self.extra_fds.get_mut(&fd) {
            Some(GuestFdKind::Socket(socket)) => Some(socket),
            _ => None,
        }
    }

    /// `connect`: starts a host connection for an Internet stream socket.
    /// Non-blocking sockets return `EINPROGRESS`; blocking ones wait.
    pub fn connect_socket(&mut self, fd: i32, address: &[u8]) -> Result<(), i32> {
        let mode = self.net.mode;
        let socket = self.host_socket(fd).ok_or(9)?;
        if socket.kind != SOCK_STREAM || !matches!(socket.domain, AF_INET | AF_INET6) {
            return Err(ECONNREFUSED);
        }
        match socket.host.as_deref() {
            Some(host) if host.is_connecting() => return Err(EALREADY),
            Some(host) if host.peer_addr().is_some() => return Err(EISCONN),
            _ => {}
        }
        let target = decode_sockaddr(address).ok_or(EINVAL)?;
        socket.host = Some(Box::new(HostSocket::connect(target, mode)?));
        if socket.nonblocking {
            return Err(EINPROGRESS);
        }
        let host = socket.host.as_mut().unwrap();
        let start = Instant::now();
        while host.is_connecting() && start.elapsed() < BLOCKING_LIMIT {
            std::thread::sleep(WAIT_STEP);
            host.pump();
        }
        match host.take_error() {
            0 if host.peer_addr().is_some() => Ok(()),
            0 => Err(ETIMEDOUT),
            code => Err(code),
        }
    }

    /// `accept`: the new socket's descriptor and the peer's address.
    pub fn accept_socket(&mut self, fd: i32) -> Result<(i32, Vec<u8>), i32> {
        let socket = self.host_socket(fd).ok_or(9)?;
        let domain = socket.domain;
        let blocking = !socket.nonblocking;
        let host = socket.host.as_mut().ok_or(EAGAIN)?;
        let start = Instant::now();
        let (accepted, peer) = loop {
            match host.accept() {
                Err(EAGAIN) if blocking && start.elapsed() < BLOCKING_LIMIT => {
                    std::thread::sleep(WAIT_STEP);
                }
                result => break result?,
            }
        };
        let fd = self.insert_socket(domain, SOCK_STREAM, Some(Box::new(accepted)));
        Ok((fd, encode_sockaddr(peer)))
    }

    /// Reads from a host socket, or `None` for other descriptors.
    pub fn socket_read(&mut self, fd: i32, limit: usize) -> Option<Result<Vec<u8>, i32>> {
        let socket = self.host_socket(fd)?;
        let blocking = !socket.nonblocking;
        let host = socket.host.as_mut()?;
        let start = Instant::now();
        loop {
            match host.read(limit) {
                Err(EAGAIN) if blocking && start.elapsed() < BLOCKING_LIMIT => {
                    std::thread::sleep(WAIT_STEP);
                }
                result => return Some(result),
            }
        }
    }

    /// Writes to a host socket, or `None` for other descriptors.
    pub fn socket_write(&mut self, fd: i32, bytes: &[u8]) -> Option<Result<usize, i32>> {
        let socket = self.host_socket(fd)?;
        let blocking = !socket.nonblocking;
        let host = socket.host.as_mut()?;
        let start = Instant::now();
        loop {
            match host.write(bytes) {
                Err(EAGAIN) if blocking && start.elapsed() < BLOCKING_LIMIT => {
                    std::thread::sleep(WAIT_STEP);
                }
                result => return Some(result),
            }
        }
    }

    /// `FIONREAD` for a host socket.
    pub fn socket_available(&mut self, fd: i32) -> Option<usize> {
        Some(self.host_socket(fd)?.host.as_mut()?.available())
    }

    /// `getsockopt(SO_ERROR)`.
    pub fn socket_error(&mut self, fd: i32) -> Option<i32> {
        Some(
            self.host_socket(fd)?
                .host
                .as_mut()
                .map_or(0, |host| host.take_error()),
        )
    }

    pub fn socket_kind(&mut self, fd: i32) -> Option<i32> {
        Some(self.host_socket(fd)?.kind)
    }

    pub fn socket_nonblocking(&mut self, fd: i32) -> Option<bool> {
        Some(self.host_socket(fd)?.nonblocking)
    }

    /// `O_NONBLOCK` or `FIONBIO`; false if `fd` isn't a socket.
    pub fn set_socket_nonblocking(&mut self, fd: i32, enabled: bool) -> bool {
        self.host_socket(fd)
            .map(|socket| socket.nonblocking = enabled)
            .is_some()
    }

    /// `setsockopt(IPPROTO_TCP, TCP_NODELAY)`.
    pub fn set_socket_no_delay(&mut self, fd: i32, enabled: bool) {
        if let Some(host) = self.host_socket(fd).and_then(|socket| socket.host.as_mut()) {
            host.set_no_delay(enabled);
        }
    }

    /// `getpeername`.
    pub fn socket_peer(&mut self, fd: i32) -> Result<Vec<u8>, i32> {
        let socket = self.host_socket(fd).ok_or(9)?;
        socket
            .host
            .as_ref()
            .and_then(|host| host.peer_addr())
            .map(encode_sockaddr)
            .ok_or(ENOTCONN)
    }
}

/// Sleeps on the host until `ready` holds or real time reaches the guest
/// `deadline`, and returns the guest time to continue at: `now` plus the real
/// time spent, at most `deadline`.
pub fn wait_for_host(
    vfs: &mut GuestVfs,
    now: u64,
    deadline: u64,
    mut ready: impl FnMut(&GuestVfs) -> bool,
) -> u64 {
    let start = Instant::now();
    let budget = deadline.saturating_sub(now);
    loop {
        vfs.pump_network(true);
        let elapsed = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        if elapsed >= budget {
            return deadline;
        }
        if ready(vfs) {
            return now + elapsed;
        }
        std::thread::sleep(WAIT_STEP.min(Duration::from_nanos(budget - elapsed)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_until(socket: &mut HostSocket, done: impl Fn(&HostSocket) -> bool) {
        let start = Instant::now();
        while !done(socket) {
            assert!(start.elapsed() < Duration::from_secs(10), "timed out");
            socket.pump();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn kevent_change(
        fd: i32,
        filter: i16,
        flags: u16,
    ) -> [u8; crate::simulator_darwin::KEVENT_BYTES] {
        let mut change = [0_u8; crate::simulator_darwin::KEVENT_BYTES];
        change[..8].copy_from_slice(&(fd as u64).to_le_bytes());
        change[8..10].copy_from_slice(&filter.to_le_bytes());
        change[10..12].copy_from_slice(&flags.to_le_bytes());
        change
    }

    fn wait_for_events(vfs: &mut GuestVfs, queue: i32) -> Vec<[u8; 32]> {
        let start = Instant::now();
        loop {
            vfs.pump_network(true);
            let events = vfs.kqueue_take_events(queue, 16).unwrap();
            if !events.is_empty() {
                return events;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "no kqueue event");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn guest_sockets_connect_accept_and_report_kqueue_events() {
        let mut vfs = GuestVfs::new();
        vfs.net.mode = NetworkMode::Offline;
        let server = vfs.alloc_socket(AF_INET, SOCK_STREAM).unwrap();
        vfs.bind_socket(server, &encode_sockaddr("127.0.0.1:0".parse().unwrap()))
            .unwrap();
        vfs.listen_socket(server).unwrap();
        let address = vfs.socket_name(server).unwrap();
        assert_ne!(decode_sockaddr(&address).unwrap().port(), 0);

        let client = vfs.alloc_socket(AF_INET, SOCK_STREAM).unwrap();
        assert!(vfs.set_socket_nonblocking(client, true));
        assert_eq!(vfs.connect_socket(client, &address), Err(EINPROGRESS));
        assert_eq!(vfs.connect_socket(client, &address), Err(EALREADY));

        let queue = vfs.alloc_kqueue();
        // EV_ADD | EV_CLEAR, as Dart's event handler registers sockets.
        vfs.update_kqueue(queue, &kevent_change(client, -2, 0x21))
            .unwrap();
        vfs.update_kqueue(queue, &kevent_change(server, -1, 0x01))
            .unwrap();
        let mut writable = false;
        let mut acceptable = false;
        while !(writable && acceptable) {
            for event in wait_for_events(&mut vfs, queue) {
                let fd = u64::from_le_bytes(event[..8].try_into().unwrap()) as i32;
                writable |= fd == client;
                acceptable |= fd == server;
            }
        }
        assert_eq!(vfs.socket_error(client), Some(0));
        let (accepted, peer) = vfs.accept_socket(server).unwrap();
        assert_eq!(
            decode_sockaddr(&peer),
            decode_sockaddr(&vfs.socket_name(client).unwrap())
        );
        assert_eq!(vfs.socket_peer(client).unwrap(), address);

        // The cleared write watch stays quiet until the socket changes.
        vfs.update_kqueue(queue, &kevent_change(server, -1, 0x02))
            .unwrap();
        vfs.pump_network(true);
        assert!(vfs.kqueue_take_events(queue, 16).unwrap().is_empty());

        vfs.set_socket_nonblocking(accepted, true);
        vfs.update_kqueue(queue, &kevent_change(accepted, -1, 0x21))
            .unwrap();
        assert_eq!(vfs.socket_read(accepted, 16), Some(Err(EAGAIN)));
        assert_eq!(vfs.socket_write(client, b"ping"), Some(Ok(4)));
        let events = wait_for_events(&mut vfs, queue);
        assert_eq!(u64::from_le_bytes(events[0][16..24].try_into().unwrap()), 4);
        assert_eq!(vfs.socket_available(accepted), Some(4));
        assert_eq!(vfs.socket_read(accepted, 16), Some(Ok(b"ping".to_vec())));

        vfs.close_fd(client);
        let events = wait_for_events(&mut vfs, queue);
        // EV_EOF.
        assert_eq!(
            u16::from_le_bytes(events[0][10..12].try_into().unwrap()) & 0x8000,
            0x8000
        );
        assert_eq!(vfs.socket_read(accepted, 16), Some(Ok(Vec::new())));

        // Offline, only loopback is reachable.
        let other = vfs.alloc_socket(AF_INET, SOCK_STREAM).unwrap();
        assert_eq!(
            vfs.connect_socket(other, &encode_sockaddr("192.0.2.1:80".parse().unwrap())),
            Err(ENETUNREACH)
        );
    }

    #[test]
    fn sockaddr_round_trips() {
        for address in [
            "127.0.0.1:8080".parse::<SocketAddr>().unwrap(),
            "[::1]:443".parse().unwrap(),
        ] {
            let bytes = encode_sockaddr(address);
            assert_eq!(bytes[0] as usize, bytes.len());
            assert_eq!(decode_sockaddr(&bytes), Some(address));
        }
        assert_eq!(decode_sockaddr(&[16, 1, 0, 0]), None);
    }

    #[test]
    fn offline_mode_allows_only_loopback() {
        let unreachable = "192.0.2.1:80".parse().unwrap();
        assert_eq!(
            HostSocket::connect(unreachable, NetworkMode::Offline).err(),
            Some(ENETUNREACH)
        );
        assert_eq!(
            resolve("example.com", NetworkMode::Offline),
            Err(EAI_NONAME)
        );
        assert_eq!(
            resolve("localhost", NetworkMode::Offline).unwrap()[0],
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        );
        assert_eq!(
            resolve("10.0.0.1", NetworkMode::Offline),
            Ok(vec!["10.0.0.1".parse().unwrap()])
        );
    }

    #[test]
    fn loopback_connection_exchanges_bytes() {
        let mut server = HostSocket::listen("127.0.0.1:0".parse().unwrap()).unwrap();
        let address = server.local_addr().unwrap();
        assert!(server.read_readiness().is_none());
        let mut client = HostSocket::connect(address, NetworkMode::Offline).unwrap();
        assert!(client.write_readiness().is_none());
        assert_eq!(client.read(16), Err(EAGAIN));
        wait_until(&mut client, |socket| socket.write_readiness().is_some());
        assert_eq!(client.take_error(), 0);
        assert_eq!(client.peer_addr(), Some(address));
        wait_until(&mut server, |socket| socket.read_readiness().is_some());
        let (mut accepted, _) = server.accept().unwrap();
        assert_eq!(server.accept().err(), Some(EAGAIN));

        assert_eq!(client.write(b"hello"), Ok(5));
        wait_until(&mut accepted, |socket| socket.read_readiness().is_some());
        let readiness = accepted.read_readiness().unwrap();
        assert!(!readiness.eof);
        assert_eq!(accepted.available(), 5);
        assert_eq!(accepted.read(3).unwrap(), b"hel");
        assert_eq!(accepted.read(16).unwrap(), b"lo");
        assert_eq!(accepted.read(16), Err(EAGAIN));

        drop(client);
        wait_until(&mut accepted, |socket| {
            socket.read_readiness().is_some_and(|ready| ready.eof)
        });
        assert_eq!(accepted.read(16), Ok(Vec::new()));
    }

    #[test]
    fn refused_connection_reports_so_error() {
        // Find a free port, then connect after closing its listener.
        let address = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap()
        };
        let mut client = HostSocket::connect(address, NetworkMode::Online).unwrap();
        wait_until(&mut client, |socket| socket.write_readiness().is_some());
        let readiness = client.write_readiness().unwrap();
        assert!(readiness.eof);
        assert_eq!(readiness.error, ECONNREFUSED);
        assert_eq!(client.take_error(), ECONNREFUSED);
        assert_eq!(client.take_error(), 0);
    }

    #[test]
    fn trust_evaluation_uses_custom_anchors_and_hostnames() {
        let pem = |text: &str| -> Vec<u8> {
            let body: String = text
                .lines()
                .filter(|line| !line.starts_with("-----"))
                .collect();
            decode_base64(&body)
        };
        let ca = pem(include_str!("../tests/fixtures/network/ca.pem"));
        let server = pem(include_str!("../tests/fixtures/network/server.pem"));
        let chain = vec![server.clone()];
        assert!(evaluate_trust(&chain, std::slice::from_ref(&ca), true, Some("localhost")).is_ok());
        assert!(
            evaluate_trust(&chain, std::slice::from_ref(&ca), false, Some("127.0.0.1")).is_ok()
        );
        assert!(
            evaluate_trust(&chain, std::slice::from_ref(&ca), true, Some("example.com")).is_err()
        );
        assert!(evaluate_trust(&chain, &[], false, Some("localhost")).is_err());
        assert!(evaluate_trust(&chain, &[server], true, None).is_err());
    }

    fn decode_base64(text: &str) -> Vec<u8> {
        let value = |c: u8| match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            _ => 63,
        };
        let digits: Vec<u8> = text.bytes().filter(|c| *c != b'=').map(value).collect();
        let mut out = Vec::new();
        for chunk in digits.chunks(4) {
            let mut acc = 0_u32;
            for (i, digit) in chunk.iter().enumerate() {
                acc |= u32::from(*digit) << (18 - 6 * i);
            }
            out.extend(&acc.to_be_bytes()[1..chunk.len()]);
        }
        out
    }
}
