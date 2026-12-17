//! Connection establishment with explicit timeouts and typed failures.

use std::io;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use super::{Destination, Host};
use crate::coordination::{Coordination, CoordinationError, Plan};

/// Why an outbound connection failed. Carries no addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectFailure {
    /// The connect or name lookup did not finish within the timeout.
    Timeout,
    /// The destination refused the connection.
    Refused,
    /// The network is unreachable from this host.
    NetworkUnreachable,
    /// The destination host is unreachable.
    HostUnreachable,
    /// The name did not resolve to any address.
    ResolutionFailed,
    /// Any other socket error.
    Failed,
    /// Coordination declined to plan this connection.
    Coordination(CoordinationError),
}

impl ConnectFailure {
    /// Stable identifier for logs.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Refused => "refused",
            Self::NetworkUnreachable => "network_unreachable",
            Self::HostUnreachable => "host_unreachable",
            Self::ResolutionFailed => "resolution_failed",
            Self::Failed => "failed",
            Self::Coordination(_) => "not_supported",
        }
    }
}

/// Opens outbound connections as directed by a [`Coordination`] implementation.
pub struct OutboundEngine {
    coordination: Arc<dyn Coordination>,
    connect_timeout: Duration,
}

impl OutboundEngine {
    /// Creates an engine. `connect_timeout` bounds name resolution and the
    /// connection attempts together for one destination.
    pub fn new(coordination: Arc<dyn Coordination>, connect_timeout: Duration) -> Self {
        Self {
            coordination,
            connect_timeout,
        }
    }

    /// Connects to `destination` as the coordination plan directs.
    pub fn connect(&self, destination: &Destination) -> Result<TcpStream, ConnectFailure> {
        match self.coordination.plan(destination) {
            Ok(Plan::Direct) => connect_direct(destination, self.connect_timeout),
            Err(error) => Err(ConnectFailure::Coordination(error)),
        }
    }
}

fn connect_direct(
    destination: &Destination,
    timeout: Duration,
) -> Result<TcpStream, ConnectFailure> {
    let deadline = Instant::now() + timeout;
    let addresses = match &destination.host {
        Host::Ip(ip) => vec![SocketAddr::new(*ip, destination.port)],
        Host::Domain(name) => resolve(name, destination.port, timeout)?,
    };

    let mut last = ConnectFailure::Failed;
    for address in addresses {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(ConnectFailure::Timeout)?;
        match TcpStream::connect_timeout(&address, remaining) {
            Ok(stream) => return Ok(stream),
            Err(error) => last = classify(&error),
        }
    }
    Err(last)
}

/// Resolves a name on a helper thread so the wait can be bounded.
///
/// `getaddrinfo` cannot be cancelled. If the timeout fires, the helper thread
/// finishes on its own later and its result is discarded. This is the one
/// place where a thread may outlive the request, and it is documented.
fn resolve(name: &str, port: u16, timeout: Duration) -> Result<Vec<SocketAddr>, ConnectFailure> {
    let (sender, receiver) = mpsc::channel();
    let owned = name.to_string();
    thread::Builder::new()
        .name("piyazche-resolve".into())
        .spawn(move || {
            let result: Result<Vec<SocketAddr>, io::Error> = (owned.as_str(), port)
                .to_socket_addrs()
                .map(Iterator::collect);
            let _ = sender.send(result);
        })
        .map_err(|_| ConnectFailure::Failed)?;

    match receiver.recv_timeout(timeout) {
        Ok(Ok(addresses)) if !addresses.is_empty() => Ok(addresses),
        Ok(_) | Err(mpsc::RecvTimeoutError::Disconnected) => Err(ConnectFailure::ResolutionFailed),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(ConnectFailure::Timeout),
    }
}

fn classify(error: &io::Error) -> ConnectFailure {
    match error.kind() {
        io::ErrorKind::TimedOut => ConnectFailure::Timeout,
        io::ErrorKind::ConnectionRefused => ConnectFailure::Refused,
        io::ErrorKind::NetworkUnreachable => ConnectFailure::NetworkUnreachable,
        io::ErrorKind::HostUnreachable => ConnectFailure::HostUnreachable,
        _ => ConnectFailure::Failed,
    }
}
