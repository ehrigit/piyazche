//! Connection establishment with explicit timeouts and typed failures.
//!
//! The engine asks the coordinator for a plan, then carries the connection
//! that the plan describes. Direct TCP dials the destination; webtunnel dials
//! the configured `wss://` endpoint and hands the unchanged relay a local
//! stream bridged into the tunnel. The connect deadline bounds both.

use std::io;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(feature = "arti-transport")]
use super::arti;
use super::webtunnel::{self, WebTunnelSettings};
use super::{Destination, Host};
use crate::coordination::{
    ConnectionContext, ConnectionPlan, Coordination, CoordinationError, Transport,
};

/// Most name lookups that may be in flight at once.
///
/// `getaddrinfo` cannot be cancelled. When a lookup times out, its helper
/// thread stays until the system resolver returns. The permit is held by that
/// thread, so this limit also caps those leftover threads.
pub const DEFAULT_RESOLVER_LIMIT: usize = 64;

/// Bounded count of lookups in flight. A permit is released when its helper
/// thread finishes, which can be after the connection that started it has
/// already given up.
#[derive(Debug)]
pub(crate) struct ResolverGate {
    limit: usize,
    in_flight: AtomicUsize,
}

/// One lookup in flight. Dropping it releases its slot.
#[derive(Debug)]
pub(crate) struct Permit(Arc<ResolverGate>);

impl ResolverGate {
    /// Shared gate with `limit` permits, for the engine and probe runner.
    pub(crate) fn shared(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            limit: limit.max(1),
            in_flight: AtomicUsize::new(0),
        })
    }

    pub(crate) fn try_acquire(gate: &Arc<Self>) -> Option<Permit> {
        let mut current = gate.in_flight.load(Ordering::SeqCst);
        loop {
            if current >= gate.limit {
                return None;
            }
            match gate.in_flight.compare_exchange(
                current,
                current + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return Some(Permit(Arc::clone(gate))),
                Err(actual) => current = actual,
            }
        }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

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
    /// Too many name lookups are already in flight. Nothing was opened.
    ResolverBusy,
    /// Coordination refused the connection. Nothing was opened.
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
            Self::ResolverBusy => "resolver_busy",
            Self::Coordination(_) => "not_supported",
        }
    }
}

/// A connected outbound stream and the plan it was opened under.
#[derive(Debug)]
pub struct Connected {
    pub stream: TcpStream,
    pub plan: ConnectionPlan,
}

/// Receives the outcome of every dial attempt. The path runtime uses it to
/// record health observations and commit the selected path; it is called
/// after the attempt, never while a socket operation is in flight.
pub trait ConnectionObserver: Send + Sync {
    /// The connection succeeded on `transport` after `elapsed`.
    fn connected(&self, transport: Transport, elapsed: Duration);
    /// The dial on `transport` failed with `failure` after `elapsed`.
    /// Coordination refusals are not dials and are not reported here.
    fn failed(&self, transport: Transport, failure: &ConnectFailure, elapsed: Duration);
}

/// Bounded fallback between attempts of one connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Most extra connection attempts after the first.
    pub max_attempts: u32,
    /// Delay between attempts.
    pub backoff: Duration,
}

impl RetryPolicy {
    /// Total wall-clock budget for one `connect` call under this policy:
    /// every dial is bounded by the connect timeout, plus the backoffs.
    pub fn budget(&self, connect_timeout: Duration) -> Duration {
        let attempts = u64::from(self.max_attempts) + 1;
        connect_timeout
            .saturating_mul(u32::try_from(attempts).unwrap_or(u32::MAX))
            .saturating_add(self.backoff.saturating_mul(self.max_attempts))
    }
}

/// Opens outbound connections as the coordinator directs.
pub struct OutboundEngine {
    coordination: Arc<dyn Coordination>,
    connect_timeout: Duration,
    resolver: Arc<ResolverGate>,
    /// Present whenever the configuration built it; required only when the
    /// coordinator can select `Transport::WebTunnel`.
    webtunnel: Option<WebTunnelSettings>,
    /// Present whenever the configuration built it (feature builds
    /// only); required only when the coordinator can select
    /// `Transport::Arti`.
    #[cfg(feature = "arti-transport")]
    arti: Option<Arc<arti::ArtiBackend>>,
    /// Outcome sink for health recording; absent in plain tests.
    observer: Option<Arc<dyn ConnectionObserver>>,
    /// Bounded fallback rule; absent means one attempt only.
    retry: Option<RetryPolicy>,
}

impl OutboundEngine {
    /// Creates an engine. `connect_timeout` bounds name resolution and the
    /// connection attempts together for one destination, including the TLS
    /// handshake and WebSocket upgrade of a webtunnel connection.
    pub fn new(coordination: Arc<dyn Coordination>, connect_timeout: Duration) -> Self {
        Self {
            coordination,
            connect_timeout,
            resolver: ResolverGate::shared(DEFAULT_RESOLVER_LIMIT),
            webtunnel: None,
            #[cfg(feature = "arti-transport")]
            arti: None,
            observer: None,
            retry: None,
        }
    }

    /// Sets the most name lookups that may be in flight. At least 1.
    pub fn with_resolver_limit(mut self, limit: usize) -> Self {
        self.resolver = ResolverGate::shared(limit);
        self
    }

    /// Supplies the webtunnel endpoint and trust material. Without it a plan
    /// that selects webtunnel fails explicitly instead of falling back.
    pub fn with_webtunnel(mut self, settings: WebTunnelSettings) -> Self {
        self.webtunnel = Some(settings);
        self
    }

    /// Supplies the Arti backend. Without it a plan that selects Arti
    /// fails explicitly instead of falling back — the same rule as
    /// webtunnel. Only exists in `arti-transport` builds.
    #[cfg(feature = "arti-transport")]
    pub fn with_arti(mut self, backend: Arc<arti::ArtiBackend>) -> Self {
        self.arti = Some(backend);
        self
    }

    /// Reports every dial outcome to `observer`.
    pub fn with_observer(mut self, observer: Arc<dyn ConnectionObserver>) -> Self {
        self.observer = Some(observer);
        self
    }

    /// Enables bounded fallback between paths. Without it a connection
    /// makes exactly one attempt, as before.
    pub fn with_retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = Some(retry);
        self
    }

    /// Lookups currently in flight, for tests and diagnostics.
    pub fn resolver_in_flight(&self) -> usize {
        self.resolver.in_flight.load(Ordering::SeqCst)
    }

    /// Plans and opens the connection for `context`. Coordination is
    /// consulted first, so a refused plan opens no socket.
    ///
    /// With a retry policy, a failed dial is recorded, the plan is asked
    /// again (the selector may now offer an eligible alternative), and the
    /// dial repeats within the attempt and time budgets. Coordination
    /// refusals are never retried: they are configuration or eligibility
    /// problems, not transient transport failures. Fallback happens only
    /// here, before any application byte exists — the SOCKS5 reply is
    /// written after this returns — so no payload can be duplicated, and
    /// there is no mid-stream migration once the relay starts.
    pub fn connect(&self, context: &ConnectionContext) -> Result<Connected, ConnectFailure> {
        let started = Instant::now();
        let retry = self.retry;
        let budget = retry.map(|policy| policy.budget(self.connect_timeout));
        let mut attempts: u32 = 0;
        loop {
            let plan = self
                .coordination
                .plan(context)
                .map_err(ConnectFailure::Coordination)?;
            let attempt_started = Instant::now();
            match self.dial(&plan, context) {
                Ok(stream) => {
                    if let Some(observer) = &self.observer {
                        observer.connected(plan.transport, attempt_started.elapsed());
                    }
                    return Ok(Connected { stream, plan });
                }
                Err(failure) => {
                    let elapsed = attempt_started.elapsed();
                    if let Some(observer) = &self.observer {
                        observer.failed(plan.transport, &failure, elapsed);
                    }
                    let Some(policy) = retry else {
                        return Err(failure);
                    };
                    if matches!(failure, ConnectFailure::Coordination(_))
                        || attempts >= policy.max_attempts
                    {
                        return Err(failure);
                    }
                    if let Some(budget) = budget {
                        if started
                            .elapsed()
                            .saturating_add(policy.backoff)
                            .saturating_add(self.connect_timeout)
                            > budget
                        {
                            return Err(failure);
                        }
                    }
                    attempts = attempts.saturating_add(1);
                    if !policy.backoff.is_zero() {
                        thread::sleep(policy.backoff);
                    }
                }
            }
        }
    }

    /// One attempt: the plan's transport, exactly as before Phase 9.
    fn dial(
        &self,
        plan: &ConnectionPlan,
        context: &ConnectionContext,
    ) -> Result<TcpStream, ConnectFailure> {
        match plan.transport {
            Transport::Direct => {
                connect_direct(&context.destination, self.connect_timeout, &self.resolver)
            }
            Transport::WebTunnel => {
                // The whole sequence shares one deadline: resolution, TCP,
                // TLS, and the WebSocket upgrade.
                let settings = self.webtunnel.as_ref().ok_or(ConnectFailure::Failed)?;
                let deadline = Instant::now() + self.connect_timeout;
                let sock =
                    connect_direct(settings.endpoint(), self.connect_timeout, &self.resolver)?;
                webtunnel::open(settings, sock, &context.destination, deadline)
            }
            Transport::Arti => self.dial_arti(context),
        }
    }

    /// Arti dial: one Tor stream to the destination, bounded by the same
    /// connect deadline as every other transport (client creation,
    /// on-demand bootstrap, circuit, and stream share it). In builds
    /// without the feature the Arti path is never registered and the
    /// coordinator refuses an enabled Arti transport, so this arm is
    /// unreachable defence in depth: it fails explicitly, never direct.
    fn dial_arti(&self, context: &ConnectionContext) -> Result<TcpStream, ConnectFailure> {
        #[cfg(feature = "arti-transport")]
        {
            let backend = self.arti.as_ref().ok_or(ConnectFailure::Failed)?;
            let deadline = Instant::now() + self.connect_timeout;
            arti::open(backend, &context.destination, deadline)
        }
        #[cfg(not(feature = "arti-transport"))]
        {
            let _ = context;
            Err(ConnectFailure::Failed)
        }
    }
}

fn connect_direct(
    destination: &Destination,
    timeout: Duration,
    resolver: &Arc<ResolverGate>,
) -> Result<TcpStream, ConnectFailure> {
    let deadline = Instant::now() + timeout;
    let addresses = match &destination.host {
        Host::Ip(ip) => vec![SocketAddr::new(*ip, destination.port)],
        Host::Domain(name) => resolve(name, destination.port, timeout, resolver)?,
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
pub(crate) fn resolve(
    name: &str,
    port: u16,
    timeout: Duration,
    resolver: &Arc<ResolverGate>,
) -> Result<Vec<SocketAddr>, ConnectFailure> {
    let permit = ResolverGate::try_acquire(resolver).ok_or(ConnectFailure::ResolverBusy)?;
    let (sender, receiver) = mpsc::channel();
    let owned = name.to_string();
    thread::Builder::new()
        .name("piyazche-resolve".into())
        .spawn(move || {
            // The permit is released before the result is sent, so a caller
            // that has received the result also sees the permit as free. If
            // the caller timed out, the permit stays until this thread ends,
            // which is what bounds the leftover threads.
            let permit = permit;
            let result: Result<Vec<SocketAddr>, io::Error> = (owned.as_str(), port)
                .to_socket_addrs()
                .map(Iterator::collect);
            drop(permit);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordination::{ConnectionContext, ConnectionPlan, Coordination, CoordinationError};
    use crate::coordination::{Coordinator, ExecutionPlan};

    fn engine(limit: usize) -> OutboundEngine {
        OutboundEngine::new(
            Arc::new(Coordinator::new(ExecutionPlan::direct_only())),
            Duration::from_secs(5),
        )
        .with_resolver_limit(limit)
    }

    #[test]
    fn the_gate_refuses_past_its_limit_and_a_drop_releases_the_slot() {
        let engine = engine(2);
        let first = ResolverGate::try_acquire(&engine.resolver).expect("first");
        let second = ResolverGate::try_acquire(&engine.resolver).expect("second");
        assert!(ResolverGate::try_acquire(&engine.resolver).is_none());
        assert_eq!(engine.resolver_in_flight(), 2);
        drop(first);
        assert_eq!(engine.resolver_in_flight(), 1);
        let third = ResolverGate::try_acquire(&engine.resolver);
        assert!(third.is_some(), "a released slot must be reusable");
        drop(second);
        drop(third);
        assert_eq!(engine.resolver_in_flight(), 0, "no permit may leak");
    }

    #[test]
    fn a_name_lookup_is_refused_explicitly_when_the_gate_is_full() {
        let engine = engine(1);
        let _held = ResolverGate::try_acquire(&engine.resolver).unwrap();
        let destination = Destination {
            host: Host::Domain("localhost".into()),
            port: 9,
        };
        let context = ConnectionContext { id: 1, destination };
        assert_eq!(
            engine.connect(&context).err(),
            Some(ConnectFailure::ResolverBusy)
        );
        assert_eq!(ConnectFailure::ResolverBusy.as_str(), "resolver_busy");
    }

    #[test]
    fn repeated_lookups_return_every_permit() {
        // A limit of one only works if every lookup releases its permit.
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let engine = engine(1);
        for _ in 0..100 {
            let context = ConnectionContext {
                id: 1,
                destination: Destination {
                    host: Host::Domain("localhost".into()),
                    port,
                },
            };
            match engine.connect(&context) {
                Ok(_) => {}
                // Name resolution may be unavailable in some sandboxes. The
                // permit must still be returned in that case.
                Err(ConnectFailure::ResolutionFailed) => {}
                Err(other) => panic!("unexpected failure {other:?}"),
            }
            assert_eq!(engine.resolver_in_flight(), 0, "permit leaked");
        }
    }

    struct Refuse;

    impl Coordination for Refuse {
        fn plan(&self, _: &ConnectionContext) -> Result<ConnectionPlan, CoordinationError> {
            Err(CoordinationError::Rejected(Vec::new()))
        }
    }

    #[test]
    fn a_refused_plan_takes_no_resolver_permit() {
        let engine = OutboundEngine::new(Arc::new(Refuse), Duration::from_secs(5));
        let context = ConnectionContext {
            id: 1,
            destination: Destination {
                host: Host::Domain("localhost".into()),
                port: 9,
            },
        };
        assert!(engine.connect(&context).is_err());
        assert_eq!(engine.resolver_in_flight(), 0);
    }
}
