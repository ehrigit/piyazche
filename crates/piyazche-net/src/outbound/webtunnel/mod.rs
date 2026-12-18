//! The `webtunnel` transport: WebSocket over TLS, in process.
//!
//! One connection performs exactly these steps, bounded by the engine's
//! connect deadline:
//!
//! 1. TCP to the configured `wss://` endpoint (resolution and connect are
//!    performed by the outbound engine with its resolver gate and
//!    classification).
//! 2. TLS with the system trust store plus an optional `ca_file`. The server
//!    name comes from the endpoint host. Verification failure is fatal; there
//!    is no plaintext and no skip-verification path.
//! 3. An RFC 6455 opening handshake on the TLS stream: `GET <path>` with the
//!    SOCKS destination in the `Host` header (this adapter's target
//!    signalling, documented in the Phase 8 report — it is not claimed to be
//!    wire-compatible with the Tor WebTunnel pluggable transport), validated
//!    `Upgrade`, `Connection`, and `Sec-WebSocket-Accept` headers.
//! 4. A local TCP pair: one end is returned to the caller and carries the
//!    unchanged relay; the other end is pumped to the tunnel by two bridge
//!    threads that translate plain bytes to masked binary frames and back,
//!    answering pings and obeying close frames with bounded buffers.
//!
//! The bridge adds no framing of its own beyond RFC 6455, so the relay's
//! byte accounting and every privacy assertion hold unchanged.

mod crypto;
mod roots;
mod ws;

// Re-exported for health probes: endpoint TLS probes reuse exactly the
// tunnel's trust-store rules (system roots plus the optional `ca_file`).
pub(crate) use roots::trust_store;

// The RFC 6455 accept computation, pinned by the standard test vector, is
// exported so external tests can answer a real handshake with the standard
// rule rather than a private copy of it.
pub use crypto::accept_value;

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, Stream, StreamOwned};

use super::{ConnectFailure, Destination, Host};

/// How long a bridge read waits for socket bytes before releasing the TLS
/// connection lock, so the two bridge threads can never hold it at once.
const BRIDGE_READ_POLL: Duration = Duration::from_millis(100);
/// Socket write attempt bound while flushing a frame. Short, so a stalled
/// peer only keeps the connection lock for one attempt: between attempts the
/// lock is released and the other bridge thread can drain.
const BRIDGE_WRITE_POLL: Duration = Duration::from_millis(100);
/// Hard cap on a single tunnel write, enforced by the flush loop across its
/// lock-releasing attempts. The relay's idle timeout normally ends a stalled
/// connection first; this bound exists so a wedged peer cannot pin a bridge
/// thread forever.
const BRIDGE_WRITE_CAP: Duration = Duration::from_secs(60);
/// Plaintext buffer limit inside the TLS connection: bounded memory under a
/// peer that stops reading while we keep receiving.
const TLS_BUFFER_LIMIT: usize = 64 * 1024;
/// Largest plain read translated into one WebSocket frame. Stays well below
/// RFC 6455's 64 KiB practical frame guidance without assuming any peer
/// buffer size.
const BRIDGE_READ_CHUNK: usize = 32 * 1024;

/// Why the webtunnel transport could not be configured. Messages never embed
/// the endpoint or any other configuration value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebTunnelError {
    /// The `wss://` URL is malformed.
    Endpoint(&'static str),
    /// No usable trust anchors, or `ca_file` cannot be used.
    TrustStore(&'static str),
    /// The TLS client could not be constructed.
    Tls(&'static str),
}

impl std::fmt::Display for WebTunnelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Endpoint(message) => write!(f, "invalid wss_url: {message}"),
            Self::TrustStore(message) => write!(f, "trust store: {message}"),
            Self::Tls(message) => write!(f, "tls: {message}"),
        }
    }
}

impl std::error::Error for WebTunnelError {}

/// Validated endpoint, trust material, and TLS configuration for every
/// webtunnel connection. Built once at startup; contains no secrets.
#[derive(Clone)]
pub struct WebTunnelSettings {
    /// The tunnel server: resolution target for the TCP leg.
    endpoint: Destination,
    /// Name verified against the server certificate (SNI when it is a name).
    server_name: String,
    /// Request target of the Upgrade request; always starts with `/`.
    path: String,
    client_config: Arc<ClientConfig>,
}

impl WebTunnelSettings {
    /// Parses `wss_url` and loads the trust store. Fails fast, before any
    /// listener binds, so a broken tunnel configuration never starts.
    pub fn new(wss_url: &str, ca_file: Option<&str>) -> Result<Self, WebTunnelError> {
        let (host, port, path) = parse_wss_url(wss_url)?;
        let roots = roots::trust_store(ca_file)?;
        // The ring provider is a deliberate choice: aws-lc-rs would add a
        // cmake/native toolchain dependency that Termux and minimal hosts do
        // not carry, and post-quantum key exchange is out of this phase's
        // scope. rustls deprecates the ring provider as a nudge towards
        // post-quantum support, not because it is unsound.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut client_config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| WebTunnelError::Tls("no usable TLS protocol version"))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        client_config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let server_name = host.clone();
        Ok(Self {
            endpoint: Destination {
                host: parse_host(&host),
                port,
            },
            server_name,
            path,
            client_config: Arc::new(client_config),
        })
    }

    /// The tunnel server this settings object dials.
    pub fn endpoint(&self) -> &Destination {
        &self.endpoint
    }
}

fn parse_host(host: &str) -> Host {
    if let Ok(ip) = host.parse() {
        Host::Ip(ip)
    } else {
        Host::Domain(host.to_string())
    }
}

/// Minimal `wss://host[:port][/path[?query]]` parser. Mirrors the config
/// validator's rules; both must agree for a configuration to reach here.
fn parse_wss_url(url: &str) -> Result<(String, u16, String), WebTunnelError> {
    const BAD: WebTunnelError = WebTunnelError::Endpoint("must be a wss:// URL with a host");
    if !url
        .get(..6)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("wss://"))
    {
        return Err(BAD);
    }
    if url
        .chars()
        .any(|c| c.is_control() || c == ' ' || c == '#' || c == '@')
    {
        return Err(BAD);
    }
    let rest = &url[6..];
    let (authority, tail) = match rest.find(['/', '?']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err(BAD);
    }
    let (host, port) = if let Some(inner) = authority.strip_prefix('[') {
        let close = inner.find(']').ok_or(BAD)?;
        let host = &inner[..close];
        let after = &inner[close + 1..];
        let port = match after.strip_prefix(':') {
            Some(p) => p,
            None if after.is_empty() => "",
            None => return Err(BAD),
        };
        (host, port)
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, port),
            None => (authority, ""),
        }
    };
    let host_ok = host.parse::<std::net::IpAddr>().is_ok()
        || (!host.is_empty()
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'));
    if !host_ok {
        return Err(BAD);
    }
    let port = if port.is_empty() {
        443
    } else {
        port.parse().ok().filter(|p: &u16| *p != 0).ok_or(BAD)?
    };
    let path = if tail.is_empty() {
        "/".to_string()
    } else if let Some(stripped) = tail.strip_prefix('?') {
        if stripped.is_empty() {
            return Err(BAD);
        }
        format!("/{tail}")
    } else if tail.starts_with('/') {
        tail.to_string()
    } else {
        return Err(BAD);
    };
    Ok((host.to_string(), port, path))
}

/// Opens the tunnel and returns the stream the unchanged relay will use.
///
/// `sock` is the connected TCP socket to the endpoint; `deadline` bounds the
/// TLS handshake and the WebSocket upgrade together with whatever connect
/// time already elapsed.
pub(crate) fn open(
    settings: &WebTunnelSettings,
    sock: TcpStream,
    destination: &Destination,
    deadline: Instant,
) -> Result<TcpStream, ConnectFailure> {
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or(ConnectFailure::Timeout)?;
    let server_name =
        ServerName::try_from(settings.server_name.clone()).map_err(|_| ConnectFailure::Failed)?;
    let mut conn = ClientConnection::new(Arc::clone(&settings.client_config), server_name)
        .map_err(|_| ConnectFailure::Failed)?;
    conn.set_buffer_limit(Some(TLS_BUFFER_LIMIT));
    let mut stream = StreamOwned::new(conn, sock);
    stream
        .sock
        .set_read_timeout(Some(remaining))
        .map_err(|_| ConnectFailure::Failed)?;
    stream
        .sock
        .set_write_timeout(Some(remaining))
        .map_err(|_| ConnectFailure::Failed)?;

    let host_header = match &destination.host {
        Host::Domain(name) => format!("{}:{}", name, destination.port),
        Host::Ip(ip) => format!("{}:{}", ip, destination.port),
    };
    let leftover = ws::upgrade(&mut stream, &settings.path, &host_header)?;

    // Handshake complete: hand the halves to the bridge threads with their
    // own, longer-lived socket policies (the handshake's deadline-based
    // timeouts must not leak into the relay phase). Writes are bounded by
    // short attempts — `write_frame` releases the connection lock between
    // them and enforces `BRIDGE_WRITE_CAP` across the whole frame.
    let StreamOwned { conn, sock } = stream;
    let sock_up = sock.try_clone().map_err(|_| ConnectFailure::Failed)?;
    sock.set_read_timeout(Some(BRIDGE_READ_POLL))
        .map_err(|_| ConnectFailure::Failed)?;
    sock.set_write_timeout(Some(BRIDGE_WRITE_POLL))
        .map_err(|_| ConnectFailure::Failed)?;
    sock_up
        .set_read_timeout(Some(BRIDGE_READ_POLL))
        .map_err(|_| ConnectFailure::Failed)?;
    sock_up
        .set_write_timeout(Some(BRIDGE_WRITE_POLL))
        .map_err(|_| ConnectFailure::Failed)?;

    // Local TCP pair: the relay keeps its socket semantics (two independent
    // directions, idle timeouts, exact byte counts) while the bridge threads
    // translate the far side.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(map_local_failure)?;
    let relay_end = TcpStream::connect(listener.local_addr().map_err(map_local_failure)?)
        .map_err(map_local_failure)?;
    let (bridge_end, _) = listener.accept().map_err(map_local_failure)?;
    relay_end.set_nodelay(true).map_err(map_local_failure)?;
    bridge_end.set_nodelay(true).map_err(map_local_failure)?;
    let bridge_up = bridge_end.try_clone().map_err(map_local_failure)?;

    let shared = Arc::new(Mutex::new(conn));
    if spawn_up_link(shared.clone(), sock_up, bridge_end).is_err() {
        return Err(ConnectFailure::Failed);
    }
    if spawn_down_link(shared, sock, bridge_up, leftover).is_err() {
        // Dropping `relay_end` closes the local pair, which unlinks the up
        // thread; no bridge thread can outlive the connection.
        return Err(ConnectFailure::Failed);
    }
    Ok(relay_end)
}

fn map_local_failure(error: std::io::Error) -> ConnectFailure {
    let _ = error;
    ConnectFailure::Failed
}

fn lock(conn: &Mutex<ClientConnection>) -> MutexGuard<'_, ClientConnection> {
    conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Writes one complete client frame to the tunnel without holding the
/// connection lock across a blocking socket write.
///
/// The masked frame is queued into rustls under the lock (in memory), then
/// the ciphertext is flushed in short socket attempts. Whenever the socket
/// would block, the lock is released so the down link can keep draining the
/// peer: a peer that stops reading — or a full echo path — must never wedge
/// the two bridge threads against each other. `deadline` caps the whole
/// frame; callers pass `BRIDGE_WRITE_CAP` measured from frame start.
fn write_frame(
    shared: &Mutex<ClientConnection>,
    sock: &mut TcpStream,
    opcode: u8,
    payload: &[u8],
    deadline: Instant,
) -> std::io::Result<()> {
    let frame = ws::encode_frame(opcode, payload);
    {
        let mut conn = lock(shared);
        conn.writer().write_all(&frame)?;
    }
    loop {
        let progressed = {
            let mut conn = lock(shared);
            if !conn.wants_write() {
                return Ok(());
            }
            match conn.write_tls(sock) {
                Ok(0) => false,
                Ok(_) => true,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) =>
                {
                    false
                }
                Err(error) => return Err(error),
            }
            // The guard drops here on every iteration: a blocked socket
            // never keeps the down link from draining.
        };
        if !progressed {
            std::thread::yield_now();
            if Instant::now() >= deadline {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "tunnel write deadline",
                ));
            }
        }
    }
}

/// Reads plain bytes from the local pair and writes masked binary frames to
/// the tunnel. Ends the connection when either side fails.
fn spawn_up_link(
    shared: Arc<Mutex<ClientConnection>>,
    mut sock_up: TcpStream,
    mut local: TcpStream,
) -> std::io::Result<thread::JoinHandle<()>> {
    thread::Builder::new()
        .name("piyazche-wt-up".into())
        .spawn(move || {
            let mut buffer = [0u8; BRIDGE_READ_CHUNK];
            loop {
                let read = match local.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(_) => break,
                };
                let deadline = Instant::now() + BRIDGE_WRITE_CAP;
                if write_frame(
                    &shared,
                    &mut sock_up,
                    ws::OPCODE_BINARY,
                    &buffer[..read],
                    deadline,
                )
                .is_err()
                {
                    break;
                }
            }
            let _ = local.shutdown(Shutdown::Both);
            let _ = sock_up.shutdown(Shutdown::Both);
        })
}

/// Reads tunnel frames and writes their payloads to the local pair,
/// answering pings and echoing close. Ends the connection when either side
/// fails or the peer closes.
fn spawn_down_link(
    shared: Arc<Mutex<ClientConnection>>,
    mut sock_down: TcpStream,
    mut local: TcpStream,
    leftover: Vec<u8>,
) -> std::io::Result<thread::JoinHandle<()>> {
    thread::Builder::new()
        .name("piyazche-wt-down".into())
        .spawn(move || {
            let mut reader = ws::FrameReader::new(leftover);
            let mut chunk = [0u8; BRIDGE_READ_CHUNK];
            'connection: loop {
                let read = {
                    let mut conn = lock(&shared);
                    let mut stream = Stream {
                        conn: &mut *conn,
                        sock: &mut sock_down,
                    };
                    match stream.read(&mut chunk) {
                        Ok(0) => break 'connection,
                        Ok(n) => Some(n),
                        Err(error)
                            if matches!(
                                error.kind(),
                                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                            ) =>
                        {
                            None
                        }
                        Err(_) => break 'connection,
                    }
                };
                if read.is_none() {
                    // An empty poll: back off with the lock released. The up
                    // link needs a guaranteed window to queue and flush its
                    // frames — re-acquiring immediately after a 100 ms hold
                    // starves it on a two-core host.
                    thread::sleep(BRIDGE_READ_POLL);
                }
                if let Some(n) = read {
                    reader.push(&chunk[..n]);
                }
                loop {
                    let frame = match reader.next() {
                        Ok(Some(frame)) => frame,
                        Ok(None) => break,
                        Err(_) => break 'connection,
                    };
                    match frame.opcode {
                        ws::OPCODE_BINARY | ws::OPCODE_TEXT => {
                            if local.write_all(&frame.payload).is_err() {
                                break 'connection;
                            }
                        }
                        ws::OPCODE_PING => {
                            let deadline = Instant::now() + BRIDGE_WRITE_CAP;
                            if write_frame(
                                &shared,
                                &mut sock_down,
                                ws::OPCODE_PONG,
                                &frame.payload,
                                deadline,
                            )
                            .is_err()
                            {
                                break 'connection;
                            }
                        }
                        ws::OPCODE_PONG => {}
                        ws::OPCODE_CLOSE => {
                            let deadline = Instant::now() + BRIDGE_WRITE_CAP;
                            let _ = write_frame(
                                &shared,
                                &mut sock_down,
                                ws::OPCODE_CLOSE,
                                &frame.payload,
                                deadline,
                            );
                            break 'connection;
                        }
                        _ => break 'connection,
                    }
                }
            }
            let _ = local.shutdown(Shutdown::Both);
            let _ = sock_down.shutdown(Shutdown::Both);
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wss_urls_parse_to_endpoint_and_path() {
        assert_eq!(
            parse_wss_url("wss://tunnel.example.com/secret"),
            Ok(("tunnel.example.com".to_string(), 443, "/secret".to_string()))
        );
        assert_eq!(
            parse_wss_url("wss://127.0.0.1:8443"),
            Ok(("127.0.0.1".to_string(), 8443, "/".to_string()))
        );
        assert_eq!(
            parse_wss_url("wss://host.example/path?x=1"),
            Ok(("host.example".to_string(), 443, "/path?x=1".to_string()))
        );
        assert_eq!(
            parse_wss_url("wss://host.example?x=1"),
            Ok(("host.example".to_string(), 443, "/?x=1".to_string()))
        );
        assert_eq!(
            parse_wss_url("wss://[::1]:9443/x"),
            Ok(("::1".to_string(), 9443, "/x".to_string()))
        );
    }

    #[test]
    fn bad_urls_are_rejected() {
        for bad in [
            "http://host/x",
            "ws://host/x",
            "wss://",
            "wss:///path",
            "wss://user@host/",
            "wss://host/#frag",
            "wss://host with space/",
            "wss://host:0/",
            "wss://host:notaport/",
            "wss://[::1/x",
            "wss://host:70000/",
        ] {
            assert!(parse_wss_url(bad).is_err(), "{bad} must be rejected");
        }
    }
}
