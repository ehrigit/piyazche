//! Shared fixtures: a loopback echo server, a SOCKS5 server harness, and a
//! minimal SOCKS5 client. Everything binds to 127.0.0.1 or ::1.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use piyazche_net::coordination::{Coordination, Coordinator, ExecutionPlan};
use piyazche_net::inbound::{ServerConfig, Socks5Server};
use piyazche_net::outbound::{OutboundEngine, WebTunnelSettings};
use piyazche_net::{Event, ServeSummary, Shutdown};

pub const IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Loopback echo server that runs until its shutdown flag is set.
pub struct Echo {
    pub addr: SocketAddr,
    shutdown: Shutdown,
    join: Option<JoinHandle<()>>,
}

impl Echo {
    pub fn start(ip: IpAddr) -> Option<Self> {
        let listener = TcpListener::bind(SocketAddr::new(ip, 0)).ok()?;
        listener.set_nonblocking(true).ok()?;
        let addr = listener.local_addr().ok()?;
        let shutdown = Shutdown::new();
        let flag = shutdown.clone();
        let join = thread::spawn(move || {
            let mut workers = Vec::new();
            while !flag.is_requested() {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        workers.push(thread::spawn(move || echo_one(stream)));
                    }
                    Err(_) => thread::sleep(Duration::from_millis(10)),
                }
            }
            for worker in workers {
                let _ = worker.join();
            }
        });
        Some(Self {
            addr,
            shutdown,
            join: Some(join),
        })
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }
}

impl Drop for Echo {
    fn drop(&mut self) {
        self.shutdown.request();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn echo_one(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let mut buffer = [0u8; 8192];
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
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

/// A running SOCKS5 server on an ephemeral loopback port.
pub struct Harness {
    pub addr: SocketAddr,
    pub shutdown: Shutdown,
    pub events: Receiver<Event>,
    join: Option<JoinHandle<ServeSummary>>,
}

impl Harness {
    pub fn start(max_connections: usize, handshake: Duration, idle: Duration) -> Self {
        Self::try_start(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            max_connections,
            handshake,
            idle,
        )
        .expect("start SOCKS5 server")
    }

    pub fn try_start(
        ip: IpAddr,
        max_connections: usize,
        handshake: Duration,
        idle: Duration,
    ) -> Option<Self> {
        Self::try_start_with(
            ip,
            max_connections,
            handshake,
            idle,
            Arc::new(Coordinator::new(ExecutionPlan::direct_only())),
        )
    }

    /// Starts the server with a coordinator built from `plan`, so tests can run
    /// a real strategy through the real pipeline.
    pub fn start_with_plan(plan: ExecutionPlan) -> Self {
        Self::try_start_with(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            64,
            Duration::from_secs(5),
            Duration::from_secs(30),
            Arc::new(Coordinator::new(plan)),
        )
        .expect("start SOCKS5 server")
    }

    /// Starts the server with any coordinator and explicit limits. Used by the
    /// stability tests, which inject slow or panicking coordinators.
    pub fn start_with_coordination(
        max_connections: usize,
        handshake: Duration,
        idle: Duration,
        coordination: Arc<dyn Coordination>,
    ) -> Self {
        Self::try_start_with(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            max_connections,
            handshake,
            idle,
            coordination,
        )
        .expect("start SOCKS5 server")
    }

    /// Starts the server with an engine prepared for the webtunnel transport:
    /// the plan selects webtunnel, `settings` carries the tunnel URL and
    /// trust material, and `connect_timeout` bounds the tunnel handshake.
    pub fn start_with_webtunnel(
        plan: ExecutionPlan,
        settings: WebTunnelSettings,
        connect_timeout: Duration,
    ) -> Self {
        let config = ServerConfig {
            listen: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            max_connections: 64,
            handshake_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_secs(30),
        };
        let engine = OutboundEngine::new(Arc::new(Coordinator::new(plan)), connect_timeout)
            .with_webtunnel(settings);
        let server = Socks5Server::bind(config, engine).expect("start SOCKS5 server");
        let addr = server.local_addr().expect("listener address");
        let shutdown = Shutdown::new();
        let (sender, events) = mpsc::channel();
        let flag = shutdown.clone();
        let join = thread::spawn(move || {
            server.serve(&flag, move |event| {
                let _ = sender.send(event);
            })
        });
        Self {
            addr,
            shutdown,
            events,
            join: Some(join),
        }
    }

    pub fn try_start_with(
        ip: IpAddr,
        max_connections: usize,
        handshake: Duration,
        idle: Duration,
        coordination: Arc<dyn Coordination>,
    ) -> Option<Self> {
        let config = ServerConfig {
            listen: SocketAddr::new(ip, 0),
            max_connections,
            handshake_timeout: handshake,
            idle_timeout: idle,
        };
        let engine = OutboundEngine::new(coordination, Duration::from_secs(5));
        let server = Socks5Server::bind(config, engine).ok()?;
        let addr = server.local_addr().ok()?;
        let shutdown = Shutdown::new();
        let (sender, events) = mpsc::channel();
        let flag = shutdown.clone();
        let join = thread::spawn(move || {
            server.serve(&flag, move |event| {
                let _ = sender.send(event);
            })
        });
        Some(Self {
            addr,
            shutdown,
            events,
            join: Some(join),
        })
    }

    /// Requests shutdown, waits for `serve` to return, and returns its totals
    /// together with every event emitted.
    pub fn stop(mut self) -> (ServeSummary, Vec<Event>) {
        self.shutdown.request();
        let summary = self
            .join
            .take()
            .expect("join handle")
            .join()
            .expect("serve did not panic");
        let events: Vec<Event> = self.events.try_iter().collect();
        (summary, events)
    }
}

/// Reply returned by the server to a CONNECT request.
#[derive(Debug, PartialEq, Eq)]
pub struct Reply {
    pub code: u8,
    pub bound: SocketAddr,
}

/// Performs the greeting for the no-authentication method and expects it to
/// be accepted.
pub fn greet(stream: &mut TcpStream) {
    stream.write_all(&[5, 1, 0]).unwrap();
    let mut choice = [0u8; 2];
    stream.read_exact(&mut choice).unwrap();
    assert_eq!(choice, [5, 0], "server must select NO AUTHENTICATION");
}

/// Sends a request with a raw ATYP and address payload, and reads the reply.
pub fn request(stream: &mut TcpStream, command: u8, atyp_and_addr: &[u8], port: u16) -> Reply {
    let mut message = vec![5, command, 0];
    message.extend_from_slice(atyp_and_addr);
    message.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&message).unwrap();
    read_reply(stream)
}

pub fn read_reply(stream: &mut TcpStream) -> Reply {
    let mut header = [0u8; 4];
    stream.read_exact(&mut header).unwrap();
    assert_eq!(header[0], 5, "reply must carry version 5");
    let ip = match header[3] {
        1 => {
            let mut octets = [0u8; 4];
            stream.read_exact(&mut octets).unwrap();
            IpAddr::V4(Ipv4Addr::from(octets))
        }
        4 => {
            let mut octets = [0u8; 16];
            stream.read_exact(&mut octets).unwrap();
            IpAddr::V6(Ipv6Addr::from(octets))
        }
        other => panic!("unexpected reply address type {other}"),
    };
    let mut port = [0u8; 2];
    stream.read_exact(&mut port).unwrap();
    Reply {
        code: header[1],
        bound: SocketAddr::new(ip, u16::from_be_bytes(port)),
    }
}

/// IPv4 address payload for a request.
pub fn ipv4(addr: Ipv4Addr) -> Vec<u8> {
    let mut out = vec![1];
    out.extend_from_slice(&addr.octets());
    out
}

/// Domain-name address payload for a request.
pub fn domain(name: &str) -> Vec<u8> {
    let mut out = vec![3, u8::try_from(name.len()).unwrap()];
    out.extend_from_slice(name.as_bytes());
    out
}

/// Opens a client connection with generous I/O timeouts.
pub fn connect(addr: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect(addr).expect("connect to SOCKS5 server");
    stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
    stream
}

/// Asserts that every opened connection produced exactly one close event.
pub fn assert_all_closed(events: &[Event]) {
    let opened = events
        .iter()
        .filter(|e| matches!(e, Event::ConnectionOpened { .. }))
        .count();
    let closed = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                Event::ConnectionClosed { .. }
                    | Event::HandshakeFailed { .. }
                    | Event::ConnectFailed { .. }
                    | Event::HandlerPanicked { .. }
            )
        })
        .count();
    assert_eq!(
        opened, closed,
        "every accepted connection must finish: {events:?}"
    );
    assert!(
        matches!(events.last(), Some(Event::Stopped { .. })),
        "serve must end with Stopped"
    );
}

/// Asserts the ledger balance that every stop must satisfy: each accepted
/// connection is counted exactly once, as completed or failed.
pub fn assert_ledger_balanced(summary: &ServeSummary) {
    assert_eq!(
        summary.accepted,
        summary.completed + summary.failed,
        "accepted {} must equal completed {} plus failed {}",
        summary.accepted,
        summary.completed,
        summary.failed
    );
}

/// Prints an explicit skip notice, so a skipped check is visible in test output.
pub fn skip_notice(what: &str) {
    eprintln!("SKIPPED: {what} is unavailable on this host");
}
