//! The real `piyazche` binary running strategies end to end.
//!
//! Data path under test: SOCKS5 client -> `piyazche run` (inbound, coordination
//! plan, segmentation, outbound direct TCP) -> loopback echo server. The echo
//! must receive and return the exact bytes. Counters printed by `run` must equal
//! the application writes the segmenter actually made.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const OK: i32 = 0;
const NOT_IMPLEMENTED: i32 = 4;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "piyazche-strategy-run-{name}-{}-{}",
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

fn piyazche(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_piyazche"))
        .args(args)
        .env_remove("PREFIX")
        .stdin(Stdio::null())
        .output()
        .expect("run piyazche")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Echo server on loopback that serves any number of connections.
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

/// A TLS ClientHello record of a realistic shape, with an SNI extension.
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

/// A running `piyazche run`, with stdout and stderr captured in full.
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

        let (tx, listening) = mpsc::channel();
        let stdout_pipe = child.stdout.take().unwrap();
        let stdout = Arc::new(Mutex::new(String::new()));
        let out_sink = Arc::clone(&stdout);
        let stdout_reader = thread::spawn(move || {
            let mut reader = BufReader::new(stdout_pipe);
            let mut first = String::new();
            if reader.read_line(&mut first).is_ok() {
                let _ = tx.send(first.clone());
            }
            let mut rest = String::new();
            let _ = reader.read_to_string(&mut rest);
            *out_sink.lock().unwrap() = first + &rest;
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
            .recv_timeout(Duration::from_secs(10))
            .expect("run must report its listening address");
        line.trim()
            .strip_prefix("socks5 listening on 127.0.0.1:")
            .expect("loopback listener line")
            .parse()
            .expect("port")
    }

    /// Closes standard input (graceful shutdown), waits, and returns the code
    /// together with the full stdout and stderr.
    fn shutdown(mut self) -> (i32, String, String) {
        drop(self.child.stdin.take());
        let started = Instant::now();
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "run did not exit"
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

/// SOCKS5 CONNECT to `target` on loopback. Returns the connected stream.
fn socks_connect(proxy: u16, target: u16) -> TcpStream {
    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy)).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    client.write_all(&[5, 1, 0]).unwrap();
    let mut choice = [0u8; 2];
    client.read_exact(&mut choice).unwrap();
    assert_eq!(choice, [5, 0]);
    let mut request = vec![5, 1, 0, 1, 127, 0, 0, 1];
    request.extend_from_slice(&target.to_be_bytes());
    client.write_all(&request).unwrap();
    let mut reply = [0u8; 10];
    client.read_exact(&mut reply).unwrap();
    assert_eq!(reply[1], 0, "CONNECT must succeed");
    client
}

/// Sends `payload` through the proxy and returns exactly what came back.
fn round_trip(proxy: u16, target: u16, payload: &[u8]) -> Vec<u8> {
    let mut client = socks_connect(proxy, target);
    client.write_all(payload).unwrap();
    let mut back = vec![0u8; payload.len()];
    client.read_exact(&mut back).unwrap();
    back
}

fn segmentation_config(port: u16, size: u32, delay: u32, extra: &str) -> String {
    format!(
        "config_version = 1\n{extra}[inbound.socks5]\nenabled = true\nlisten_addr = \"127.0.0.1\"\nport = {port}\n\
         [strategies.segmentation]\nenabled = true\nfragment_size = {size}\nfragment_delay_ms = {delay}\n"
    )
}

#[test]
fn segmentation_through_run_delivers_exact_bytes_and_reports_real_writes() {
    let scratch = Scratch::new("seg-on");
    let echo = echo_server();
    let port = free_port();
    let config = scratch.config(&segmentation_config(port, 32, 0, ""));
    let running = Running::start(&config);
    let proxy = running.port();

    let hello = client_hello("planted-sni-host.example");
    let mut payload = hello.clone();
    payload.extend_from_slice(b"TRAILING-APPLICATION-DATA");
    let back = round_trip(proxy, echo, &payload);
    assert_eq!(
        back, payload,
        "echo must receive and return the exact bytes"
    );

    let (code, out, err) = running.shutdown();
    assert_eq!(code, OK, "stderr: {err}");

    // Writes are ceil(record / fragment_size); the trailing bytes ride along
    // with the last application write of the ClientHello step, not as a
    // separate counted write.
    let expected = hello.len().div_ceil(32);
    assert!(
        out.contains(&format!(
            "segmentation: 1 connection(s), {expected} application write(s)"
        )),
        "stdout: {out}"
    );
    assert!(
        err.contains(&format!(
            "strategy.applied id=1 strategy=segmentation writes={expected}"
        )),
        "{err}"
    );
    assert!(
        err.contains(&format!("segmented_writes={expected}")),
        "{err}"
    );
    assert!(err.contains("net.connection.started id=1"), "{err}");
    assert!(err.contains("net.connection.completed id=1"), "{err}");
}

#[test]
fn with_segmentation_disabled_the_normal_path_is_unchanged() {
    let scratch = Scratch::new("seg-off");
    let echo = echo_server();
    let port = free_port();
    let config = scratch.config(&format!(
        "config_version = 1\n[inbound.socks5]\nenabled = true\nlisten_addr = \"127.0.0.1\"\nport = {port}\n"
    ));
    let running = Running::start(&config);
    let proxy = running.port();

    let payload = client_hello("disabled.example");
    let back = round_trip(proxy, echo, &payload);
    assert_eq!(back, payload);

    let (code, out, err) = running.shutdown();
    assert_eq!(code, OK, "{err}");
    assert!(
        out.contains("segmentation: 0 connection(s), 0 application write(s)"),
        "{out}"
    );
    assert!(!err.contains("strategy.applied"), "{err}");
    assert!(!err.contains("strategy.enabled"), "{err}");
    assert!(err.contains("coordination.plan.created"), "{err}");
    assert!(err.contains("applied=0"), "{err}");
}

#[test]
fn sni_under_degrade_is_reported_dropped_and_segmentation_still_runs_exactly() {
    let scratch = Scratch::new("sni-degrade");
    let echo = echo_server();
    let port = free_port();
    let extra =
        "[selection]\nunsupported_combination = \"degrade\"\n[strategies.sni]\nenabled = true\n";
    let config = scratch.config(&segmentation_config(port, 40, 0, extra));
    let running = Running::start(&config);
    let proxy = running.port();

    let payload = client_hello("sni-degrade.example");
    let back = round_trip(proxy, echo, &payload);
    assert_eq!(back, payload, "degraded plan must not change bytes");

    let (code, out, err) = running.shutdown();
    assert_eq!(code, OK, "{err}");
    assert!(err.contains("strategy.unsupported strategy=sni"), "{err}");
    // SNI's conflict with segmentation does not drop segmentation, so no conflict
    // was detected for a strategy that runs.
    assert!(!err.contains("coordination.conflict.detected"), "{err}");
    assert!(err.contains("dropped=1"), "{err}");
    assert!(
        err.contains("strategy.applied id=1 strategy=segmentation"),
        "{err}"
    );
    // SNI must never be presented as applied.
    assert!(!err.contains("strategy.applied id=1 strategy=sni"), "{err}");
    assert!(out.contains("segmentation: 1 connection(s)"), "{out}");
}

#[test]
fn sni_under_reject_refuses_run_before_anything_binds() {
    let scratch = Scratch::new("sni-reject");
    let port = free_port();
    let config = scratch.config(&format!(
        "config_version = 1\n[inbound.socks5]\nenabled = true\nlisten_addr = \"127.0.0.1\"\nport = {port}\n\
         [strategies.sni]\nenabled = true\n"
    ));
    let output = piyazche(&["run", "--config", path_str(&config)]);
    assert_eq!(output.status.code(), Some(NOT_IMPLEMENTED));
    assert!(
        !text(&output.stdout).contains("listening"),
        "{}",
        text(&output.stdout)
    );
    assert!(
        text(&output.stderr).contains("strategy.unsupported strategy=sni"),
        "{}",
        text(&output.stderr)
    );
    assert!(
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok(),
        "port must stay free"
    );
}

#[test]
fn an_enabled_transport_is_refused_by_run_before_the_port_is_bound() {
    let scratch = Scratch::new("transport");
    let port = free_port();
    let exe = scratch.0.join("snowflake-client");
    let config = scratch.config(&format!(
        "config_version = 1\n[inbound.socks5]\nenabled = true\nlisten_addr = \"127.0.0.1\"\nport = {port}\n\
         [transports.snowflake]\nenabled = true\nexecutable = \"{}\"\n",
        exe.display()
    ));
    // Degrade must not change this: transports are never silently replaced.
    let config_degrade = scratch.config(&format!(
        "config_version = 1\n[selection]\nunsupported_combination = \"degrade\"\n\
         [inbound.socks5]\nenabled = true\nlisten_addr = \"127.0.0.1\"\nport = {port}\n\
         [transports.snowflake]\nenabled = true\nexecutable = \"{}\"\n",
        exe.display()
    ));
    for file in [&config, &config_degrade] {
        let output = piyazche(&["run", "--config", path_str(file)]);
        assert_eq!(output.status.code(), Some(NOT_IMPLEMENTED));
        assert!(!text(&output.stdout).contains("listening"));
        assert!(!text(&output.stderr).contains("net.listening"));
        assert!(text(&output.stderr).contains("transports.snowflake"));
        assert!(
            !exe.exists(),
            "no transport executable may be started or created"
        );
    }
    assert!(
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok(),
        "port must stay free"
    );
}

#[test]
fn check_and_status_report_strategy_states_without_presenting_unsupported_as_applied() {
    let scratch = Scratch::new("report");
    let port = free_port();
    let seg = scratch.config(&segmentation_config(port, 32, 10, ""));

    let check = piyazche(&["check", "--config", path_str(&seg)]);
    assert_eq!(check.status.code(), Some(OK), "{}", text(&check.stderr));
    assert!(text(&check.stdout).contains("strategy segmentation: applied"));
    assert!(text(&check.stdout).contains("strategy sni: disabled"));

    let status = piyazche(&["status", "--config", path_str(&seg), "--format", "json"]);
    let json = text(&status.stdout);
    assert!(json.contains("\"state\":\"enabled-implemented\""), "{json}");
    assert!(json.contains("\"applied\":[\"segmentation\"]"), "{json}");

    let degrade = scratch.config(
        "config_version = 1\n[selection]\nunsupported_combination = \"degrade\"\n\
         [strategies.sni]\nenabled = true\n[strategies.padding]\nenabled = true\n\
         max_padding_bytes = 64\nmax_overhead_percent = 5\n",
    );
    let check = piyazche(&["check", "--config", path_str(&degrade)]);
    assert_eq!(check.status.code(), Some(OK));
    let out = text(&check.stdout);
    assert!(
        out.contains("module strategies.sni: enabled-not-implemented"),
        "{out}"
    );
    assert!(out.contains("strategy sni: dropped"), "{out}");
    assert!(out.contains("strategy padding: dropped"), "{out}");
    assert!(!out.contains("strategy sni: applied"), "{out}");
    assert!(!out.contains("strategy padding: applied"), "{out}");
    let status = piyazche(&["status", "--config", path_str(&degrade)]);
    assert!(
        text(&status.stdout).contains("active connections: not applicable"),
        "{}",
        text(&status.stdout)
    );

    let reject = scratch.config("config_version = 1\n[strategies.padding]\nenabled = true\nmax_padding_bytes = 64\nmax_overhead_percent = 5\n");
    let check = piyazche(&["check", "--config", path_str(&reject)]);
    assert_eq!(check.status.code(), Some(NOT_IMPLEMENTED));
    assert!(text(&check.stdout).contains("coordination: refused"));
}
