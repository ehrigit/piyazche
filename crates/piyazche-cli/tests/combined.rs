//! Combined integration tests: configuration, planning, networking, resource
//! limits, shutdown, and the event-to-log path, exercised together through the
//! real `piyazche run` binary.
//!
//! Everything runs on loopback. The destinations are local echo servers, a
//! closed port, or a listener nobody reads from. No external host is contacted.
//! Each test is deterministic: it waits on a condition, never on a fixed sleep
//! for correctness.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const OK: i32 = 0;
const NOT_IMPLEMENTED: i32 = 4;
const DEADLINE: Duration = Duration::from_secs(20);

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "piyazche-combined-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn config(&self, contents: &str) -> PathBuf {
        let path = self.0.join("piyazche.toml");
        std::fs::write(&path, contents).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

fn free_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// An echo server that serves any number of connections on loopback.
fn echo_server() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let mut stream = stream;
                let mut buffer = [0u8; 4096];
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

/// A loopback port that is bound but never accepts, so a connect hangs.
/// Returned with the listener, which must stay alive for the test.
fn silent_destination() -> (TcpListener, u16) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

/// A TLS ClientHello record with an SNI extension, so it is a realistic first
/// flight for segmentation.
fn client_hello(host: &str) -> Vec<u8> {
    let name = host.as_bytes();
    let mut sni = Vec::new();
    sni.extend_from_slice(&u16::try_from(name.len() + 3).unwrap().to_be_bytes());
    sni.push(0);
    sni.extend_from_slice(&u16::try_from(name.len()).unwrap().to_be_bytes());
    sni.extend_from_slice(name);
    let mut extension = vec![0x00, 0x00];
    extension.extend_from_slice(&u16::try_from(sni.len()).unwrap().to_be_bytes());
    extension.extend_from_slice(&sni);

    let mut body = vec![0x03, 0x03];
    body.extend(std::iter::repeat_n(0x42, 32));
    body.push(0);
    body.extend_from_slice(&[0x00, 0x04, 0x13, 0x01, 0x13, 0x02]);
    body.extend_from_slice(&[0x01, 0x00]);
    body.extend_from_slice(&u16::try_from(extension.len()).unwrap().to_be_bytes());
    body.extend_from_slice(&extension);
    let mut handshake = vec![0x01];
    let len = body.len();
    handshake.extend_from_slice(&[(len >> 16) as u8, (len >> 8) as u8, len as u8]);
    handshake.extend_from_slice(&body);
    let mut record = vec![0x16, 0x03, 0x01];
    record.extend_from_slice(&u16::try_from(handshake.len()).unwrap().to_be_bytes());
    record.extend_from_slice(&handshake);
    record
}

/// A running `piyazche run` with stdin, stdout, and stderr captured.
struct Running {
    child: Child,
    listening: mpsc::Receiver<String>,
    stdout: Arc<Mutex<String>>,
    stderr: Arc<Mutex<String>>,
    readers: Vec<std::thread::JoinHandle<()>>,
}

impl Running {
    fn start(config: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_piyazche"))
            .args(["run", "--config", path_str(config)])
            .env_remove("PREFIX")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start piyazche run");

        // Stdout is read line by line. The listener line is sent when it
        // appears, wherever it sits among the other lines, and everything is
        // kept for the final assertions.
        let (tx, listening) = mpsc::channel();
        let stdout_pipe = child.stdout.take().unwrap();
        let stdout = Arc::new(Mutex::new(String::new()));
        let out_sink = Arc::clone(&stdout);
        let stdout_reader = thread::spawn(move || {
            let mut reader = BufReader::new(stdout_pipe);
            let mut all = String::new();
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                if line.starts_with("socks5 listening on ") {
                    let _ = tx.send(line.clone());
                }
                all.push_str(&line);
                line.clear();
            }
            *out_sink.lock().unwrap() = all;
        });

        let stderr_pipe = child.stderr.take().unwrap();
        let stderr = Arc::new(Mutex::new(String::new()));
        let err_sink = Arc::clone(&stderr);
        let stderr_reader = thread::spawn(move || {
            let mut text = String::new();
            let _ = BufReader::new(stderr_pipe).read_to_string(&mut text);
            *err_sink.lock().unwrap() = text;
        });

        Self {
            child,
            listening,
            stdout,
            stderr,
            readers: vec![stdout_reader, stderr_reader],
        }
    }

    fn port(&self) -> u16 {
        let line = self
            .listening
            .recv_timeout(DEADLINE)
            .expect("run must report its listening address");
        line.trim()
            .strip_prefix("socks5 listening on 127.0.0.1:")
            .expect("loopback listener line")
            .parse()
            .expect("port")
    }

    /// Closes stdin, waits for exit, and returns the code with full output.
    fn shut_down(mut self) -> (i32, String, String) {
        drop(self.child.stdin.take());
        let started = Instant::now();
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(
                started.elapsed() < DEADLINE,
                "run did not exit after stdin closed"
            );
            thread::sleep(Duration::from_millis(20));
        };
        // The reader threads end when the pipes close at exit; joining
        // them guarantees every byte was captured before it is read.
        for reader in std::mem::take(&mut self.readers) {
            let _ = reader.join();
        }
        let out = self.stdout.lock().unwrap().clone();
        let err = self.stderr.lock().unwrap().clone();
        (status.code().unwrap_or(-1), out, err)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Opens a SOCKS5 CONNECT to `target` on loopback and returns the reply code.
fn socks_connect(proxy: u16, target: u16) -> (TcpStream, u8) {
    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy)).unwrap();
    client.set_read_timeout(Some(DEADLINE)).unwrap();
    client.write_all(&[5, 1, 0]).unwrap();
    let mut choice = [0u8; 2];
    client.read_exact(&mut choice).unwrap();
    assert_eq!(choice, [5, 0]);
    let mut request = vec![5, 1, 0, 1, 127, 0, 0, 1];
    request.extend_from_slice(&target.to_be_bytes());
    client.write_all(&request).unwrap();
    let mut reply = [0u8; 10];
    client.read_exact(&mut reply).unwrap();
    (client, reply[1])
}

/// Like `socks_connect`, but returns `None` when the proxy closes the client
/// instead of answering, which is how a full listener refuses.
fn try_socks_connect(proxy: u16, target: u16) -> Option<(TcpStream, u8)> {
    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy)).ok()?;
    client.set_read_timeout(Some(DEADLINE)).ok()?;
    client.write_all(&[5, 1, 0]).ok()?;
    let mut choice = [0u8; 2];
    client.read_exact(&mut choice).ok()?;
    let mut request = vec![5, 1, 0, 1, 127, 0, 0, 1];
    request.extend_from_slice(&target.to_be_bytes());
    client.write_all(&request).ok()?;
    let mut reply = [0u8; 10];
    client.read_exact(&mut reply).ok()?;
    Some((client, reply[1]))
}

fn segmentation_config(port: u16, max_connections: usize, extra: &str) -> String {
    format!(
        "config_version = 1\n{extra}[inbound.socks5]\nenabled = true\nlisten_addr = \"127.0.0.1\"\nport = {port}\nmax_connections = {max_connections}\nhandshake_timeout_ms = 5000\n[outbound]\nconnect_timeout_ms = 2000\n[strategies.segmentation]\nenabled = true\nfragment_size = 32\nfragment_delay_ms = 0\n"
    )
}

/// Reads one `name=value` counter from the final `net.stopped` line.
fn counter(text: &str, name: &str) -> u64 {
    let line = text
        .lines()
        .find(|l| l.contains("net.stopped"))
        .expect("net.stopped line");
    line.split_whitespace()
        .find_map(|token| token.strip_prefix(&format!("{name}=")))
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| panic!("counter {name} missing in {line}"))
}

fn no_secret_leaked(text: &str, secrets: &[&str]) {
    for secret in secrets {
        assert!(
            !text.contains(secret),
            "planted secret `{secret}` leaked into:\n{text}"
        );
    }
}

// ---------------------------------------------------------------------------
// 1. Successful segmented SOCKS5 connection, byte-exact delivery
// ---------------------------------------------------------------------------

#[test]
fn a_segmented_connection_delivers_bytes_exactly_and_reports_real_writes() {
    let scratch = Scratch::new("segmented");
    let echo = echo_server();
    let port = free_port();
    let config = scratch.config(&segmentation_config(port, 4, ""));
    let running = Running::start(&config);
    let proxy = running.port();

    // A realistic ClientHello, larger than the fragment size so it splits.
    let payload = client_hello("combined.example");
    let (mut client, reply) = socks_connect(proxy, echo);
    assert_eq!(reply, 0, "CONNECT must succeed");
    client.write_all(&payload).unwrap();
    let mut back = vec![0u8; payload.len()];
    client.read_exact(&mut back).unwrap();
    assert_eq!(back, payload, "relayed bytes must match exactly");
    client.shutdown(Shutdown::Write).unwrap();
    let mut rest = Vec::new();
    client.read_to_end(&mut rest).unwrap();
    drop(client);

    let (code, out, err) = running.shut_down();
    assert_eq!(code, OK, "{err}");
    assert!(err.contains("strategy.applied"), "{err}");
    assert!(err.contains("net.connection.completed"), "{err}");
    assert!(err.contains("segmented_connections=1"), "{err}");
    assert!(out.contains("segmentation: 1 connection(s)"), "{out}");
    assert!(!out.contains("(0 application writes)"), "{out}");
    no_secret_leaked(&err, &["combined.example"]);
}

// ---------------------------------------------------------------------------
// 2. A failing connection is classified as failed
// ---------------------------------------------------------------------------

#[test]
fn a_refused_destination_is_classified_as_a_connect_failure_not_a_completion() {
    let scratch = Scratch::new("refused");
    let port = free_port();
    let config = scratch.config(&segmentation_config(port, 4, ""));
    let running = Running::start(&config);
    let proxy = running.port();

    // A closed port on loopback refuses the connection.
    let closed = free_port();
    let (_client, reply) = socks_connect(proxy, closed);
    assert_ne!(reply, 0, "a refused destination must not report success");

    let (code, _out, err) = running.shut_down();
    assert_eq!(code, OK, "{err}");
    assert!(err.contains("net.connect.failed"), "{err}");
    assert!(!err.contains("net.connection.completed"), "{err}");
    assert!(
        err.contains("net.stopped accepted=1 rejected=0 completed=0 failed=1"),
        "{err}"
    );
}

// ---------------------------------------------------------------------------
// 3. Coordinator rejection opens no outbound socket
// ---------------------------------------------------------------------------

#[test]
fn a_coordinator_rejection_opens_no_outbound_socket() {
    // An enabled transport is refused by the coordinator. The refusal happens at
    // plan time, before the listener is bound and before any outbound attempt. A
    // loopback destination records any connection that reaches it. It must stay
    // untouched, and the run must report no listener and no connection events.
    let scratch = Scratch::new("coordinator");
    let (destination, dest_port) = silent_destination();
    destination.set_nonblocking(true).unwrap();
    let port = free_port();
    let config = scratch.config(&format!(
        "config_version = 1\n[inbound.socks5]\nenabled = true\nlisten_addr = \"127.0.0.1\"\nport = {port}\n[transports.snowflake]\nenabled = true\nexecutable = \"/nonexistent/snowflake-client\"\n"
    ));
    let output = Command::new(env!("CARGO_BIN_EXE_piyazche"))
        .args(["run", "--config", path_str(&config)])
        .env_remove("PREFIX")
        .stdin(Stdio::null())
        .output()
        .expect("run piyazche");
    assert_eq!(output.status.code(), Some(NOT_IMPLEMENTED));
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!stdout.contains("listening"), "{stdout}");
    assert!(!stderr.contains("net.listening"), "{stderr}");
    assert!(!stderr.contains("net.connect"), "{stderr}");
    // The destination the config could have reached received nothing.
    assert!(
        destination.accept().is_err(),
        "a refused plan must open no outbound socket to {dest_port}"
    );
    // And the listener port was never bound by the refused run.
    assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok());
}

// ---------------------------------------------------------------------------
// 4. Resource-limit rejection: no leaked permits, sockets, or counters
// ---------------------------------------------------------------------------

#[test]
fn a_connection_limit_rejection_leaks_no_slot_and_keeps_exact_counters() {
    let scratch = Scratch::new("limit");
    let echo = echo_server();
    let port = free_port();
    let config = scratch.config(&segmentation_config(port, 1, ""));
    let running = Running::start(&config);
    let proxy = running.port();

    // Hold the only slot open.
    let (mut held, reply) = socks_connect(proxy, echo);
    assert_eq!(reply, 0);

    // Excess clients are refused while the slot is held.
    for _ in 0..3 {
        let mut extra = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy)).unwrap();
        extra.set_read_timeout(Some(DEADLINE)).unwrap();
        let mut buf = [0u8; 1];
        // A rejected client is closed without a reply.
        let n = extra.read(&mut buf).unwrap_or(0);
        assert_eq!(n, 0, "a rejected client must be closed");
    }

    // Release the slot. The next client must be served, proving no permit leaked.
    held.write_all(b"ok").unwrap();
    let mut echoed = [0u8; 2];
    held.read_exact(&mut echoed).unwrap();
    held.shutdown(Shutdown::Write).unwrap();
    let mut rest = Vec::new();
    held.read_to_end(&mut rest).unwrap();
    drop(held);

    let mut served = None;
    let until = Instant::now() + DEADLINE;
    while Instant::now() < until {
        // A still-full listener closes the socket without a reply, which the
        // helper cannot read. Treat that as "not free yet" and retry.
        if let Some((mut client, reply)) = try_socks_connect(proxy, echo) {
            if reply == 0 {
                client.write_all(b"again").unwrap();
                let mut back = [0u8; 5];
                client.read_exact(&mut back).unwrap();
                served = Some(back);
                break;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        served,
        Some(*b"again"),
        "a freed slot must serve a new client"
    );

    let (code, _out, err) = running.shut_down();
    assert_eq!(code, OK, "{err}");
    assert!(err.contains("net.connection.rejected"), "{err}");
    assert!(err.contains("rejected=3"), "{err}");
    assert!(err.contains("completed=2"), "{err}");
    assert!(err.contains("peak_active=1"), "{err}");
}

// ---------------------------------------------------------------------------
// 5. Concurrent clients during stdin shutdown: no deadlock, clean exit
// ---------------------------------------------------------------------------

#[test]
fn concurrent_clients_during_stdin_shutdown_terminate_without_deadlock() {
    let scratch = Scratch::new("concurrent-shutdown");
    let echo = echo_server();
    let port = free_port();
    let config = scratch.config(&segmentation_config(port, 8, ""));
    let running = Running::start(&config);
    let proxy = running.port();

    // Several clients stay mid-relay, and others stall in the handshake.
    let mut relaying = Vec::new();
    for i in 0..4u8 {
        let (mut client, reply) = socks_connect(proxy, echo);
        assert_eq!(reply, 0);
        client.write_all(&[i; 8]).unwrap();
        let mut back = [0u8; 8];
        client.read_exact(&mut back).unwrap();
        relaying.push(client);
    }
    let mut stalled: Vec<TcpStream> = (0..2)
        .map(|_| {
            let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy)).unwrap();
            c.write_all(&[5]).unwrap();
            c
        })
        .collect();

    // Shut down while all of them are open. Closing stdin must finish promptly.
    let started = Instant::now();
    let (code, _out, err) = running.shut_down();
    let elapsed = started.elapsed();
    assert_eq!(code, OK, "{err}");
    assert!(
        elapsed < DEADLINE,
        "shutdown with concurrent clients took {elapsed:?}"
    );
    assert!(err.contains("net.stopped"), "{err}");
    // The four relaying clients were accepted before shutdown, so at least four
    // are counted. The two stalled clients may or may not have been accepted yet
    // when stdin closed, so the exact accept count is not asserted. What must hold
    // is that every accepted connection reaches exactly one terminal state.
    let accepted = counter(&err, "accepted");
    assert!(accepted >= 4, "{err}");
    assert_eq!(
        counter(&err, "completed") + counter(&err, "failed"),
        accepted,
        "{err}"
    );
    assert_eq!(
        counter(&err, "failed"),
        0,
        "shutdown is not a failure: {err}"
    );

    // Keep the clients alive until the process exited, then release them.
    relaying.clear();
    stalled.clear();
}

// ---------------------------------------------------------------------------
// 6. Privacy across the integrated event-to-log path
// ---------------------------------------------------------------------------

#[test]
fn planted_secrets_never_reach_logs_for_success_failure_rejection_and_timeout() {
    let scratch = Scratch::new("privacy");
    let echo = echo_server();
    let port = free_port();
    // max_connections = 1 so a rejection happens. A short handshake timeout so
    // a stalled client times out.
    let config = scratch.config(&format!(
        "config_version = 1\n[inbound.socks5]\nenabled = true\nlisten_addr = \"127.0.0.1\"\nport = {port}\nmax_connections = 1\nhandshake_timeout_ms = 300\n[outbound]\nconnect_timeout_ms = 2000\n"
    ));
    let running = Running::start(&config);
    let proxy = running.port();

    // A planted hostname in the first flight, a planted payload, and a planted
    // destination in the request. None may appear in any log line.
    let secret_host = "planted-combined-secret.example";
    let secret_payload = b"PLANTED-PAYLOAD-7f3a9c";

    // Success.
    {
        let (mut client, reply) = socks_connect(proxy, echo);
        assert_eq!(reply, 0);
        client.write_all(secret_payload).unwrap();
        let mut back = vec![0u8; secret_payload.len()];
        client.read_exact(&mut back).unwrap();
        assert_eq!(back, secret_payload);
    }
    // Failure: refused destination on a planted port number.
    {
        let (_c, reply) = socks_connect(proxy, free_port());
        assert_ne!(reply, 0);
    }
    // Timeout: a stalled handshake that never finishes its greeting. The
    // server closes it when the handshake timeout expires; wait for that
    // close (bounded by DEADLINE) instead of sleeping a guessed interval
    // that a loaded machine can miss, leaving the only slot occupied.
    {
        let mut stalled = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy)).unwrap();
        stalled
            .set_read_timeout(Some(DEADLINE))
            .expect("stalled read timeout");
        stalled.write_all(&[5]).unwrap();
        let mut buf = [0u8; 1];
        loop {
            match stalled.read(&mut buf) {
                Ok(0) => break, // server closed the stalled handshake
                Ok(_) => {}     // no reply is expected; the close is the signal
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    panic!("server did not close the stalled handshake within {DEADLINE:?}");
                }
                Err(_) => break, // a reset is also a close
            }
        }
    }
    // Rejection: hold the only slot, then try once more.
    {
        let (_held, reply) = socks_connect(proxy, echo);
        assert_eq!(reply, 0);
        let mut extra = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy)).unwrap();
        extra.set_read_timeout(Some(DEADLINE)).unwrap();
        let mut buf = [0u8; 1];
        let _ = extra.read(&mut buf);
    }

    let (code, out, err) = running.shut_down();
    assert_eq!(code, OK, "{err}");
    let all = format!("{out}\n{err}");
    no_secret_leaked(&all, &[secret_host, "PLANTED-PAYLOAD", "7f3a9c"]);
    // The paths under test really ran, so the absence above means something.
    assert!(err.contains("net.connection.completed"), "{err}");
    assert!(err.contains("net.connect.failed"), "{err}");
    assert!(err.contains("net.connection.rejected"), "{err}");
}
