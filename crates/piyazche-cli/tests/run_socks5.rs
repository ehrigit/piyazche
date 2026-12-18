//! End-to-end tests of `piyazche run`, `check`, and `status` with the local
//! SOCKS5 listener. They use the real binary and loopback sockets only.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const OK: i32 = 0;
const CONFIG: i32 = 3;
const NOT_IMPLEMENTED: i32 = 4;
const UNAVAILABLE: i32 = 5;

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "piyazche-run-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }

    fn file(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.dir.join(name);
        std::fs::write(&path, contents).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn piyazche(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_piyazche"))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run piyazche")
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("process exited normally")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

/// A port that was free a moment ago. Tests bind it again immediately.
fn free_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn socks_config(port: u16, extra: &str) -> String {
    format!(
        "config_version = 1\n[inbound.socks5]\nenabled = true\nlisten_addr = \"127.0.0.1\"\nport = {port}\n{extra}"
    )
}

/// Echo server on loopback. Its thread ends with the test process.
fn echo_server() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let mut stream = stream;
                let mut buffer = [0u8; 1024];
                while let Ok(n) = stream.read(&mut buffer) {
                    if n == 0 || stream.write_all(&buffer[..n]).is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
}

/// A running `piyazche run` with its output streams drained into channels.
struct Running {
    child: Child,
    first_line: mpsc::Receiver<String>,
    stderr: Arc<Mutex<String>>,
    readers: Vec<std::thread::JoinHandle<()>>,
}

impl Running {
    fn start(config: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_piyazche"))
            .args(["run", "--config", path_str(config)])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start piyazche run");

        let (line_tx, first_line) = mpsc::channel();
        let stdout = child.stdout.take().unwrap();
        let stdout_reader = thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            if reader.read_line(&mut line).is_ok() {
                let _ = line_tx.send(line);
            }
            // Keep draining so the child never blocks on a full pipe.
            let mut sink = Vec::new();
            let _ = reader.read_to_end(&mut sink);
        });

        let captured = Arc::new(Mutex::new(String::new()));
        let mut err_pipe = child.stderr.take().unwrap();
        let sink = Arc::clone(&captured);
        let stderr_reader = thread::spawn(move || {
            let mut text = String::new();
            let _ = err_pipe.read_to_string(&mut text);
            *sink.lock().unwrap() = text;
        });

        Self {
            child,
            first_line,
            stderr: captured,
            readers: vec![stdout_reader, stderr_reader],
        }
    }

    fn listening_addr(&self) -> SocketAddr {
        let line = self
            .first_line
            .recv_timeout(Duration::from_secs(10))
            .expect("run must report its listening address");
        let addr = line
            .trim()
            .strip_prefix("socks5 listening on ")
            .unwrap_or_else(|| panic!("unexpected first line: {line:?}"));
        addr.parse().expect("socket address")
    }

    /// Closes standard input, which is the graceful-shutdown request.
    fn request_shutdown(&mut self) {
        drop(self.child.stdin.take());
    }

    /// Waits for exit and returns the code, failing the test on timeout.
    fn wait(mut self) -> (i32, String) {
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                // The reader threads end when the pipes close at exit;
                // joining them guarantees all output was captured.
                for reader in std::mem::take(&mut self.readers) {
                    let _ = reader.join();
                }
                let text = self.stderr.lock().unwrap().clone();
                return (status.code().unwrap_or(-1), text);
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "piyazche run did not exit after shutdown was requested"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn socks_connect_ipv4(addr: SocketAddr, target: SocketAddr) -> TcpStream {
    let mut client = TcpStream::connect(addr).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    client.write_all(&[5, 1, 0]).unwrap();
    let mut method = [0u8; 2];
    client.read_exact(&mut method).unwrap();
    assert_eq!(method, [5, 0]);

    let mut request = vec![5, 1, 0, 1];
    request.extend_from_slice(&match target.ip() {
        std::net::IpAddr::V4(ip) => ip.octets(),
        std::net::IpAddr::V6(_) => panic!("IPv4 target expected"),
    });
    request.extend_from_slice(&target.port().to_be_bytes());
    client.write_all(&request).unwrap();

    let mut reply = [0u8; 10];
    client.read_exact(&mut reply).unwrap();
    assert_eq!(reply[1], 0, "CONNECT must succeed, reply {reply:?}");
    client
}

#[test]
fn run_serves_socks5_connect_and_exits_cleanly_when_stdin_closes() {
    let scratch = Scratch::new("serve");
    let port = free_port();
    let config = scratch.file("socks.toml", &socks_config(port, ""));
    let echo = echo_server();

    let mut running = Running::start(&config);
    let listening = running.listening_addr();
    assert_eq!(listening, SocketAddr::from((Ipv4Addr::LOCALHOST, port)));

    let mut client = socks_connect_ipv4(listening, SocketAddr::from((Ipv4Addr::LOCALHOST, echo)));
    client.write_all(b"through the listener").unwrap();
    let mut back = [0u8; 20];
    client.read_exact(&mut back).unwrap();
    assert_eq!(&back, b"through the listener");

    // Shut down while this relay is still open. The client must see it end.
    running.request_shutdown();
    let mut rest = Vec::new();
    client
        .read_to_end(&mut rest)
        .expect("client sees end of stream");
    assert!(rest.is_empty());

    let (exit, stderr) = running.wait();
    assert_eq!(exit, OK, "stderr: {stderr}");
    assert!(stderr.contains("net.stopped"), "{stderr}");
    assert!(stderr.contains("net.connection.completed"), "{stderr}");
    assert!(stderr.contains("end=shutdown"), "{stderr}");
    // Logs identify connections by number only.
    assert!(
        !stderr.contains("127.0.0.1"),
        "address leaked into logs: {stderr}"
    );
}

#[test]
fn run_reports_a_bind_conflict_with_exit_5_and_claims_no_listener() {
    let scratch = Scratch::new("conflict");
    let held = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = held.local_addr().unwrap().port();
    let config = scratch.file("socks.toml", &socks_config(port, ""));

    let output = piyazche(&["run", "--config", path_str(&config)]);
    assert_eq!(code(&output), UNAVAILABLE, "stderr: {}", stderr(&output));
    assert!(
        !stdout(&output).contains("listening"),
        "{}",
        stdout(&output)
    );
    assert!(
        stderr(&output).contains("cannot start SOCKS5 listener"),
        "{}",
        stderr(&output)
    );
    assert!(
        stderr(&output).contains("address in use"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn run_refuses_a_public_listen_address_before_anything_starts() {
    let scratch = Scratch::new("public");
    let config = scratch.file(
        "public.toml",
        "config_version = 1\n[inbound.socks5]\nenabled = true\nlisten_addr = \"0.0.0.0\"\nport = 1080\n",
    );
    let output = piyazche(&["run", "--config", path_str(&config)]);
    assert_eq!(code(&output), CONFIG);
    assert!(stdout(&output).is_empty());
    assert!(
        stderr(&output).contains("inbound.socks5.listen_addr"),
        "{}",
        stderr(&output)
    );
    assert!(
        !stderr(&output).contains("0.0.0.0"),
        "value echoed: {}",
        stderr(&output)
    );
}

#[test]
fn enabled_transport_blocks_run_and_no_listener_is_opened() {
    let scratch = Scratch::new("blocked");
    let port = free_port();
    let config = scratch.file(
        "blocked.toml",
        &socks_config(
            port,
            "[transports.snowflake]\nenabled = true\nexecutable = \"/bin/true\"\n",
        ),
    );
    let output = piyazche(&["run", "--config", path_str(&config)]);
    assert_eq!(
        code(&output),
        NOT_IMPLEMENTED,
        "stderr: {}",
        stderr(&output)
    );
    assert!(!stdout(&output).contains("listening"));
    // The port must still be free: nothing was bound.
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).expect("port must remain free");
}

#[test]
fn run_without_socks5_enabled_starts_nothing() {
    let scratch = Scratch::new("disabled");
    let config = scratch.file(
        "off.toml",
        "config_version = 1\n[inbound.socks5]\nenabled = false\n",
    );
    let output = piyazche(&["run", "--config", path_str(&config)]);
    assert_eq!(code(&output), UNAVAILABLE);
    assert!(stdout(&output).is_empty());
    assert!(stderr(&output).contains("no inbound service is enabled"));
}

#[test]
fn check_bind_tests_the_listener_without_keeping_it() {
    let scratch = Scratch::new("check-ok");
    let port = free_port();
    let config = scratch.file("socks.toml", &socks_config(port, ""));
    let output = piyazche(&["check", "--config", path_str(&config)]);
    assert_eq!(code(&output), OK, "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(
        text.contains("listener 127.0.0.1:") && text.contains("can bind"),
        "{text}"
    );
    assert!(text.contains("no connections were made"), "{text}");
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).expect("check must release the port");
}

#[test]
fn check_reports_an_unavailable_listener_with_exit_5() {
    let scratch = Scratch::new("check-busy");
    let held = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = held.local_addr().unwrap().port();
    let config = scratch.file("socks.toml", &socks_config(port, ""));
    let output = piyazche(&["check", "--config", path_str(&config)]);
    assert_eq!(code(&output), UNAVAILABLE);
    assert!(
        stdout(&output).contains("listener cannot bind"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn check_json_reports_listener_state_as_a_field() {
    let scratch = Scratch::new("check-json");
    let port = free_port();
    let config = scratch.file("socks.toml", &socks_config(port, ""));
    let output = piyazche(&["check", "--format", "json", "--config", path_str(&config)]);
    assert_eq!(code(&output), OK);
    let text = stdout(&output);
    assert!(
        text.contains("\"inbound_socks5_listener\":\"bind ok"),
        "{text}"
    );
    assert!(text.contains("\"result\":\"ok\""), "{text}");
}

#[test]
fn status_describes_the_configured_listener_and_binds_nothing() {
    let scratch = Scratch::new("status");
    let port = free_port();
    let config = scratch.file("socks.toml", &socks_config(port, ""));
    let output = piyazche(&["status", "--config", path_str(&config)]);
    assert_eq!(code(&output), OK, "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(
        text.contains(&format!("inbound.socks5: enabled on 127.0.0.1:{port}")),
        "{text}"
    );
    assert!(text.contains("outbound: direct TCP only"), "{text}");
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).expect("status must not bind");
}

#[test]
fn invalid_outbound_timeout_is_refused_before_run_starts() {
    let scratch = Scratch::new("outbound-bad");
    let config = scratch.file(
        "bad.toml",
        "config_version = 1\n[outbound]\nconnect_timeout_ms = 5\n",
    );
    let output = piyazche(&["run", "--config", path_str(&config)]);
    assert_eq!(code(&output), CONFIG);
    assert!(
        stderr(&output).contains("outbound.connect_timeout_ms"),
        "{}",
        stderr(&output)
    );
}
