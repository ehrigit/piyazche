//! Phase 9 integration at the CLI boundary: configuration drives the
//! registry, health, and selection policy; `run` executes through them;
//! diagnostics explain every decision without leaking configuration
//! secrets. Everything runs on loopback with real subprocesses.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const DEADLINE: Duration = Duration::from_secs(15);
/// Writes a config into a unique scratch directory under the system temp
/// dir (the same convention as the other CLI suites).
fn scratch_config(name: &str, body: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "piyazche-pathsel-{name}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let path = dir.join(format!("{name}.toml"));
    std::fs::write(&path, body).expect("write config");
    path
}

fn free_port() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("free port");
    listener.local_addr().expect("addr").port()
}

/// A loopback echo server used as the SOCKS destination.
struct Echo {
    addr: std::net::SocketAddr,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
}

impl Echo {
    fn start() -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("echo bind");
        let addr = listener.local_addr().expect("echo addr");
        let shutdown = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&shutdown);
        thread::spawn(move || {
            listener.set_nonblocking(true).expect("nonblocking echo");
            while !flag.load(std::sync::atomic::Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let mut buf = [0u8; 4096];
                            loop {
                                match stream.read(&mut buf) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => {
                                        if stream.write_all(&buf[..n]).is_err() {
                                            break;
                                        }
                                    }
                                }
                            }
                        });
                    }
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Self { addr, shutdown }
    }

    fn port(&self) -> u16 {
        self.addr.port()
    }
}

impl Drop for Echo {
    fn drop(&mut self) {
        self.shutdown
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// A running `piyazche run` subprocess with its output captured.
struct Running {
    child: Child,
    listening: Receiver<String>,
    stdout: Arc<Mutex<String>>,
    stderr: Arc<Mutex<String>>,
    readers: Vec<std::thread::JoinHandle<()>>,
}

impl Running {
    fn start(config: &std::path::Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_piyazche"))
            .args(["run", "--config", config.to_str().expect("config path")])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start piyazche run");

        let (tx, listening) = mpsc::channel();
        let stdout_pipe = child.stdout.take().expect("stdout");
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
            *out_sink.lock().expect("stdout sink") = all;
        });

        let stderr_pipe = child.stderr.take().expect("stderr");
        let stderr = Arc::new(Mutex::new(String::new()));
        let err_sink = Arc::clone(&stderr);
        let stderr_reader = thread::spawn(move || {
            let mut text = String::new();
            let _ = BufReader::new(stderr_pipe).read_to_string(&mut text);
            *err_sink.lock().expect("stderr sink") = text;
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

    fn shut_down(mut self) -> (i32, String, String) {
        drop(self.child.stdin.take());
        let started = Instant::now();
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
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
        let out = self.stdout.lock().expect("stdout").clone();
        let err = self.stderr.lock().expect("stderr").clone();
        (status.code().unwrap_or(-1), out, err)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// SOCKS5 CONNECT to `127.0.0.1:target` through the proxy; returns the
/// reply code.
fn socks_connect(proxy: u16, target: u16) -> (TcpStream, u8) {
    socks_connect_to(proxy, [127, 0, 0, 1], target)
}

/// SOCKS5 CONNECT to an arbitrary IPv4 destination; returns the reply
/// code. Used to drive genuine transport failures toward addresses that
/// never answer.
fn socks_connect_to(proxy: u16, ip: [u8; 4], target: u16) -> (TcpStream, u8) {
    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy)).expect("connect to proxy");
    client
        .set_read_timeout(Some(DEADLINE))
        .expect("client read timeout");
    client.write_all(&[5, 1, 0]).expect("greeting");
    let mut choice = [0u8; 2];
    client.read_exact(&mut choice).expect("method reply");
    assert_eq!(choice, [5, 0]);
    let mut request = vec![5, 1, 0, 1];
    request.extend_from_slice(&ip);
    request.extend_from_slice(&target.to_be_bytes());
    client.write_all(&request).expect("connect request");
    let mut reply = [0u8; 10];
    client.read_exact(&mut reply).expect("connect reply");
    (client, reply[1])
}

#[test]
fn direct_end_to_end_with_selection_diagnostics() {
    let echo = Echo::start();
    let port = free_port();
    let config = scratch_config(
        "direct-e2e",
        &format!(
            "config_version = 1\n\
             [inbound.socks5]\nenabled = true\nlisten_addr = \"127.0.0.1\"\n\
             port = {port}\nmax_connections = 8\nhandshake_timeout_ms = 5000\n\
             [outbound]\nconnect_timeout_ms = 2000\n"
        ),
    );
    let running = Running::start(&config);
    let proxy = running.port();

    let (mut client, reply) = socks_connect(proxy, echo.port());
    assert_eq!(reply, 0x00, "direct connect through the registry");
    let payload = b"phase9-direct-e2e";
    client.write_all(payload).expect("send payload");
    let mut back = vec![0u8; payload.len()];
    client.read_exact(&mut back).expect("read echo");
    assert_eq!(&back, payload);
    drop(client);

    let (code, out, err) = running.shut_down();
    assert_eq!(code, 0, "{err}");
    // The selection decision is visible in diagnostics, with a reason.
    assert!(err.contains("path.selected"), "{err}");
    assert!(err.contains("path=direct"), "{err}");
    assert!(err.contains("reason="), "{err}");
    assert!(out.contains("segmentation:"), "{out}");
}

#[test]
fn manual_pinned_direct_never_substitutes_when_cooling_down() {
    let echo = Echo::start();
    let port = free_port();
    let config = scratch_config(
        "manual-pin",
        &format!(
            "config_version = 1\n\
             [inbound.socks5]\nenabled = true\nlisten_addr = \"127.0.0.1\"\n\
             port = {port}\nmax_connections = 8\nhandshake_timeout_ms = 5000\n\
             [outbound]\nconnect_timeout_ms = 1000\n\
             [transports.webtunnel]\nenabled = true\n\
             wss_url = \"wss://127.0.0.1:1/tunnel\"\n\
             [selection]\nmode = \"manual\"\npreferred = \"direct\"\n\
             fallback_enabled = false\n"
        ),
    );
    let running = Running::start(&config);
    let proxy = running.port();

    // Three connection attempts that cannot even leave the host (the
    // broadcast address is never routable: the stack reports network
    // unreachable immediately, with no packets and no Internet access)
    // push the pinned path's transport health over the failure threshold
    // and into cooldown. Destinations that actively refuse are endpoint
    // failures and must not do this — that is asserted in the net suite.
    for _ in 0..3 {
        let (_client, reply) = socks_connect_to(proxy, [255, 255, 255, 255], 80);
        assert_ne!(reply, 0x00, "an unreachable destination must fail");
    }

    // While direct is cooling, manual must refuse the connection rather
    // than silently substituting the configured tunnel.
    let (_client, reply) = socks_connect(proxy, echo.port());
    assert_ne!(
        reply, 0x00,
        "a cooling pinned path must fail the connection, not switch"
    );

    let (code, _out, err) = running.shut_down();
    assert_eq!(code, 0, "{err}");
    assert!(
        !err.contains("path.selected path=webtunnel"),
        "the tunnel must never be attempted: {err}"
    );
}

#[test]
fn selection_diagnostics_never_leak_planted_configuration_secrets() {
    let echo = Echo::start();
    let port = free_port();
    let secret = "planted-selection-secret-7f3a9c";
    let config = scratch_config(
        "selection-secret",
        &format!(
            "config_version = 1\n\
             [inbound.socks5]\nenabled = true\nlisten_addr = \"127.0.0.1\"\n\
             port = {port}\nmax_connections = 8\nhandshake_timeout_ms = 5000\n\
             [outbound]\nconnect_timeout_ms = 500\n\
             [transports.webtunnel]\nenabled = true\n\
             wss_url = \"wss://127.0.0.1:1/{secret}/tunnel\"\n\
             [selection]\nmode = \"prefer\"\npreferred = \"direct\"\n\
             fallback_enabled = false\n"
        ),
    );
    let running = Running::start(&config);
    let proxy = running.port();

    // A success and a failure, both explained by selection diagnostics.
    let (mut client, reply) = socks_connect(proxy, echo.port());
    assert_eq!(reply, 0x00);
    let payload = b"selection-secret-probe";
    client.write_all(payload).expect("send payload");
    let mut back = vec![0u8; payload.len()];
    client.read_exact(&mut back).expect("read echo");
    drop(client);
    let (_client, reply) = socks_connect(proxy, free_port());
    assert_ne!(reply, 0x00);

    let (code, out, err) = running.shut_down();
    assert_eq!(code, 0, "{err}");
    let all = format!("{out}\n{err}");
    assert!(
        all.contains("path.selected"),
        "decisions must be explained: {all}"
    );
    assert!(
        !all.contains(secret) && !all.contains("wss://"),
        "the tunnel URL and its path must never appear in diagnostics"
    );
}

#[test]
fn status_prints_a_dry_run_selection_decision() {
    let port = free_port();
    let config = scratch_config(
        "status-decision",
        &format!(
            "config_version = 1\n\
             [inbound.socks5]\nenabled = true\nlisten_addr = \"127.0.0.1\"\n\
             port = {port}\n"
        ),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_piyazche"))
        .args([
            "status",
            "--config",
            config.to_str().expect("config path"),
            "--format",
            "json",
        ])
        .output()
        .expect("run status");
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("\"decision\""), "{text}");
    assert!(text.contains("direct"), "{text}");
}
