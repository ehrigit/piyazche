//! Bounded health probes for transport and endpoint dimensions.
//!
//! Probes are real operations with real timeouts: a transport probe
//! exercises the path's mechanism (TCP for direct; TCP, TLS, and the
//! WebSocket upgrade for webtunnel), and an endpoint probe tries to reach a
//! configured destination *through* a path. Each phase failure is
//! classified so a transport failure never lands in endpoint state and an
//! endpoint failure never lands in transport state.
//!
//! Honest limitations, represented as [`ProbeOutcome::NotApplicable`]
//! rather than manufactured success:
//!
//! - direct transport probing needs a configured endpoint to dial; without
//!   one there is no anchor, so no observation is recorded;
//! - a non-TLS endpoint reached through webtunnel would only prove that the
//!   tunnel server accepted the upgrade, not that the destination is
//!   responsive — that combination is not probed;
//! - a non-TLS endpoint on direct TCP is probed at the TCP layer only: the
//!   open port is the available endpoint-specific evidence; no universal
//!   health-check protocol is invented;
//! - the Arti path is never probed, in either dimension. There is no
//!   honest Arti probe: backend "readiness" (a client object exists) says
//!   nothing about Tor reachability and recording its near-zero latency
//!   would poison auto scoring, while a real probe stream would duplicate
//!   a user connection and cold-bootstrap latency is neither transport
//!   nor endpoint evidence. Real Arti connection outcomes record both
//!   dimensions through the engine's observer; until then the path's
//!   health is honestly unknown.
//!
//! Every probe is bounded by the configured connect timeout and the shared
//! concurrency gate. The runner performs no work under any registry or
//! runtime lock.

use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection};

use super::engine::{Dimension, FailureKind, Observation};
use crate::outbound::engine::{resolve, ConnectFailure, ResolverGate};
use crate::outbound::webtunnel::{self, WebTunnelSettings};
use crate::outbound::{Destination, Host};
use crate::paths::PathId;

/// Plaintext buffer limit for probe TLS connections; mirrors the tunnel's
/// bound so a stalled peer cannot grow memory.
const PROBE_TLS_BUFFER_LIMIT: usize = 64 * 1024;

/// A configured destination used as a probe target. Carried for probing
/// only; never included in diagnostic output.
#[derive(Clone, PartialEq, Eq)]
pub struct EndpointTarget {
    /// The endpoint id from configuration.
    pub id: String,
    pub host: String,
    pub port: u16,
    /// Whether the endpoint is expected to speak TLS.
    pub tls: bool,
}

/// The host is a configured destination name: it must never reach logs,
/// diagnostics, or CLI output, so the redacted `Debug` shows only the
/// id and port.
impl std::fmt::Debug for EndpointTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EndpointTarget")
            .field("id", &self.id)
            .field("host", &"<configured>")
            .field("port", &self.port)
            .field("tls", &self.tls)
            .finish()
    }
}

/// What to probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeRequest {
    /// The transport mechanism of a path.
    Transport(PathId),
    /// A configured endpoint reached through a path.
    Endpoint {
        path: PathId,
        endpoint: EndpointTarget,
    },
}

/// Result of one probe. `NotApplicable` means this build has no honest way
/// to probe the target; nothing is recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeOutcome {
    NotApplicable,
    Success(Duration),
    Failure(FailureKind),
}

impl ProbeOutcome {
    /// The observation this outcome contributes, or `None` when the probe
    /// does not apply. The dimension comes from the request, so a transport
    /// probe can only ever write transport state.
    pub fn observation(&self, request: &ProbeRequest) -> Option<Observation> {
        let dimension = match request {
            ProbeRequest::Transport(_) => Dimension::Transport,
            ProbeRequest::Endpoint { .. } => Dimension::Endpoint,
        };
        match self {
            Self::NotApplicable => None,
            Self::Success(latency) => Some(Observation::success(dimension, *latency)),
            Self::Failure(kind) => Some(Observation::failure(dimension, *kind)),
        }
    }
}

/// A probe operation. The production implementation opens real sockets
/// under the configured timeout; tests inject scripted doubles.
pub trait ProbeRunner: Send + Sync {
    fn probe(&self, request: &ProbeRequest) -> ProbeOutcome;
}

/// Classifies an outbound connection failure for health recording.
pub fn kind_of(failure: &ConnectFailure) -> FailureKind {
    match failure {
        ConnectFailure::Timeout => FailureKind::Timeout,
        ConnectFailure::Refused => FailureKind::Refused,
        ConnectFailure::NetworkUnreachable | ConnectFailure::HostUnreachable => {
            FailureKind::Unreachable
        }
        ConnectFailure::ResolutionFailed => FailureKind::Resolution,
        ConnectFailure::Failed | ConnectFailure::ResolverBusy => FailureKind::Connect,
        ConnectFailure::Coordination(_) => FailureKind::Other,
    }
}

/// The production probe runner: real TCP, TLS, and webtunnel handshakes,
/// each bounded by `timeout` and the shared resolver gate.
pub struct SystemProbeRunner {
    webtunnel: Option<WebTunnelSettings>,
    endpoints: Vec<EndpointTarget>,
    /// Extra trust anchors shared with the tunnel configuration, used for
    /// endpoint TLS probes.
    ca_file: Option<String>,
    timeout: Duration,
    resolver: Arc<ResolverGate>,
}

impl SystemProbeRunner {
    /// Creates the runner. `timeout` bounds every probe; `webtunnel`
    /// settings enable webtunnel probes; `ca_file` is appended to the
    /// system roots for endpoint TLS probes.
    pub fn new(
        webtunnel: Option<WebTunnelSettings>,
        endpoints: Vec<EndpointTarget>,
        ca_file: Option<String>,
        timeout: Duration,
    ) -> Self {
        Self {
            webtunnel,
            endpoints,
            ca_file,
            timeout: timeout.max(Duration::from_millis(1)),
            resolver: ResolverGate::shared(crate::outbound::engine::DEFAULT_RESOLVER_LIMIT),
        }
    }

    fn anchor(&self) -> Option<&EndpointTarget> {
        self.endpoints.first()
    }

    fn tcp_connect(&self, host: &str, port: u16) -> Result<TcpStream, FailureKind> {
        let deadline = Instant::now() + self.timeout;
        let addresses: Vec<SocketAddr> = resolve(host, port, self.timeout, &self.resolver)
            .map_err(|failure| kind_of(&failure))?;
        let mut last = FailureKind::Connect;
        for address in addresses {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
                .ok_or(FailureKind::Timeout)?;
            match TcpStream::connect_timeout(&address, remaining) {
                Ok(stream) => return Ok(stream),
                Err(error) => last = kind_of_io(&error),
            }
        }
        Err(last)
    }
}

fn kind_of_io(error: &std::io::Error) -> FailureKind {
    match error.kind() {
        std::io::ErrorKind::TimedOut => FailureKind::Timeout,
        std::io::ErrorKind::ConnectionRefused => FailureKind::Refused,
        std::io::ErrorKind::NetworkUnreachable | std::io::ErrorKind::HostUnreachable => {
            FailureKind::Unreachable
        }
        std::io::ErrorKind::PermissionDenied => FailureKind::Connect,
        _ => FailureKind::Connect,
    }
}

impl ProbeRunner for SystemProbeRunner {
    fn probe(&self, request: &ProbeRequest) -> ProbeOutcome {
        match request {
            ProbeRequest::Transport(PathId::Direct) => {
                // Direct has no fixed anchor: the probe dials the first
                // configured endpoint at the TCP layer.
                let Some(anchor) = self.anchor() else {
                    return ProbeOutcome::NotApplicable;
                };
                let started = Instant::now();
                match self.tcp_connect(&anchor.host, anchor.port) {
                    Ok(_) => ProbeOutcome::Success(started.elapsed()),
                    Err(kind) => ProbeOutcome::Failure(kind),
                }
            }
            ProbeRequest::Transport(PathId::WebTunnel) => {
                let Some(settings) = &self.webtunnel else {
                    return ProbeOutcome::NotApplicable;
                };
                self.probe_tunnel(settings)
            }
            ProbeRequest::Transport(PathId::Arti) => ProbeOutcome::NotApplicable,
            ProbeRequest::Endpoint {
                path: PathId::Direct,
                endpoint,
            } => self.probe_endpoint_direct(endpoint),
            ProbeRequest::Endpoint {
                path: PathId::WebTunnel,
                endpoint,
            } => self.probe_endpoint_webtunnel(endpoint),
            // Endpoint probing through Arti is deliberately not performed
            // (see the module limitations): real connections provide the
            // endpoint evidence through the engine observer.
            ProbeRequest::Endpoint {
                path: PathId::Arti, ..
            } => ProbeOutcome::NotApplicable,
        }
    }
}

impl SystemProbeRunner {
    /// Full webtunnel transport probe: TCP, TLS, and the WebSocket
    /// upgrade. The destination in the Upgrade `Host` header is the first
    /// configured endpoint, or the tunnel's own authority when no endpoint
    /// is configured (the path component, which the server matches on, is
    /// unchanged).
    fn probe_tunnel(&self, settings: &WebTunnelSettings) -> ProbeOutcome {
        let destination: Destination = match self.anchor() {
            Some(endpoint) => Destination {
                host: parse_host(&endpoint.host),
                port: endpoint.port,
            },
            None => settings.endpoint().clone(),
        };
        let started = Instant::now();
        let endpoint = settings.endpoint();
        let host = match &endpoint.host {
            Host::Ip(ip) => ip.to_string(),
            Host::Domain(name) => name.clone(),
        };
        let sock = match self.tcp_connect(&host, endpoint.port) {
            Ok(sock) => sock,
            Err(kind) => return ProbeOutcome::Failure(kind),
        };
        let deadline = started + self.timeout;
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .unwrap_or(Duration::from_millis(1));
        let _ = sock.set_read_timeout(Some(remaining));
        let _ = sock.set_write_timeout(Some(remaining));
        match webtunnel::open(settings, sock, &destination, deadline) {
            Ok(stream) => {
                // The tunneled stream carries bridge threads; closing it
                // ends them exactly as a finished relay would.
                let _ = stream.shutdown(std::net::Shutdown::Both);
                ProbeOutcome::Success(started.elapsed())
            }
            Err(failure) => ProbeOutcome::Failure(kind_of(&failure)),
        }
    }

    /// Direct endpoint probe: TCP, then a TLS handshake when the endpoint
    /// is expected to speak TLS.
    fn probe_endpoint_direct(&self, endpoint: &EndpointTarget) -> ProbeOutcome {
        let started = Instant::now();
        let mut sock = match self.tcp_connect(&endpoint.host, endpoint.port) {
            Ok(sock) => sock,
            Err(kind) => return ProbeOutcome::Failure(kind),
        };
        if !endpoint.tls {
            return ProbeOutcome::Success(started.elapsed());
        }
        match tls_handshake(
            &mut sock,
            &endpoint.host,
            self.timeout,
            self.ca_file.as_deref(),
        ) {
            Ok(()) => ProbeOutcome::Success(started.elapsed()),
            Err(kind) => ProbeOutcome::Failure(kind),
        }
    }

    /// Webtunnel endpoint probe: open the tunnel to the endpoint, then —
    /// only when the endpoint speaks TLS — complete an inner TLS handshake
    /// through the tunnel as endpoint evidence. A non-TLS endpoint is not
    /// probed: tunnel acceptance alone would manufacture success.
    fn probe_endpoint_webtunnel(&self, endpoint: &EndpointTarget) -> ProbeOutcome {
        if !endpoint.tls {
            return ProbeOutcome::NotApplicable;
        }
        let Some(settings) = &self.webtunnel else {
            return ProbeOutcome::NotApplicable;
        };
        let destination = Destination {
            host: parse_host(&endpoint.host),
            port: endpoint.port,
        };
        let started = Instant::now();
        let tunnel = settings.endpoint();
        let tunnel_host = match &tunnel.host {
            Host::Ip(ip) => ip.to_string(),
            Host::Domain(name) => name.clone(),
        };
        let sock = match self.tcp_connect(&tunnel_host, tunnel.port) {
            Ok(sock) => sock,
            Err(kind) => return ProbeOutcome::Failure(kind),
        };
        let deadline = started + self.timeout;
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .unwrap_or(Duration::from_millis(1));
        let _ = sock.set_read_timeout(Some(remaining));
        let _ = sock.set_write_timeout(Some(remaining));
        let tunneled = match webtunnel::open(settings, sock, &destination, deadline) {
            Ok(stream) => stream,
            Err(failure) => return ProbeOutcome::Failure(kind_of(&failure)),
        };
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .unwrap_or(Duration::from_millis(1));
        let _ = tunneled.set_read_timeout(Some(remaining));
        let _ = tunneled.set_write_timeout(Some(remaining));
        let mut inner = tunneled;
        let result = tls_handshake(
            &mut inner,
            &endpoint.host,
            remaining,
            self.ca_file.as_deref(),
        );
        let _ = inner.shutdown(std::net::Shutdown::Both);
        match result {
            Ok(()) => ProbeOutcome::Success(started.elapsed()),
            Err(kind) => ProbeOutcome::Failure(kind),
        }
    }
}

fn parse_host(host: &str) -> Host {
    if let Ok(ip) = host.parse() {
        Host::Ip(ip)
    } else {
        Host::Domain(host.to_string())
    }
}

/// Completes a TLS client handshake on `sock`, bounded by `timeout`.
/// Trust anchors come from the system roots plus the optional `ca_file`.
fn tls_handshake(
    sock: &mut TcpStream,
    host: &str,
    timeout: Duration,
    ca_file: Option<&str>,
) -> Result<(), FailureKind> {
    let roots = webtunnel::trust_store(ca_file).map_err(|_| FailureKind::Handshake)?;
    // The ring provider: same deliberate choice as the webtunnel transport
    // (no cmake toolchain on Termux). See docs/adr/0004.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut client_config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| FailureKind::Handshake)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    client_config.alpn_protocols = Vec::new();
    let server_name = ServerName::try_from(host.to_string()).map_err(|_| FailureKind::Handshake)?;
    let mut connection = ClientConnection::new(Arc::new(client_config), server_name)
        .map_err(|_| FailureKind::Handshake)?;
    connection.set_buffer_limit(Some(PROBE_TLS_BUFFER_LIMIT));
    let _ = sock.set_read_timeout(Some(timeout));
    let _ = sock.set_write_timeout(Some(timeout));
    connection
        .complete_io(sock)
        .map(|_| ())
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::TimedOut => FailureKind::Timeout,
            _ => FailureKind::Handshake,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn runner(endpoints: Vec<EndpointTarget>) -> SystemProbeRunner {
        SystemProbeRunner::new(None, endpoints, None, Duration::from_secs(2))
    }

    fn endpoint(host: &str, port: u16) -> EndpointTarget {
        EndpointTarget {
            id: "test".into(),
            host: host.into(),
            port,
            tls: false,
        }
    }

    #[test]
    fn direct_transport_without_an_anchor_is_not_applicable() {
        let runner = runner(Vec::new());
        let outcome = runner.probe(&ProbeRequest::Transport(PathId::Direct));
        assert_eq!(outcome, ProbeOutcome::NotApplicable);
        assert!(outcome
            .observation(&ProbeRequest::Transport(PathId::Direct))
            .is_none());
    }

    #[test]
    fn direct_transport_probe_succeeds_against_a_local_listener() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let runner = runner(vec![endpoint("127.0.0.1", port)]);
        let request = ProbeRequest::Transport(PathId::Direct);
        match runner.probe(&request) {
            ProbeOutcome::Success(latency) => assert!(latency < Duration::from_secs(2)),
            other => panic!("expected success, got {other:?}"),
        }
    }

    #[test]
    fn direct_transport_probe_classifies_refusal() {
        // Bind and drop a listener to obtain a port that refuses.
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let runner = runner(vec![endpoint("127.0.0.1", port)]);
        let request = ProbeRequest::Transport(PathId::Direct);
        match runner.probe(&request) {
            ProbeOutcome::Failure(kind) => {
                assert_eq!(kind, FailureKind::Refused);
                // The observation keeps the transport dimension.
                let observation = ProbeOutcome::Failure(kind).observation(&request).unwrap();
                assert_eq!(observation.dimension, Dimension::Transport);
            }
            other => panic!("expected failure, got {other:?}"),
        }
    }

    #[test]
    fn observations_carry_the_request_dimension() {
        let transport = ProbeRequest::Transport(PathId::WebTunnel);
        let endpoint_request = ProbeRequest::Endpoint {
            path: PathId::Direct,
            endpoint: endpoint("127.0.0.1", 1),
        };
        let success = ProbeOutcome::Success(Duration::from_millis(5));
        assert_eq!(
            success.observation(&transport).unwrap().dimension,
            Dimension::Transport
        );
        assert_eq!(
            success.observation(&endpoint_request).unwrap().dimension,
            Dimension::Endpoint
        );
        assert!(ProbeOutcome::NotApplicable
            .observation(&transport)
            .is_none());
    }

    #[test]
    fn webtunnel_transport_without_settings_is_not_applicable() {
        let runner = runner(Vec::new());
        let request = ProbeRequest::Transport(PathId::WebTunnel);
        assert_eq!(
            runner.probe(&request),
            ProbeOutcome::NotApplicable,
            "no tunnel settings means no manufactured success"
        );
    }

    #[test]
    fn non_tls_endpoint_through_webtunnel_is_never_probed() {
        let runner = runner(Vec::new());
        let request = ProbeRequest::Endpoint {
            path: PathId::WebTunnel,
            endpoint: endpoint("127.0.0.1", 443),
        };
        assert_eq!(
            runner.probe(&request),
            ProbeOutcome::NotApplicable,
            "tunnel acceptance is not endpoint evidence"
        );
    }
}
