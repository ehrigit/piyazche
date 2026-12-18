//! End-to-end tests of the webtunnel transport: a local TLS/WebSocket echo
//! tunnel, the real coordination plan, the real outbound engine, and the
//! real SOCKS5 server and relay. Nothing here touches the Internet, assumes
//! a peer buffer size, or sleeps to synchronise: the tunnel is started
//! before the client, handshake steps are ordered by the protocol itself,
//! and waits are bounded by the connection timeouts under test.
//!
//! The certificate fixtures under `tests/fixtures/` are a throwaway test CA
//! and a leaf for `localhost`/`127.0.0.1` generated with openssl. The keys
//! are public test material and must never be used for anything else.

mod common;

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use common::*;
use piyazche_net::coordination::{CoordinationSettings, ExecutionPlan};
use piyazche_net::outbound::webtunnel::accept_value;
use piyazche_net::outbound::WebTunnelSettings;
use piyazche_net::Event;
use rustls::pki_types::CertificateDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};

const CONNECT: u8 = 1;
const TARGET_HOST: &str = "example.test";
const TARGET_PORT: u16 = 443;

fn fixture(name: &str) -> String {
    format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
}

/// The plan the coordinator must build when webtunnel is selected.
fn webtunnel_plan() -> ExecutionPlan {
    ExecutionPlan::build(&CoordinationSettings {
        enabled_transports: vec!["transports.webtunnel"],
        preferred: Some("webtunnel".to_string()),
        strategies: Vec::new(),
        policy: piyazche_net::coordination::UnsupportedPolicy::Reject,
        mode: piyazche_net::coordination::SelectionMode::Manual,
        fallback: piyazche_net::coordination::FallbackRule::default(),
    })
    .expect("webtunnel plan")
}

fn settings_for(addr_port: u16, ca_file: &str) -> WebTunnelSettings {
    WebTunnelSettings::new(
        &format!("wss://127.0.0.1:{addr_port}/tunnel"),
        Some(ca_file),
    )
    .expect("tunnel settings")
}

/// Reads an HTTP header block (up to `\r\n\r\n`, bounded).
fn read_headers<R: Read>(reader: &mut R) -> String {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while head.len() < 16 * 1024 {
        reader.read_exact(&mut byte).expect("header byte");
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            return String::from_utf8(head).expect("ascii headers");
        }
    }
    panic!("header block exceeded 16 KiB");
}

fn header_value(head: &str, name: &str) -> Option<String> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().to_string())
    })
}

/// Minimal RFC 6455 server frame reader for what our client sends:
/// masked FIN binary/text frames and close/ping frames.
struct ServerFrames {
    buf: Vec<u8>,
}

struct ServerFrame {
    fin: bool,
    opcode: u8,
    payload: Vec<u8>,
}

impl ServerFrames {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    fn next(&mut self) -> Option<ServerFrame> {
        if self.buf.len() < 2 {
            return None;
        }
        let fin = self.buf[0] & 0x80 != 0;
        let opcode = self.buf[0] & 0x0f;
        let masked = self.buf[1] & 0x80 != 0;
        let mut len = usize::from(self.buf[1] & 0x7f);
        let mut offset = 2;
        if len == 126 {
            if self.buf.len() < 4 {
                return None;
            }
            len = usize::from(u16::from_be_bytes([self.buf[2], self.buf[3]]));
            offset = 4;
        } else if len == 127 {
            if self.buf.len() < 10 {
                return None;
            }
            let mut wide = [0u8; 8];
            wide.copy_from_slice(&self.buf[2..10]);
            len = usize::try_from(u64::from_be_bytes(wide)).expect("frame length");
            offset = 10;
        }
        let mask_len = if masked { 4 } else { 0 };
        if self.buf.len() < offset + mask_len + len {
            return None;
        }
        let mut payload = self.buf[offset + mask_len..offset + mask_len + len].to_vec();
        if masked {
            let mask = &self.buf[offset..offset + 4];
            for (i, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[i % 4];
            }
        }
        self.buf.drain(..offset + mask_len + len);
        Some(ServerFrame {
            fin,
            opcode,
            payload,
        })
    }
}

/// Writes an unmasked (server-side) frame.
fn write_server_frame<W: Write>(writer: &mut W, opcode: u8, payload: &[u8]) {
    let mut frame = vec![0x80 | opcode];
    if payload.len() < 126 {
        frame.push(u8::try_from(payload.len()).expect("length byte"));
    } else if payload.len() <= u16::MAX as usize {
        frame.push(126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        frame.push(127);
        frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(payload);
    writer.write_all(&frame).expect("server frame");
}

#[derive(Clone, Copy)]
enum TunnelMode {
    /// TLS + valid upgrade + binary echo (the happy path).
    Echo,
    /// TLS + valid upgrade request answered with the wrong accept value.
    BadAccept,
    /// Plain HTTP, no TLS at all: an unrelated service on the port.
    PlainHttp,
    /// Accepts TCP and then never speaks: the handshake must time out.
    Silent,
}

struct Tunnel {
    port: u16,
    /// Host header the tunnel observed (target signalling evidence).
    host: Arc<Mutex<Option<String>>>,
    /// Signalled when the tunnel's server side has finished with its client.
    closed: Receiver<()>,
}

fn der(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).expect("fixture bytes")
}

fn server_tls_config() -> std::sync::Arc<rustls::ServerConfig> {
    let certs = vec![CertificateDer::from(der("test-server.der"))];
    // Owned PKCS#8 bytes: the config must outlive this function.
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(rustls::pki_types::PrivatePkcs8KeyDer::from(
        der("test-server-key.der"),
    ));
    #[allow(deprecated)] // same ring provider choice as the production client.
    let config =
        ServerConfig::builder_with_provider(rustls::crypto::ring::default_provider().into())
            .with_safe_default_protocol_versions()
            .expect("protocol versions")
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .expect("test certificate");
    std::sync::Arc::new(config)
}

fn start_tunnel(mode: TunnelMode) -> Tunnel {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind tunnel");
    let port = listener.local_addr().expect("tunnel addr").port();
    let host: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let host_in_server = Arc::clone(&host);
    let (done_tx, done_rx) = mpsc::channel();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("tunnel accept");
        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
        match mode {
            TunnelMode::Silent => {
                // Take the ClientHello and never answer, holding the socket
                // open until the client gives up: an early close here would
                // be an EOF, not the timeout under test.
                let mut sink = [0u8; 1024];
                loop {
                    match stream.read(&mut sink) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
                let _ = done_tx.send(());
            }
            TunnelMode::PlainHttp => {
                let mut stream = stream;
                let _ = stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                let _ = done_tx.send(());
            }
            TunnelMode::Echo | TunnelMode::BadAccept => {
                let mut conn = StreamOwned::new(
                    ServerConnection::new(server_tls_config()).expect("server connection"),
                    stream,
                );
                let head = read_headers(&mut conn);
                *host_in_server.lock().expect("host slot") = header_value(&head, "Host");
                let key = header_value(&head, "Sec-WebSocket-Key").expect("client key");
                let accept = match mode {
                    TunnelMode::BadAccept => {
                        // A syntactically valid but wrong accept value.
                        accept_value("bm90LXRoZS1yaWdodC1rZXktdmFsdWU")
                    }
                    _ => accept_value(&key),
                };
                write!(
                    conn,
                    "HTTP/1.1 101 Switching Protocols\r\n\
                     Upgrade: websocket\r\n\
                     Connection: Upgrade\r\n\
                     Sec-WebSocket-Accept: {accept}\r\n\r\n"
                )
                .expect("101 response");

                let mut frames = ServerFrames::new();
                let mut chunk = [0u8; 8 * 1024];
                loop {
                    let read = match conn.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    frames.push(&chunk[..read]);
                    while let Some(frame) = frames.next() {
                        match frame.opcode {
                            0x8 => {
                                write_server_frame(&mut conn, 0x8, &frame.payload);
                                let _ = done_tx.send(());
                                return;
                            }
                            0x9 => write_server_frame(&mut conn, 0xA, &frame.payload),
                            0xA => {}
                            _ if frame.fin => {
                                write_server_frame(&mut conn, frame.opcode, &frame.payload);
                            }
                            _ => {} // fragmentation: our client sends single frames only
                        }
                    }
                }
                let _ = done_tx.send(());
            }
        }
    });
    Tunnel {
        port,
        host,
        closed: done_rx,
    }
}

/// Drives one CONNECT through the harness and returns the reply.
fn connect_through(harness: &Harness, host: &str, port: u16) -> (TcpStream, common::Reply) {
    let mut client = connect(harness.addr);
    greet(&mut client);
    let reply = request(&mut client, CONNECT, &domain(host), port);
    (client, reply)
}

#[test]
fn webtunnel_relays_a_large_payload_end_to_end_with_exact_byte_accounting() {
    let tunnel = start_tunnel(TunnelMode::Echo);
    let harness = Harness::start_with_webtunnel(
        webtunnel_plan(),
        settings_for(tunnel.port, &fixture("test-ca.pem")),
        Duration::from_secs(5),
    );

    // Payload well above one frame and above any single buffer the relay
    // or the bridge happens to use; the pattern is position-dependent.
    let payload: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();

    let (mut client, reply) = connect_through(&harness, TARGET_HOST, TARGET_PORT);
    assert_eq!(reply.code, 0, "CONNECT through the tunnel must succeed");

    client.write_all(&payload).expect("send payload");
    let mut echoed = vec![0u8; payload.len()];
    client.read_exact(&mut echoed).expect("read echo");
    assert_eq!(echoed, payload, "the tunnel must echo every byte");

    // Target signalling: the SOCKS destination travels in the Host header.
    drop(client);
    let host_seen = tunnel.host.lock().expect("host slot").clone();
    assert_eq!(
        host_seen.as_deref(),
        Some("example.test:443"),
        "the Upgrade request must carry the SOCKS destination as Host"
    );

    // The tunnel's server side must observe the close, which proves the
    // bridge shut the socket down instead of leaking threads.
    tunnel
        .closed
        .recv_timeout(IO_TIMEOUT)
        .expect("tunnel server must finish after the client closes");

    let (summary, events) = harness.stop();
    assert_all_closed(&events);
    assert_ledger_balanced(&summary);

    let started = events
        .iter()
        .find_map(|e| match e {
            Event::ConnectionStarted { transport, .. } => Some(*transport),
            _ => None,
        })
        .expect("ConnectionStarted");
    assert_eq!(started, "webtunnel");

    let closed = events
        .iter()
        .find_map(|e| match e {
            Event::ConnectionClosed { summary, .. } => Some(*summary),
            _ => None,
        })
        .expect("ConnectionClosed");
    assert_eq!(
        closed.bytes_up,
        payload.len() as u64,
        "exact client-to-tunnel bytes"
    );
    assert_eq!(
        closed.bytes_down,
        payload.len() as u64,
        "exact tunnel-to-client bytes"
    );
}

#[test]
fn webtunnel_refuses_a_server_signed_by_another_ca() {
    let tunnel = start_tunnel(TunnelMode::Echo);
    let harness = Harness::start_with_webtunnel(
        webtunnel_plan(),
        settings_for(tunnel.port, &fixture("wrong-ca.pem")),
        Duration::from_secs(5),
    );

    let (client, reply) = connect_through(&harness, TARGET_HOST, TARGET_PORT);
    // Failed (not a timeout): verification happens during the handshake.
    assert_eq!(reply.code, 0x01, "wrong CA must yield general failure");
    drop(client);

    let (_summary, events) = harness.stop();
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::ConnectFailed {
                reason: piyazche_net::outbound::ConnectFailure::Failed,
                ..
            }
        )),
        "the failure must be reported as a connect failure: {events:?}"
    );
}

#[test]
fn webtunnel_refuses_a_non_websocket_service() {
    let tunnel = start_tunnel(TunnelMode::PlainHttp);
    let harness = Harness::start_with_webtunnel(
        webtunnel_plan(),
        settings_for(tunnel.port, &fixture("test-ca.pem")),
        Duration::from_secs(5),
    );

    let (client, reply) = connect_through(&harness, TARGET_HOST, TARGET_PORT);
    // A TLS handshake against a plaintext server fails outright.
    assert_eq!(reply.code, 0x01, "plaintext service must yield failure");
    drop(client);
    let (_summary, events) = harness.stop();
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::ConnectFailed {
                reason: piyazche_net::outbound::ConnectFailure::Failed,
                ..
            }
        )),
        "expected a Failed connect: {events:?}"
    );
}

#[test]
fn webtunnel_refuses_a_wrong_upgrade_accept() {
    let tunnel = start_tunnel(TunnelMode::BadAccept);
    let harness = Harness::start_with_webtunnel(
        webtunnel_plan(),
        settings_for(tunnel.port, &fixture("test-ca.pem")),
        Duration::from_secs(5),
    );

    let (client, reply) = connect_through(&harness, TARGET_HOST, TARGET_PORT);
    assert_eq!(reply.code, 0x01, "wrong accept must yield failure");
    drop(client);
    let (_summary, events) = harness.stop();
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::ConnectFailed {
                reason: piyazche_net::outbound::ConnectFailure::Failed,
                ..
            }
        )),
        "expected a Failed connect: {events:?}"
    );
}

#[test]
fn webtunnel_times_out_against_a_silent_server() {
    let tunnel = start_tunnel(TunnelMode::Silent);
    let harness = Harness::start_with_webtunnel(
        webtunnel_plan(),
        settings_for(tunnel.port, &fixture("test-ca.pem")),
        Duration::from_millis(300),
    );

    let (client, reply) = connect_through(&harness, TARGET_HOST, TARGET_PORT);
    assert_eq!(
        reply.code, 0x04,
        "a silent server must yield host-unreachable (timeout)"
    );
    drop(client);
    tunnel.closed.recv_timeout(IO_TIMEOUT).expect("silent side");
    let (_summary, events) = harness.stop();
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::ConnectFailed {
                reason: piyazche_net::outbound::ConnectFailure::Timeout,
                ..
            }
        )),
        "expected a Timeout connect: {events:?}"
    );
}

#[test]
fn webtunnel_maps_a_refused_endpoint_to_connection_refused() {
    // Bind and immediately drop a listener so the port is closed but real.
    let probe = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("probe bind");
    let port = probe.local_addr().expect("probe addr").port();
    drop(probe);

    let harness = Harness::start_with_webtunnel(
        webtunnel_plan(),
        settings_for(port, &fixture("test-ca.pem")),
        Duration::from_secs(5),
    );
    let (client, reply) = connect_through(&harness, TARGET_HOST, TARGET_PORT);
    assert_eq!(
        reply.code, 0x05,
        "a refused endpoint must yield connection refused"
    );
    drop(client);
    let (_summary, events) = harness.stop();
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::ConnectFailed {
                reason: piyazche_net::outbound::ConnectFailure::Refused,
                ..
            }
        )),
        "expected a Refused connect: {events:?}"
    );
}

#[test]
fn webtunnel_settings_reject_unusable_trust_material() {
    // A ca_file that does not exist is a hard configuration error.
    let missing = WebTunnelSettings::new(
        "wss://127.0.0.1:1/tunnel",
        Some("/nonexistent/piyazche-test-ca.pem"),
    );
    assert!(
        matches!(
            missing,
            Err(piyazche_net::outbound::WebTunnelError::TrustStore(_))
        ),
        "missing ca_file: {:?}",
        missing.as_ref().err()
    );

    // A ca_file with no certificates in it is refused too: verification
    // must never fall back to "trust everything".
    let junk = std::env::temp_dir().join(format!(
        "piyazche-webtunnel-junk-{}-{:?}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::write(&junk, "this is not a certificate\n").expect("write junk");
    let empty = WebTunnelSettings::new("wss://127.0.0.1:1/tunnel", Some(junk.to_str().unwrap()));
    let _ = std::fs::remove_file(&junk);
    assert!(
        matches!(
            empty,
            Err(piyazche_net::outbound::WebTunnelError::TrustStore(_))
        ),
        "empty ca_file: {:?}",
        empty.as_ref().err()
    );

    // A plaintext scheme is refused before any socket is opened.
    let plaintext = WebTunnelSettings::new("ws://127.0.0.1:1/tunnel", None);
    assert!(
        matches!(
            plaintext,
            Err(piyazche_net::outbound::WebTunnelError::Endpoint(_))
        ),
        "ws:// URL: {:?}",
        plaintext.as_ref().err()
    );
}

#[test]
fn webtunnel_is_selected_through_the_path_runtime_end_to_end() {
    // Phase 9: the selector (not a pre-picked plan) chooses webtunnel for
    // this connection, the engine dials the tunnel, and the registry
    // records the outcome on both health dimensions.
    use piyazche_net::coordination::{Coordination, FallbackRule, SelectionMode};
    use piyazche_net::health::HealthSettings;
    use piyazche_net::inbound::Socks5Server;
    use piyazche_net::outbound::{ConnectionObserver, OutboundEngine};
    use piyazche_net::paths::PathId;
    use piyazche_net::selection::{PathRuntime, PathRuntimeConfig, SelectionPolicy, SystemClock};
    use piyazche_net::Shutdown as NetShutdown;
    use std::net::SocketAddr;

    let tunnel = start_tunnel(TunnelMode::Echo);
    let settings = settings_for(tunnel.port, &fixture("test-ca.pem"));
    let runtime = Arc::new(
        PathRuntime::new(PathRuntimeConfig {
            webtunnel_enabled: true,
            arti_enabled: false,
            endpoints: Vec::new(),
            policy: SelectionPolicy {
                mode: SelectionMode::Manual,
                preferred: Some(PathId::WebTunnel),
                min_dwell: Duration::ZERO,
                hysteresis_points: 10,
                fallback: FallbackRule {
                    enabled: false,
                    max_attempts: 0,
                    backoff: Duration::ZERO,
                },
            },
            health: HealthSettings {
                connect_timeout_ms: 5_000,
                probe_interval_secs: 3_600,
                max_concurrent_probes: 2,
                failure_threshold: 3,
                cooldown_secs: 30,
            },
            segmentation: None,
            runner: None,
            clock: Arc::new(SystemClock),
        })
        .expect("path runtime"),
    );
    let engine = OutboundEngine::new(
        Arc::clone(&runtime) as Arc<dyn Coordination>,
        Duration::from_secs(5),
    )
    .with_webtunnel(settings)
    .with_observer(Arc::clone(&runtime) as Arc<dyn ConnectionObserver>);
    let config = piyazche_net::inbound::ServerConfig {
        listen: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        max_connections: 16,
        handshake_timeout: Duration::from_secs(5),
        idle_timeout: Duration::from_secs(30),
    };
    let server = Socks5Server::bind(config, engine).expect("start SOCKS5 server");
    let addr = server.local_addr().expect("listener address");
    let shutdown = NetShutdown::new();
    let flag = shutdown.clone();
    let (sender, events) = mpsc::channel();
    let join = thread::spawn(move || {
        server.serve(&flag, move |event| {
            let _ = sender.send(event);
        })
    });

    let mut client = TcpStream::connect(addr).expect("connect to SOCKS5");
    client
        .set_read_timeout(Some(IO_TIMEOUT))
        .expect("client read timeout");
    greet(&mut client);
    let request = request(&mut client, CONNECT, &domain(TARGET_HOST), TARGET_PORT);
    assert_eq!(request.code, 0x00, "manual pin selects the tunnel");
    let payload = b"runtime-selected-tunnel";
    client.write_all(payload).expect("send payload");
    let mut back = vec![0u8; payload.len()];
    client.read_exact(&mut back).expect("read echo");
    assert_eq!(&back, payload);

    // The decision and the health evidence landed in the registry.
    let records = runtime.take_decisions();
    assert!(
        records
            .iter()
            .any(|record| record.path == PathId::WebTunnel),
        "the decision must name the tunnel: {records:?}"
    );
    let paths = runtime.paths();
    let (_, enabled, transport) = paths
        .iter()
        .find(|(id, _, _)| *id == PathId::WebTunnel)
        .expect("webtunnel registered");
    assert!(*enabled);
    assert_eq!(transport.state, piyazche_net::health::HealthState::Healthy);
    let endpoint = runtime.endpoint_state(PathId::WebTunnel);
    assert_eq!(endpoint.state, piyazche_net::health::HealthState::Healthy);

    drop(client);
    tunnel
        .closed
        .recv_timeout(IO_TIMEOUT)
        .expect("tunnel server must finish after the client closes");
    shutdown.request();
    let summary = join.join().expect("serve did not panic");
    let collected: Vec<Event> = events.try_iter().collect();
    assert_all_closed(&collected);
    assert_ledger_balanced(&summary);
}
