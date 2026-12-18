//! Resource limits and shutdown through the real `piyazche run` process.
//!
//! These tests drive the binary over loopback: a configured `max_connections`
//! must reject excess clients, and closing standard input must shut down
//! cleanly while a relayed connection is still open.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const DEADLINE: Duration = Duration::from_secs(15);

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "piyazche-resources-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn free_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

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

/// A running `piyazche run`. Its stderr is collected by a reader thread.
struct Running {
    child: Child,
    port: u16,
    stderr: mpsc::Receiver<String>,
    collected: String,
    readers: Vec<std::thread::JoinHandle<()>>,
}

impl Running {
    fn start(config: &std::path::Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_piyazche"))
            .args(["run", "--config", config.to_str().unwrap()])
            .env_remove("PREFIX")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start piyazche run");

        let stdout = child.stdout.take().unwrap();
        let mut reader = BufReader::new(stdout);
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        let port: u16 = first
            .trim()
            .strip_prefix("socks5 listening on 127.0.0.1:")
            .expect("loopback listener line")
            .parse()
            .unwrap();
        // Keep draining stdout so the child never blocks on a full pipe.
        let stdout_reader = thread::spawn(move || {
            let mut rest = String::new();
            let _ = reader.read_to_string(&mut rest);
        });

        let (sender, stderr) = mpsc::channel();
        let pipe = child.stderr.take().unwrap();
        let stderr_reader = thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            port,
            stderr,
            collected: String::new(),
            readers: vec![stdout_reader, stderr_reader],
        }
    }

    /// Waits until a stderr line contains `needle`, or the deadline passes.
    fn wait_for_log(&mut self, needle: &str) -> bool {
        let deadline = Instant::now() + DEADLINE;
        while Instant::now() < deadline {
            match self.stderr.recv_timeout(Duration::from_millis(200)) {
                Ok(line) => {
                    let found = line.contains(needle);
                    self.collected.push_str(&line);
                    self.collected.push('\n');
                    if found {
                        return true;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return false,
            }
        }
        false
    }

    /// Closes standard input and waits for the process to exit.
    fn shut_down(mut self) -> (Option<i32>, String) {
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
        // them guarantees every line was forwarded, after which the
        // channel holds exactly the lines nobody consumed yet.
        for reader in std::mem::take(&mut self.readers) {
            let _ = reader.join();
        }
        while let Ok(line) = self.stderr.try_recv() {
            self.collected.push_str(&line);
            self.collected.push('\n');
        }
        (status.code(), self.collected.clone())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn config(scratch: &Scratch, port: u16, max_connections: usize) -> PathBuf {
    let path = scratch.0.join("piyazche.toml");
    std::fs::write(
        &path,
        format!(
            "config_version = 1\n[logging]\nlevel = \"info\"\n\
             [inbound.socks5]\nenabled = true\nlisten_addr = \"127.0.0.1\"\nport = {port}\n\
             max_connections = {max_connections}\nhandshake_timeout_ms = 10000\n"
        ),
    )
    .unwrap();
    path
}

#[test]
fn max_connections_from_the_config_rejects_excess_clients() {
    let scratch = Scratch::new("limit");
    let mut running = Running::start(&config(&scratch, free_port(), 1));

    // The only slot is held by a client that stays in its handshake.
    let holder = TcpStream::connect((Ipv4Addr::LOCALHOST, running.port)).unwrap();

    // The second client is closed without a reply.
    let mut excess = TcpStream::connect((Ipv4Addr::LOCALHOST, running.port)).unwrap();
    excess.set_read_timeout(Some(DEADLINE)).unwrap();
    let mut buffer = [0u8; 2];
    let outcome = excess.read(&mut buffer);
    assert!(matches!(outcome, Ok(0) | Err(_)), "got {outcome:?}");

    assert!(
        running.wait_for_log("net.connection.rejected"),
        "the rejection must be logged"
    );
    drop(holder);
    drop(excess);

    let (code, log) = running.shut_down();
    assert_eq!(code, Some(0), "{log}");
    assert!(log.contains("reason=connection_limit"), "{log}");
}

#[test]
fn closing_stdin_shuts_down_cleanly_while_a_relay_is_open() {
    let echo = echo_server();
    let scratch = Scratch::new("shutdown");
    let running = Running::start(&config(&scratch, free_port(), 8));

    // An open relayed connection, with data already echoed back.
    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, running.port)).unwrap();
    client.set_read_timeout(Some(DEADLINE)).unwrap();
    client.write_all(&[5, 1, 0]).unwrap();
    let mut choice = [0u8; 2];
    client.read_exact(&mut choice).unwrap();
    client
        .write_all(&[5, 1, 0, 1, 127, 0, 0, 1])
        .and_then(|()| client.write_all(&echo.to_be_bytes()))
        .unwrap();
    let mut reply = [0u8; 10];
    client.read_exact(&mut reply).unwrap();
    assert_eq!(reply[1], 0);
    client.write_all(b"still open").unwrap();
    let mut back = [0u8; 10];
    client.read_exact(&mut back).unwrap();
    assert_eq!(&back, b"still open");

    // Shut down while the relay is still open.
    let (code, log) = running.shut_down();
    assert_eq!(code, Some(0), "{log}");
    assert!(
        log.contains("net.stopped"),
        "the stop must be reported: {log}"
    );

    // The client is closed by the server, not left hanging.
    let mut rest = Vec::new();
    let _ = client.read_to_end(&mut rest);
    let _ = client.shutdown(Shutdown::Both);
}
