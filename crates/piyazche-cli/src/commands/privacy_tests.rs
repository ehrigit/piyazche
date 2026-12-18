//! Privacy of everything `run` produces: log lines, stdout, error messages, and
//! the serialized diagnostic report built from the same event buffer.
//!
//! The test drives the real `run` path with planted values, then searches every
//! output surface. The listener's own address is printed on stdout by design, so
//! that one line is excluded. Nothing else may contain a planted value.

use super::*;

use std::io::{self, Read};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use piyazche_diagnostics::{new_run_id, DiagnosticReport};

/// Planted payload. Payload bytes are relayed and must never be logged.
const PAYLOAD_SECRET: &str = "PLANTED-PAYLOAD-SECRET-c41e0f";
/// Planted destination name that resolves on loopback.
const PLANTED_HOST: &str = "localhost";
/// Planted destination name that never resolves.
const PLANTED_BAD_HOST: &str = "planted-host-9b07.invalid";
/// Planted host in an endpoint entry. Endpoints are never printed.
const PLANTED_CONFIG_HOST: &str = "planted-config-host-2d6e.example";
/// Planted value that is invalid on purpose. Error messages must not echo it.
const PLANTED_CONFIG_VALUE: &str = "PLANTED-CONFIG-VALUE-71aa";

/// Stand-in for standard input. `read` blocks until the sender is dropped,
/// then reports end of input, which is `run`'s shutdown request.
struct Gate(Receiver<()>);

impl Read for Gate {
    fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
        let _ = self.0.recv();
        Ok(0)
    }
}

/// True when `needle` appears as a whole number, not inside a longer digit run.
fn contains_token(haystack: &str, needle: &str) -> bool {
    haystack.match_indices(needle).any(|(start, _)| {
        let before = haystack[..start].chars().next_back();
        let after = haystack[start + needle.len()..].chars().next();
        let boundary = |c: Option<char>| c.is_none_or(|c| !c.is_ascii_alphanumeric());
        boundary(before) && boundary(after)
    })
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind probe")
        .local_addr()
        .expect("probe address")
        .port()
}

/// Loopback echo server that accepts a bounded number of connections.
fn spawn_echo() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind echo");
    let port = listener.local_addr().expect("echo address").port();
    thread::spawn(move || {
        for stream in listener.incoming().take(4) {
            let Ok(mut stream) = stream else { continue };
            thread::spawn(move || {
                let mut buffer = [0u8; 1024];
                loop {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if stream.write_all(&buffer[..n]).is_err() {
                                break;
                            }
                        }
                    }
                }
            });
        }
    });
    port
}

fn connect_with_retry(port: u16) -> TcpStream {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(stream) => {
                stream
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .expect("timeout");
                return stream;
            }
            Err(error) if Instant::now() < deadline => {
                let _ = error;
                thread::sleep(Duration::from_millis(20));
            }
            Err(error) => panic!("listener never accepted: {error}"),
        }
    }
}

/// SOCKS5 CONNECT with the no-authentication method. Returns the reply code.
fn socks_connect(stream: &mut TcpStream, name: &str, port: u16) -> u8 {
    stream.write_all(&[5, 1, 0]).expect("greeting");
    let mut choice = [0u8; 2];
    stream.read_exact(&mut choice).expect("method choice");
    assert_eq!(choice, [5, 0]);

    let mut request = vec![5, 1, 0, 3, u8::try_from(name.len()).expect("short name")];
    request.extend_from_slice(name.as_bytes());
    request.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&request).expect("request");

    let mut header = [0u8; 4];
    stream.read_exact(&mut header).expect("reply header");
    let rest = match header[3] {
        1 => 4 + 2,
        4 => 16 + 2,
        other => panic!("unexpected reply address type {other}"),
    };
    let mut discard = vec![0u8; rest];
    stream.read_exact(&mut discard).expect("reply address");
    header[1]
}

/// The client side of the scenario. Returns its own source port, which must
/// not appear in any output.
fn client_session(port: u16, echo: u16, gate: Sender<()>) -> u16 {
    let mut first = connect_with_retry(port);
    let client_port = first.local_addr().expect("client address").port();
    let code = socks_connect(&mut first, PLANTED_HOST, echo);
    assert_eq!(code, 0, "CONNECT by name must succeed");
    first.write_all(PAYLOAD_SECRET.as_bytes()).expect("payload");
    let mut echoed = vec![0u8; PAYLOAD_SECRET.len()];
    first.read_exact(&mut echoed).expect("echo");
    assert_eq!(echoed, PAYLOAD_SECRET.as_bytes());
    drop(first);

    let mut second = connect_with_retry(port);
    let bad_code = socks_connect(&mut second, PLANTED_BAD_HOST, 9);
    // Two honest outcomes exist, and the environment decides between
    // them: a resolver answering NXDOMAIN (the RFC 6761 behaviour for
    // `.invalid`) fails the connect as host-unreachable (reply 4), while
    // a resolver that answers for the name anyway — observed on the
    // owner's Termux device — may let the connect succeed (reply 0).
    // Anything else would be a wrong error mapping. The actual code is
    // in the failure message so the environment is visible; the reply
    // mapping itself is covered deterministically by unit tests.
    assert!(
        matches!(bad_code, 0 | 4),
        "bad-host reply {bad_code}: expected success (0, resolver answered)          or host-unreachable (4, resolver refused the name)"
    );
    drop(second);

    let refused_port = free_port();
    let mut third = connect_with_retry(port);
    let refused_code = socks_connect(&mut third, "127.0.0.1", refused_port);
    assert_ne!(
        refused_code, 0,
        "a refused loopback connect must not report success"
    );
    drop(third);

    // Closing the gate asks `run` to shut down.
    drop(gate);
    client_port
}

fn planted_config(port: u16) -> String {
    format!(
        "config_version = 1\n\
         [inbound.socks5]\n\
         enabled = true\n\
         listen_addr = \"127.0.0.1\"\n\
         port = {port}\n\
         [outbound]\n\
         connect_timeout_ms = 2500\n\
         [[endpoints]]\n\
         id = \"planted\"\n\
         host = \"{PLANTED_CONFIG_HOST}\"\n\
         port = 443\n"
    )
}

#[test]
fn run_logs_stdout_and_report_never_expose_planted_values() {
    let echo = spawn_echo();
    let port = free_port();
    let config = Config::parse_str(&planted_config(port)).expect("planted config is valid");
    let loaded = Loaded {
        source: "planted.toml".to_string(),
        result: Ok(config),
    };

    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let client = thread::spawn(move || client_session(port, echo, gate_tx));

    let mut out: Vec<u8> = Vec::new();
    let mut err: Vec<u8> = Vec::new();
    let (code, report) = {
        let mut sink = EventSink::new(
            new_run_id(),
            LogLevel::Debug,
            LogFormat::Text,
            &mut err,
            DEFAULT_EVENT_CAPACITY,
        );
        let code = run(&loaded, Gate(gate_rx), &mut out, &mut sink);
        let config = loaded.result.as_ref().expect("loaded");
        let report = DiagnosticReport {
            run_id: sink.run_id().to_string(),
            generated_at: now_rfc3339_utc(),
            piyazche_version: env!("CARGO_PKG_VERSION").to_string(),
            platform: platform(),
            config: config_summary(&loaded),
            modules: module_summaries(config),
            selection: Some(selection_summary(config)),
            endpoints_configured: Some(config.endpoints.len()),
            limitations: LIMITATIONS.iter().map(|s| (*s).to_string()).collect(),
            events: sink.buffer().iter().cloned().collect(),
            events_dropped: sink.buffer().dropped(),
        };
        (code, report)
    };
    let client_port = client.join().expect("client thread");
    assert_eq!(code, EXIT_SUCCESS, "run must stop cleanly");

    // The listener's own address is printed on purpose. Remove that line only.
    let stdout: String = String::from_utf8(out)
        .expect("stdout is UTF-8")
        .lines()
        .filter(|line| !line.starts_with("socks5 listening on "))
        .collect::<Vec<_>>()
        .join("\n");
    let log = String::from_utf8(err).expect("log is UTF-8");
    let surfaces = [
        ("stdout", stdout),
        ("log", log.clone()),
        ("report json", report.to_json()),
        ("report text", report.to_text()),
    ];

    // The run must have produced connection events, so the scan is meaningful.
    assert!(log.contains("net.connection.completed"), "{log}");
    assert!(log.contains("net.connect.failed"), "{log}");
    assert!(
        report.to_json().contains("net.connection.completed"),
        "report carries the same events as the log"
    );

    for (surface, text) in &surfaces {
        for forbidden in [
            PLANTED_HOST,
            PLANTED_BAD_HOST,
            PLANTED_CONFIG_HOST,
            PAYLOAD_SECRET,
            "127.0.0.1",
            "localhost",
            "::1",
        ] {
            assert!(
                !text.contains(forbidden),
                "{surface} leaks {forbidden:?}:\n{text}"
            );
        }
        for number in [echo, client_port] {
            assert!(
                !contains_token(text, &number.to_string()),
                "{surface} leaks port {number}:\n{text}"
            );
        }
    }
}

#[test]
fn config_error_messages_never_echo_a_planted_value() {
    let bad = format!("config_version = 1\n[inbound.socks5]\nport = \"{PLANTED_CONFIG_VALUE}\"\n");
    let error = Config::parse_str(&bad).expect_err("string port is invalid");
    let loaded = Loaded {
        source: "bad.toml".to_string(),
        result: Err(error),
    };

    let mut out: Vec<u8> = Vec::new();
    let mut err: Vec<u8> = Vec::new();
    let (_tx, rx) = mpsc::channel::<()>();
    {
        let mut sink = EventSink::new(
            new_run_id(),
            LogLevel::Debug,
            LogFormat::Text,
            &mut err,
            DEFAULT_EVENT_CAPACITY,
        );
        let code = run(&loaded, Gate(rx), &mut out, &mut sink);
        assert_eq!(code, ErrorCategory::Config.exit_code());
    }
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out),
        String::from_utf8_lossy(&err)
    );
    assert!(!text.contains(PLANTED_CONFIG_VALUE), "{text}");
    assert!(
        text.contains("port"),
        "the key name should be reported: {text}"
    );
}

#[test]
fn token_matching_only_flags_whole_numbers() {
    assert!(contains_token("port=40123,", "40123"));
    assert!(!contains_token("count=140123", "40123"));
    assert!(!contains_token("x40123", "40123"));
}

#[test]
fn a_relay_error_is_reported_as_a_failed_connection_and_a_clean_end_as_completed() {
    use piyazche_net::{ConnectionSummary, EndReason, Event};

    fn name_for(end: EndReason) -> &'static str {
        // Mirrors the mapping in `record`: only a socket error is a failure.
        let event = Event::ConnectionClosed {
            id: 1,
            summary: ConnectionSummary {
                bytes_up: 0,
                bytes_down: 0,
                duration: Duration::ZERO,
                end,
            },
        };
        let mut buffer: Vec<u8> = Vec::new();
        {
            let mut sink = EventSink::new(
                "run-test",
                LogLevel::Info,
                LogFormat::Text,
                &mut buffer,
                DEFAULT_EVENT_CAPACITY,
            );
            record(event, &mut sink);
        }
        let text = String::from_utf8(buffer).expect("utf-8");
        if text.contains("net.connection.failed") {
            "net.connection.failed"
        } else {
            assert!(text.contains("net.connection.completed"), "{text}");
            "net.connection.completed"
        }
    }

    assert_eq!(name_for(EndReason::Error), "net.connection.failed");
    assert_eq!(name_for(EndReason::Completed), "net.connection.completed");
    assert_eq!(name_for(EndReason::Shutdown), "net.connection.completed");
    assert_eq!(name_for(EndReason::IdleTimeout), "net.connection.completed");
}

/// Sustained failures through the real `record` path, into a sink whose buffer
/// evicts. Planted values in sensitive fields must not survive into any
/// retained event, the writer output, or the serialized buffer, and evicted
/// events must not leave their values behind.
#[test]
fn sustained_failures_with_eviction_never_retain_planted_values() {
    use piyazche_net::{ConnectionSummary, EndReason, HandshakeFailure};

    const PLANTED_SECRET: &str = "PLANTED-EVICT-SECRET-3d91";
    const PLANTED_HOST: &str = "planted-evict-host-6b07.invalid";
    const PLANTED_ADDR: &str = "203.0.113.77";
    const CAPACITY: usize = 16;
    const TOTAL: u64 = 2_000;

    let mut sink = EventSink::new(
        "run-0123456789abcdef",
        LogLevel::Debug,
        LogFormat::Json,
        Vec::<u8>::new(),
        CAPACITY,
    );

    let mut emitted = 0u64;
    for id in 0..TOTAL {
        let event = match id % 4 {
            0 => Event::ConnectionClosed {
                id,
                summary: ConnectionSummary {
                    bytes_up: 1,
                    bytes_down: 2,
                    duration: Duration::ZERO,
                    end: EndReason::Error,
                },
            },
            1 => Event::HandshakeFailed {
                id,
                reason: HandshakeFailure::Timeout,
            },
            2 => Event::HandlerPanicked { id },
            _ => Event::ConnectionRejected { id },
        };
        record(event, &mut sink);
        emitted += 1;
        if id % 500 == 0 {
            // A sensitive field and a planted address, emitted through the
            // same sink. Sensitive keys lose their value at emit time.
            sink.emit(
                LogLevel::Warn,
                "test.planted",
                &[
                    ("password", PLANTED_SECRET),
                    ("destination", PLANTED_HOST),
                    ("peer", PLANTED_ADDR),
                ],
            );
            emitted += 1;
        }
    }

    assert!(
        sink.buffer().len() <= CAPACITY,
        "retention exceeded capacity"
    );
    assert_eq!(sink.buffer().len(), CAPACITY);
    assert_eq!(
        sink.buffer().dropped(),
        emitted - CAPACITY as u64,
        "every evicted event must be counted"
    );

    let mut rendered: Vec<String> = sink.buffer().iter().map(|e| format!("{e:?}")).collect();
    rendered.extend(sink.buffer().iter().map(|e| e.to_json().render()));
    rendered.extend(sink.buffer().iter().map(|e| e.to_text()));
    rendered.push(String::from_utf8(sink.writer().clone()).expect("utf-8 output"));

    for text in &rendered {
        assert!(!text.contains(PLANTED_SECRET), "secret retained: {text}");
        assert!(!text.contains(PLANTED_HOST), "host retained: {text}");
        assert!(!text.contains(PLANTED_ADDR), "address retained: {text}");
        assert!(!text.contains("planted-evict"), "host fragment: {text}");
        assert!(!text.contains("127.0.0.1"), "loopback address: {text}");
        assert!(!text.contains("::1"), "loopback address: {text}");
    }
}
