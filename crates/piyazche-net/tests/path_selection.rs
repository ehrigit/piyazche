//! Phase 9 integration: path registry, health engine, selection policy,
//! and bounded fallback wired together through the real engine and the
//! real SOCKS5 pipeline, all on loopback with an injectable clock.

mod common;

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use piyazche_net::coordination::{Coordination, FallbackRule, SelectionMode, Transport};
use piyazche_net::event::Event;
use piyazche_net::health::{EndpointTarget, HealthSettings, HealthState};
use piyazche_net::inbound::{ServerConfig, Socks5Server};
use piyazche_net::outbound::{ConnectFailure, ConnectionObserver, OutboundEngine, RetryPolicy};
use piyazche_net::paths::PathId;
use piyazche_net::selection::{
    Clock, ManualClock, PathRuntime, PathRuntimeConfig, SelectionPolicy,
};
use piyazche_net::{ServeSummary, Shutdown};

const CONNECT: u8 = 1;

fn health() -> HealthSettings {
    HealthSettings {
        connect_timeout_ms: 2_000,
        // A long interval keeps probes out of these tests' way: they
        // drive health through real dials instead.
        probe_interval_secs: 3_600,
        max_concurrent_probes: 2,
        failure_threshold: 3,
        cooldown_secs: 30,
    }
}

fn policy(mode: SelectionMode, preferred: Option<PathId>, fallback: bool) -> SelectionPolicy {
    SelectionPolicy {
        mode,
        preferred,
        min_dwell: Duration::ZERO,
        hysteresis_points: 10,
        fallback: FallbackRule {
            enabled: fallback,
            max_attempts: 1,
            backoff: Duration::ZERO,
        },
    }
}

fn clock() -> (Arc<Mutex<ManualClock>>, Arc<dyn Clock>) {
    let manual = Arc::new(Mutex::new(ManualClock::at(Instant::now())));
    let handle: Arc<dyn Clock> = Arc::new(ClockHandle(Arc::clone(&manual)));
    (manual, handle)
}

/// Mutex wrapper so the shared handle is `Arc<dyn Clock>`.
struct ClockHandle(Arc<Mutex<ManualClock>>);

impl Clock for ClockHandle {
    fn now(&self) -> Instant {
        self.0.lock().expect("clock").now()
    }
}

fn runtime_with(
    mode: SelectionMode,
    preferred: Option<PathId>,
    fallback: bool,
    webtunnel: bool,
    clock: Arc<dyn Clock>,
) -> Arc<PathRuntime> {
    Arc::new(
        PathRuntime::new(PathRuntimeConfig {
            webtunnel_enabled: webtunnel,
            arti_enabled: false,
            endpoints: Vec::<EndpointTarget>::new(),
            policy: policy(mode, preferred, fallback),
            health: health(),
            segmentation: None,
            runner: None,
            clock,
        })
        .expect("path runtime"),
    )
}

/// A SOCKS5 server whose engine consults `runtime` for every dial and
/// reports every outcome back to it.
struct RuntimeHarness {
    addr: SocketAddr,
    shutdown: Shutdown,
    events: std::sync::mpsc::Receiver<Event>,
    join: Option<std::thread::JoinHandle<ServeSummary>>,
}

impl RuntimeHarness {
    fn start(runtime: Arc<PathRuntime>, retry: Option<RetryPolicy>) -> Self {
        let observer = Arc::clone(&runtime) as Arc<dyn ConnectionObserver>;
        Self::start_with_observer(runtime, retry, observer)
    }

    fn start_with_observer(
        runtime: Arc<PathRuntime>,
        retry: Option<RetryPolicy>,
        observer: Arc<dyn ConnectionObserver>,
    ) -> Self {
        let config = ServerConfig {
            listen: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            max_connections: 64,
            handshake_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_secs(30),
        };
        let mut engine = OutboundEngine::new(
            Arc::clone(&runtime) as Arc<dyn Coordination>,
            Duration::from_millis(2_000),
        )
        .with_observer(observer);
        if let Some(policy) = retry {
            engine = engine.with_retry(policy);
        }
        let server = Socks5Server::bind(config, engine).expect("start SOCKS5 server");
        let addr = server.local_addr().expect("listener address");
        let shutdown = Shutdown::new();
        let (sender, events) = std::sync::mpsc::channel();
        let flag = shutdown.clone();
        let join = std::thread::spawn(move || {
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

    fn stop(mut self) -> (ServeSummary, Vec<Event>) {
        self.shutdown.request();
        let summary = self
            .join
            .take()
            .expect("join handle")
            .join()
            .expect("serve did not panic");
        (summary, self.events.try_iter().collect())
    }
}

// -----------------------------------------------------------------------
// Selection policy through the runtime
// -----------------------------------------------------------------------

#[test]
fn manual_mode_picks_the_pinned_path_and_never_substitutes() {
    let (manual, clock) = clock();
    let runtime = runtime_with(
        SelectionMode::Manual,
        Some(PathId::Direct),
        false,
        true,
        clock,
    );
    // Make the alternative look perfect first; manual must still pin.
    runtime.connected(Transport::WebTunnel, Duration::from_millis(5));
    let decision = runtime.decide(1).expect("manual decision");
    assert_eq!(decision.path, PathId::Direct);
    assert!(decision.reason.contains("manual"), "{}", decision.reason);

    // Now the pinned path fails repeatedly and cools down: manual still
    // refuses to substitute — it fails the connection instead.
    for _ in 0..3 {
        runtime.failed(
            Transport::Direct,
            &ConnectFailure::Timeout,
            Duration::from_secs(5),
        );
    }
    let issues = runtime.decide(2).expect_err("manual must not substitute");
    assert!(!issues.is_empty());
    assert!(issues[0].reason.contains("manual"), "{}", issues[0].reason);

    // After the cooldown expires the pin works again, and a disabled pin
    // is refused the same way — never silently swapped.
    manual
        .lock()
        .expect("clock")
        .advance(Duration::from_secs(31));
    let decision = runtime.decide(3).expect("manual after cooldown");
    assert_eq!(decision.path, PathId::Direct);
    assert!(runtime.set_enabled(PathId::Direct, false));
    let issues = runtime
        .decide(4)
        .expect_err("disabled pin never substitutes");
    assert!(issues[0].reason.contains("manual"), "{}", issues[0].reason);
}

#[test]
fn prefer_mode_falls_back_with_a_stated_reason_and_returns() {
    let (_m, clock) = clock();
    let runtime = runtime_with(
        SelectionMode::Prefer,
        Some(PathId::Direct),
        true,
        true,
        clock,
    );
    runtime.connected(Transport::Direct, Duration::from_millis(5));
    let decision = runtime.decide(1).expect("prefer decision");
    assert_eq!(decision.path, PathId::Direct);
    assert!(decision.reason.contains("preferred"), "{}", decision.reason);

    assert!(runtime.set_enabled(PathId::Direct, false));
    let decision = runtime.decide(2).expect("fallback decision");
    assert_eq!(decision.path, PathId::WebTunnel);
    assert!(!decision.reason.is_empty());

    assert!(runtime.set_enabled(PathId::Direct, true));
    let decision = runtime.decide(3).expect("return decision");
    assert_eq!(decision.path, PathId::Direct);
    assert!(decision.reason.contains("preferred"), "{}", decision.reason);
}

#[test]
fn auto_mode_selects_by_health_and_states_the_reason() {
    let (_m, clock) = clock();
    let runtime = runtime_with(SelectionMode::Auto, None, true, true, clock);
    // Direct: three timeouts — unhealthy and cooling down. Webtunnel: a
    // clean connection.
    for _ in 0..3 {
        runtime.failed(
            Transport::Direct,
            &ConnectFailure::Timeout,
            Duration::from_secs(5),
        );
    }
    runtime.connected(Transport::WebTunnel, Duration::from_millis(8));
    let decision = runtime.decide(1).expect("auto decision");
    assert_eq!(decision.path, PathId::WebTunnel);
    assert!(!decision.reason.is_empty(), "reasons must be stated");
}

#[test]
fn auto_excludes_disabled_and_cooling_paths() {
    let (_m, clock) = clock();
    let runtime = runtime_with(SelectionMode::Auto, None, true, true, clock);
    runtime.connected(Transport::Direct, Duration::from_millis(5));
    runtime.connected(Transport::WebTunnel, Duration::from_millis(5));

    assert!(runtime.set_enabled(PathId::Direct, false));
    let decision = runtime.decide(1).expect("webtunnel remains");
    assert_eq!(decision.path, PathId::WebTunnel);

    // Disable the alternative too: nothing is eligible and auto says so.
    assert!(runtime.set_enabled(PathId::WebTunnel, false));
    let issues = runtime.decide(2).expect_err("no eligible paths");
    assert!(
        issues[0].reason.contains("eligible"),
        "{}",
        issues[0].reason
    );
}

#[test]
fn endpoint_refusal_never_degrades_transport_health() {
    let (_m, clock) = clock();
    let runtime = runtime_with(SelectionMode::Auto, None, false, false, clock);
    runtime.connected(Transport::Direct, Duration::from_millis(5));
    // Three refused destinations in a row: the destinations failed, the
    // path carried every packet.
    for _ in 0..3 {
        runtime.failed(
            Transport::Direct,
            &ConnectFailure::Refused,
            Duration::from_millis(1),
        );
    }
    let paths = runtime.paths();
    let (_, _, transport) = paths
        .iter()
        .find(|(id, _, _)| *id == PathId::Direct)
        .expect("direct registered");
    assert_ne!(
        transport.state,
        HealthState::Unhealthy,
        "a refused destination must not mark the transport unhealthy"
    );
    // And the endpoint dimension did take the evidence.
    let endpoint = runtime.endpoint_state(PathId::Direct);
    assert!(endpoint.has_evidence());
    assert_eq!(endpoint.state, HealthState::Unhealthy);
}

#[test]
fn every_decision_reason_is_human_readable_text() {
    let (_m, clock) = clock();
    let runtime = runtime_with(SelectionMode::Auto, None, true, true, clock);
    runtime.connected(Transport::Direct, Duration::from_millis(5));
    let decision = runtime.decide(7).expect("decision");
    assert!(!decision.reason.is_empty());
    let explanation = runtime.explain();
    assert!(explanation.contains("direct"), "{explanation}");
    assert!(explanation.contains("score"), "{explanation}");
    let records = runtime.take_decisions();
    let record = records
        .iter()
        .find(|record| record.connection == 7)
        .expect("decision 7 was recorded");
    assert_eq!(record.path, PathId::Direct);
    assert!(!record.reason.is_empty());
}

// -----------------------------------------------------------------------
// End to end through the engine and the SOCKS5 pipeline
// -----------------------------------------------------------------------

#[test]
fn direct_end_to_end_through_the_selected_path() {
    let echo = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)).expect("echo server");
    let (_m, clock) = clock();
    let runtime = runtime_with(SelectionMode::Auto, None, true, false, clock);
    let harness = RuntimeHarness::start(Arc::clone(&runtime), None);

    let mut client = common::connect(harness.addr);
    common::greet(&mut client);
    let request = common::request(
        &mut client,
        CONNECT,
        &ipv4(Ipv4Addr::LOCALHOST),
        echo.port(),
    );
    assert_eq!(request.code, 0x00, "direct connect through the registry");
    let payload = b"path-selection-e2e";
    client.write_all(payload).unwrap();
    let mut back = vec![0u8; payload.len()];
    client.read_exact(&mut back).unwrap();
    assert_eq!(&back, payload);

    // The registry observed the success on both dimensions.
    let paths = runtime.paths();
    let (_, enabled, transport) = paths
        .iter()
        .find(|(id, _, _)| *id == PathId::Direct)
        .expect("direct registered");
    assert!(*enabled);
    assert_eq!(transport.state, HealthState::Healthy);
    let endpoint = runtime.endpoint_state(PathId::Direct);
    assert_eq!(endpoint.state, HealthState::Healthy);

    harness.shutdown.request();
    let (summary, events) = harness.stop();
    assert_ledger_balanced(&summary);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::ConnectionStarted { .. })),
        "the relay started for the selected path"
    );
}

#[test]
fn fallback_attempts_are_bounded_and_coordination_refusals_never_retry() {
    let echo = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)).expect("echo server");
    let (_m, clock) = clock();
    let runtime = runtime_with(SelectionMode::Auto, None, true, false, clock);
    let attempts = Arc::new(AtomicU32::new(0));
    let counting = Arc::new(CountingObserver {
        inner: Arc::clone(&runtime),
        attempts: Arc::clone(&attempts),
    });
    let harness = RuntimeHarness::start_with_observer(
        Arc::clone(&runtime),
        Some(RetryPolicy {
            max_attempts: 1,
            backoff: Duration::ZERO,
        }),
        counting,
    );

    // A refused destination: two bounded dials (initial + one retry).
    let dead = dead_addr();
    let mut client = common::connect(harness.addr);
    common::greet(&mut client);
    let request = common::request(
        &mut client,
        CONNECT,
        &ipv4(Ipv4Addr::LOCALHOST),
        dead.port(),
    );
    assert_ne!(request.code, 0x00, "the dead destination must refuse");
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        2,
        "one retry, no retry storm"
    );

    // A plan refusal (pinned path disabled) is permanent: zero dials.
    attempts.store(0, Ordering::SeqCst);
    assert!(runtime.set_enabled(PathId::Direct, false));
    let mut client = common::connect(harness.addr);
    common::greet(&mut client);
    let request = common::request(
        &mut client,
        CONNECT,
        &ipv4(Ipv4Addr::LOCALHOST),
        echo.port(),
    );
    assert_ne!(
        request.code, 0x00,
        "no eligible path refuses the connection"
    );
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        0,
        "coordination refusals are never retried"
    );

    harness.shutdown.request();
    let (summary, _) = harness.stop();
    assert_ledger_balanced(&summary);
}

/// Delegates to the runtime's observer while counting dials.
struct CountingObserver {
    inner: Arc<PathRuntime>,
    attempts: Arc<AtomicU32>,
}

impl ConnectionObserver for CountingObserver {
    fn connected(&self, transport: Transport, elapsed: Duration) {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        self.inner.connected(transport, elapsed);
    }

    fn failed(&self, transport: Transport, failure: &ConnectFailure, elapsed: Duration) {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        self.inner.failed(transport, failure, elapsed);
    }
}

fn dead_addr() -> SocketAddr {
    // A port with no listener: the connect is refused immediately.
    let probe = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("probe bind");
    let addr = probe.local_addr().expect("probe addr");
    drop(probe);
    addr
}
