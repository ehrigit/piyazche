//! Deterministic path selection: manual, prefer, and auto, with cooldown,
//! minimum dwell time, hysteresis, and bounded fallback.
//!
//! [`PathRuntime`] owns the registry, the health engine, and the selector
//! state behind one lock. Every decision carries a fixed, human-readable
//! reason (a `&'static str` from the tables below), so status and
//! diagnostics can explain themselves without ever exposing hosts, URLs,
//! destinations, or bridge strings.
//!
//! Time comes from an injectable [`Clock`]: production uses [`SystemClock`],
//! tests advance a [`ManualClock`] instead of sleeping.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::coordination::{
    ConnectionContext, ConnectionPlan, Coordination, CoordinationError, FallbackRule, Issue,
    IssueKind, SelectionMode, Subject, Transport,
};
use super::health::engine::{HealthSettings, HealthSnapshot, HealthState, Observation};
use super::health::probe::{kind_of, EndpointTarget, ProbeRequest, ProbeRunner};
use super::outbound::{ConnectFailure, ConnectionObserver};
use super::paths::{PathId, PathRecord, PathRegistry, RegistryError};
use super::strategy::segmentation::SegmentationSettings;

/// Capacity of the bounded decision log kept for diagnostics.
pub const DECISION_LOG: usize = 32;

/// Reasons for choosing or keeping a path. Fixed text: sanitized by
/// construction, suitable for CLI status and diagnostic events.
pub const REASON_MANUAL: &str = "the configured manual path";
pub const REASON_PREFERRED: &str = "the preferred path is eligible";
pub const REASON_PREFERRED_ALT_COOLDOWN: &str =
    "the preferred path is cooling down; using an eligible alternative";
pub const REASON_PREFERRED_ALT_DISABLED: &str =
    "the preferred path is disabled; using an eligible alternative";
pub const REASON_PREFERRED_ALT_FAILING: &str =
    "the preferred path is failing; using an eligible alternative";
pub const REASON_PREFERRED_ALT: &str =
    "the preferred path is ineligible; using an eligible alternative";
pub const REASON_PREFERRED_UNAVAILABLE: &str =
    "the preferred path is ineligible and fallback is disabled";
pub const REASON_BEST: &str = "the best eligible health score";
pub const REASON_NO_EVIDENCE: &str = "no health evidence yet; deterministic path order";
pub const REASON_INCUMBENT_INELIGIBLE: &str =
    "the incumbent path is ineligible; using the best eligible alternative";
pub const REASON_DWELL: &str = "minimum dwell time has not elapsed; keeping the incumbent path";
pub const REASON_HYSTERESIS: &str =
    "no path beats the incumbent by the hysteresis margin; keeping the incumbent path";
pub const REASON_MANUAL_INELIGIBLE: &str =
    "the manual path is ineligible; automatic substitution is not permitted";
pub const REASON_NO_ELIGIBLE: &str = "no eligible paths are currently available";

/// Time source for selection and health bookkeeping.
pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
}

/// The production clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// A clock tests advance explicitly. No test sleeps waiting for time.
#[derive(Debug, Clone)]
pub struct ManualClock {
    base: Instant,
    offset: Duration,
}

impl ManualClock {
    /// A clock starting at the given instant.
    pub fn at(base: Instant) -> Self {
        Self {
            base,
            offset: Duration::ZERO,
        }
    }

    /// Moves time forward.
    pub fn advance(&mut self, by: Duration) {
        self.offset = self.offset.saturating_add(by);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        self.base + self.offset
    }
}

/// The selection policy: mode, preferred path, anti-flapping bounds, and
/// the fallback rule. Built from validated configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionPolicy {
    pub mode: SelectionMode,
    /// The pinned/preferred path (`manual` and `prefer` only).
    pub preferred: Option<PathId>,
    /// Minimum time a healthy incumbent is kept before a voluntary switch.
    pub min_dwell: Duration,
    /// Points by which a challenger must beat the incumbent's score to
    /// switch (state scores differ by 25+; equal states never switch).
    pub hysteresis_points: i32,
    pub fallback: FallbackRule,
}

impl Default for SelectionPolicy {
    fn default() -> Self {
        // Mirrors the configuration defaults in piyazche-config.
        Self {
            mode: SelectionMode::Auto,
            preferred: None,
            min_dwell: Duration::from_secs(30),
            hysteresis_points: 10,
            fallback: FallbackRule::default(),
        }
    }
}

/// One selection decision, with the reason that explains it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionDecision {
    pub path: PathId,
    pub transport: Transport,
    pub reason: &'static str,
    /// Whether this decision differs from the incumbent path.
    pub switched: bool,
}

/// A bounded, sanitized record of one decision, kept for diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionRecord {
    pub connection: u64,
    pub path: PathId,
    pub reason: &'static str,
    pub switched: bool,
}

/// Inputs for constructing a [`PathRuntime`].
pub struct PathRuntimeConfig {
    /// Register the webtunnel path (enabled in configuration).
    pub webtunnel_enabled: bool,
    /// Register the Arti path. Honoured only in `arti-transport` builds:
    /// without the feature the path is never registered, so it can never
    /// be selected — configuration that enables Arti is refused earlier,
    /// during coordination planning.
    pub arti_enabled: bool,
    /// Configured endpoints: probe targets and health inputs.
    pub endpoints: Vec<EndpointTarget>,
    pub policy: SelectionPolicy,
    pub health: HealthSettings,
    /// Segmentation settings carried by every connection plan.
    pub segmentation: Option<SegmentationSettings>,
    /// Probe implementation; `None` disables probing (status, tests).
    pub runner: Option<Arc<dyn ProbeRunner>>,
    pub clock: Arc<dyn Clock>,
}

/// A path's score: the transport score averaged with the path's own
/// endpoint score when that dimension has evidence. An endpoint dimension
/// without evidence is excluded — missing measurements neither inflate
/// nor veto a path, and a transport with no evidence still scores its
/// low `Unknown` value, never the top.
fn path_score(transport: &HealthSnapshot, endpoint: &HealthSnapshot) -> i32 {
    let mut sum = transport.score();
    let mut count = 1;
    if endpoint.has_evidence() {
        sum += endpoint.score();
        count += 1;
    }
    sum / count
}

/// Whether the most recent observation is a failure younger than `grace`.
fn is_recent_failure(snapshot: &HealthSnapshot, grace: Duration, now: Instant) -> bool {
    let Some(last_failure) = snapshot.last_failure else {
        return false;
    };
    if now >= last_failure + grace {
        return false;
    }
    match snapshot.last_success {
        Some(last_success) => last_failure >= last_success,
        None => true,
    }
}

/// A candidate with its score, for deterministic ranking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Scored {
    id: PathId,
    score: i32,
    median: Option<Duration>,
}

/// Selector and health bookkeeping held behind the runtime lock.
struct RuntimeInner {
    registry: PathRegistry,
    endpoints: Vec<EndpointTarget>,
    incumbent: Option<PathId>,
    last_switch: Option<Instant>,
    last_probe: HashMap<PathId, Instant>,
    decisions: VecDeque<DecisionRecord>,
}

impl RuntimeInner {
    /// Registered, enabled, and not cooling down — before anti-failure
    /// demotion.
    fn eligible(&self, now: Instant) -> Vec<PathId> {
        self.registry
            .list()
            .into_iter()
            .filter(|record| record.enabled() && !record.health().cooling_down(now))
            .map(|record| record.id())
            .collect()
    }

    /// The paths a decision may pick: eligible, with paths that just
    /// failed demoted out while fallback is permitted (unless that would
    /// leave nothing). Manual mode never calls this — it never substitutes.
    fn candidates(&self, policy: &SelectionPolicy, now: Instant) -> Vec<PathId> {
        let eligible = self.eligible(now);
        if !policy.fallback.enabled {
            return eligible;
        }
        let grace = policy
            .fallback
            .backoff
            .saturating_mul(2)
            .max(Duration::from_millis(1));
        let fresh: Vec<PathId> = eligible
            .iter()
            .copied()
            .filter(|id| {
                self.registry
                    .get(*id)
                    .map(|record| !is_recent_failure(&record.health(), grace, now))
                    .unwrap_or(false)
            })
            .collect();
        if fresh.is_empty() {
            eligible
        } else {
            fresh
        }
    }

    fn score_of(&self, id: PathId) -> i32 {
        self.registry
            .get(id)
            .map(|record| path_score(&record.health(), &record.endpoint_health()))
            .unwrap_or_else(|| path_score(&HealthSnapshot::unknown(), &HealthSnapshot::unknown()))
    }

    /// Ranks candidates: score descending, then lower median latency, then
    /// the fixed path order (direct before webtunnel) — fully deterministic.
    fn ranked(&self, candidates: &[PathId]) -> Vec<Scored> {
        let mut scored: Vec<Scored> = candidates
            .iter()
            .map(|&id| {
                let (score, median) = self
                    .registry
                    .get(id)
                    .map(|record| {
                        (
                            path_score(&record.health(), &record.endpoint_health()),
                            record.health().median_latency,
                        )
                    })
                    .unwrap_or_else(|| {
                        (
                            path_score(&HealthSnapshot::unknown(), &HealthSnapshot::unknown()),
                            None,
                        )
                    });
                Scored { id, score, median }
            })
            .collect();
        scored.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| match (a.median, b.median) {
                    (Some(x), Some(y)) => x.cmp(&y),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                })
                .then_with(|| a.id.cmp(&b.id))
        });
        scored
    }

    fn dwell_elapsed(&self, policy: &SelectionPolicy, now: Instant) -> bool {
        match self.last_switch {
            None => true,
            Some(at) => now >= at + policy.min_dwell,
        }
    }

    fn decision(&self, path: PathId, reason: &'static str) -> SelectionDecision {
        SelectionDecision {
            path,
            transport: path.transport(),
            reason,
            switched: self.incumbent.is_some_and(|incumbent| incumbent != path),
        }
    }

    fn record_decision(&mut self, connection: u64, decision: &SelectionDecision) {
        if self.decisions.len() == DECISION_LOG {
            self.decisions.pop_front();
        }
        self.decisions.push_back(DecisionRecord {
            connection,
            path: decision.path,
            reason: decision.reason,
            switched: decision.switched,
        });
    }

    fn decide_manual(
        &self,
        policy: &SelectionPolicy,
        now: Instant,
    ) -> Result<SelectionDecision, Vec<Issue>> {
        let Some(focus) = policy.preferred else {
            return Err(vec![Issue {
                subject: Subject::Path("selection"),
                kind: IssueKind::InvalidParameters,
                reason: super::coordination::PREFERRED_REQUIRED,
            }]);
        };
        let eligible = self.eligible(now);
        if eligible.contains(&focus) {
            Ok(self.decision(focus, REASON_MANUAL))
        } else {
            Err(vec![Issue {
                subject: Subject::Path(focus.as_str()),
                kind: IssueKind::InvalidParameters,
                reason: REASON_MANUAL_INELIGIBLE,
            }])
        }
    }

    fn decide_prefer(
        &self,
        policy: &SelectionPolicy,
        now: Instant,
    ) -> Result<SelectionDecision, Vec<Issue>> {
        let Some(focus) = policy.preferred else {
            return Err(vec![Issue {
                subject: Subject::Path("selection"),
                kind: IssueKind::InvalidParameters,
                reason: super::coordination::PREFERRED_REQUIRED,
            }]);
        };
        let candidates = self.candidates(policy, now);
        if candidates.contains(&focus) {
            return match self.incumbent {
                Some(current) if current == focus => Ok(self.decision(focus, REASON_PREFERRED)),
                Some(current) if candidates.contains(&current) => {
                    // Coming back to the preferred path from a fallback
                    // alternative is a voluntary switch: dwell applies, so
                    // a briefly recovered preference cannot flap.
                    if self.dwell_elapsed(policy, now) {
                        Ok(self.decision(focus, REASON_PREFERRED))
                    } else {
                        Ok(self.decision(current, REASON_DWELL))
                    }
                }
                _ => Ok(self.decision(focus, REASON_PREFERRED)),
            };
        }
        if !policy.fallback.enabled {
            return Err(vec![Issue {
                subject: Subject::Path(focus.as_str()),
                kind: IssueKind::InvalidParameters,
                reason: REASON_PREFERRED_UNAVAILABLE,
            }]);
        }
        let reason = match self.registry.get(focus) {
            None => REASON_PREFERRED_ALT,
            Some(record) if !record.enabled() => REASON_PREFERRED_ALT_DISABLED,
            Some(record) if record.health().cooling_down(now) => REASON_PREFERRED_ALT_COOLDOWN,
            Some(_) => REASON_PREFERRED_ALT_FAILING,
        };
        if let Some(alternative) = self.ranked(&candidates).first().map(|scored| scored.id) {
            Ok(self.decision(alternative, reason))
        } else {
            Err(vec![Issue {
                subject: Subject::Path(focus.as_str()),
                kind: IssueKind::InvalidParameters,
                reason: REASON_PREFERRED_UNAVAILABLE,
            }])
        }
    }

    fn decide_auto(
        &self,
        policy: &SelectionPolicy,
        now: Instant,
    ) -> Result<SelectionDecision, Vec<Issue>> {
        let candidates = self.candidates(policy, now);
        let ranked = self.ranked(&candidates);
        let Some(best) = ranked.first().copied() else {
            return Err(vec![Issue {
                subject: Subject::Path(self.incumbent.map(PathId::as_str).unwrap_or("selection")),
                kind: IssueKind::InvalidParameters,
                reason: REASON_NO_ELIGIBLE,
            }]);
        };
        let incumbent = self.incumbent;
        if let Some(current) = incumbent.filter(|current| candidates.contains(current)) {
            if best.id == current {
                let reason = if self
                    .registry
                    .get(current)
                    .is_some_and(|record| record.health().has_evidence())
                {
                    REASON_BEST
                } else {
                    REASON_NO_EVIDENCE
                };
                return Ok(self.decision(current, reason));
            }
            if !self.dwell_elapsed(policy, now) {
                return Ok(self.decision(current, REASON_DWELL));
            }
            let current_score = self.score_of(current);
            if best.score <= current_score + policy.hysteresis_points {
                return Ok(self.decision(current, REASON_HYSTERESIS));
            }
            return Ok(self.decision(best.id, REASON_BEST));
        }
        // No usable incumbent: pick the best candidate with a reason that
        // says why the previous path (if any) is gone.
        let reason = if incumbent.is_some() {
            REASON_INCUMBENT_INELIGIBLE
        } else if ranked.iter().all(|scored| {
            self.registry
                .get(scored.id)
                .is_some_and(|record| !record.health().has_evidence())
        }) {
            REASON_NO_EVIDENCE
        } else {
            REASON_BEST
        };
        Ok(self.decision(best.id, reason))
    }

    /// The probe rounds to run before deciding: one per path with missing
    /// evidence, or an unhealthy path whose cooldown has expired
    /// (recovery), each gated to at most once per probe interval.
    fn probe_rounds_if_due(
        &self,
        health: &HealthSettings,
        now: Instant,
    ) -> Vec<(PathId, Vec<ProbeRequest>)> {
        let mut rounds = Vec::new();
        for path in PathId::ORDER {
            let Some(record) = self.registry.get(path) else {
                continue;
            };
            if !record.enabled() {
                continue;
            }
            let snapshot = record.health();
            let needs = !snapshot.has_evidence()
                || (snapshot.state == HealthState::Unhealthy && !snapshot.cooling_down(now));
            if !needs {
                continue;
            }
            if let Some(last) = self.last_probe.get(&path) {
                if now < *last + health.probe_interval() {
                    continue;
                }
            }
            let mut requests = vec![ProbeRequest::Transport(path)];
            for endpoint in &self.endpoints {
                requests.push(ProbeRequest::Endpoint {
                    path,
                    endpoint: endpoint.clone(),
                });
            }
            rounds.push((path, requests));
        }
        rounds
    }
}

/// Bounds concurrent probe rounds; mirrors the resolver gate.
struct ProbeGate {
    max: usize,
    in_flight: AtomicUsize,
}

impl ProbeGate {
    fn new(max: usize) -> Self {
        Self {
            max: max.max(1),
            in_flight: AtomicUsize::new(0),
        }
    }

    fn try_acquire(&self) -> bool {
        let mut current = self.in_flight.load(Ordering::SeqCst);
        loop {
            if current >= self.max {
                return false;
            }
            match self.in_flight.compare_exchange(
                current,
                current + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return true,
                Err(actual) => current = actual,
            }
        }
    }

    fn release(&self) {
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The runtime heart of Phase 9: registry + health + selector behind one
/// lock, implementing coordination (per-connection decisions) and the
/// engine's outcome observer (health recording and incumbent commits).
pub struct PathRuntime {
    inner: Mutex<RuntimeInner>,
    health: HealthSettings,
    policy: SelectionPolicy,
    clock: Arc<dyn Clock>,
    runner: Option<Arc<dyn ProbeRunner>>,
    probe_gate: ProbeGate,
    segmentation: Option<SegmentationSettings>,
}

impl PathRuntime {
    /// Builds the runtime: registers direct TCP always, webtunnel when
    /// enabled, and arti when enabled in `arti-transport` builds. Registry
    /// capacity is fixed; registration failures are construction errors.
    pub fn new(config: PathRuntimeConfig) -> Result<Self, RegistryError> {
        let registry = PathRegistry::standard();
        registry.register(PathRecord::new(PathId::Direct))?;
        if config.webtunnel_enabled {
            registry.register(PathRecord::new(PathId::WebTunnel))?;
        }
        if config.arti_enabled && cfg!(feature = "arti-transport") {
            registry.register(PathRecord::new(PathId::Arti))?;
        }
        let probe_gate =
            ProbeGate::new(usize::try_from(config.health.max_concurrent_probes).unwrap_or(1));
        Ok(Self {
            inner: Mutex::new(RuntimeInner {
                registry,
                endpoints: config.endpoints,
                incumbent: None,
                last_switch: None,
                last_probe: HashMap::new(),
                decisions: VecDeque::new(),
            }),
            health: config.health,
            policy: config.policy,
            clock: config.clock,
            runner: config.runner,
            probe_gate,
            segmentation: config.segmentation,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RuntimeInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Selects the path for one connection, recording a bounded decision.
    ///
    /// Order: a due probe round runs first (outside the lock while the
    /// sockets are open, then re-locked only to record), cooldowns expire
    /// deterministically against the clock, then the mode's rules apply.
    pub fn decide(&self, connection: u64) -> Result<SelectionDecision, Vec<Issue>> {
        self.maybe_probe();
        let now = self.clock.now();
        let mut inner = self.lock();
        inner.registry.refresh_cooldowns(now);
        let decision = match self.policy.mode {
            SelectionMode::Manual => inner.decide_manual(&self.policy, now)?,
            SelectionMode::Prefer => inner.decide_prefer(&self.policy, now)?,
            SelectionMode::Auto => inner.decide_auto(&self.policy, now)?,
        };
        inner.record_decision(connection, &decision);
        Ok(decision)
    }

    /// One-line explanation for `status`: path plus reason, or the
    /// refusal. Builds no sockets (no probe runner on a status runtime).
    pub fn explain(&self) -> String {
        match self.decide(0) {
            Ok(decision) => format!("{} — {}", decision.path.as_str(), decision.reason),
            Err(issues) => issues
                .first()
                .map(|issue| issue.reason.to_string())
                .unwrap_or_else(|| REASON_NO_ELIGIBLE.to_string()),
        }
    }

    /// Drains the bounded decision log for diagnostics emission.
    pub fn take_decisions(&self) -> Vec<DecisionRecord> {
        self.lock().decisions.drain(..).collect()
    }

    /// Administratively enables or disables a registered path. A disabled
    /// path is never selected; this is the same state configuration sets
    /// when a transport is turned off.
    pub fn set_enabled(&self, id: PathId, enabled: bool) -> bool {
        self.lock().registry.set_enabled(id, enabled)
    }

    /// The endpoint-dimension snapshot for a path: whether destinations
    /// are reachable through it, separate from transport health.
    pub fn endpoint_state(&self, id: PathId) -> HealthSnapshot {
        self.lock()
            .registry
            .get(id)
            .map(|record| record.endpoint_health())
            .unwrap_or_else(HealthSnapshot::unknown)
    }

    /// The registered paths as they currently stand.
    pub fn paths(&self) -> Vec<(PathId, bool, HealthSnapshot)> {
        self.lock()
            .registry
            .list()
            .into_iter()
            .map(|record| (record.id(), record.enabled(), record.health()))
            .collect()
    }

    /// Runs a probe round when one is due. Bounded by the probe timeout
    /// and the concurrency gate; never holds the runtime lock while a
    /// socket is open. Without a runner this is a no-op.
    fn maybe_probe(&self) {
        let Some(runner) = self.runner.clone() else {
            return;
        };
        if !self.probe_gate.try_acquire() {
            return;
        }
        let rounds = {
            let inner = self.lock();
            inner.probe_rounds_if_due(&self.health, self.clock.now())
        };
        if rounds.is_empty() {
            self.probe_gate.release();
            return;
        }
        let deadline = self.clock.now() + self.health.probe_timeout();
        for (path, requests) in rounds {
            if self.clock.now() >= deadline {
                break;
            }
            for request in requests {
                if self.clock.now() >= deadline {
                    break;
                }
                let outcome = runner.probe(&request);
                if let Some(observation) = outcome.observation(&request) {
                    let at = self.clock.now();
                    let inner = self.lock();
                    match &request {
                        ProbeRequest::Transport(target) => {
                            inner.registry.record_transport(
                                *target,
                                &self.health,
                                &observation,
                                at,
                            );
                        }
                        ProbeRequest::Endpoint { .. } => {
                            inner
                                .registry
                                .record_endpoint(path, &self.health, &observation, at);
                        }
                    }
                }
            }
            let mut inner = self.lock();
            inner.last_probe.insert(path, self.clock.now());
        }
        self.probe_gate.release();
    }
}

impl Coordination for PathRuntime {
    fn plan(&self, context: &ConnectionContext) -> Result<ConnectionPlan, CoordinationError> {
        let decision = self
            .decide(context.id)
            .map_err(CoordinationError::Rejected)?;
        Ok(ConnectionPlan {
            transport: decision.transport,
            first_flight: self.segmentation,
        })
    }
}

impl ConnectionObserver for PathRuntime {
    fn connected(&self, transport: Transport, elapsed: Duration) {
        let path = match transport {
            Transport::Direct => PathId::Direct,
            Transport::WebTunnel => PathId::WebTunnel,
            Transport::Arti => PathId::Arti,
        };
        let now = self.clock.now();
        let mut inner = self.lock();
        // A completed connection proves both dimensions: the path carried
        // it (transport) and the destination accepted it (endpoint).
        inner.registry.record_transport(
            path,
            &self.health,
            &Observation::success(super::health::engine::Dimension::Transport, elapsed),
            now,
        );
        inner.registry.record_endpoint(
            path,
            &self.health,
            &Observation::success(super::health::engine::Dimension::Endpoint, elapsed),
            now,
        );
        if inner.incumbent != Some(path) {
            inner.incumbent = Some(path);
            inner.last_switch = Some(now);
        }
    }

    fn failed(&self, transport: Transport, failure: &ConnectFailure, _elapsed: Duration) {
        let path = match transport {
            Transport::Direct => PathId::Direct,
            Transport::WebTunnel => PathId::WebTunnel,
            Transport::Arti => PathId::Arti,
        };
        let now = self.clock.now();
        let dimension = failure_dimension(failure);
        let observation = Observation::failure(dimension, kind_of(failure));
        let inner = self.lock();
        match dimension {
            // The packets reached the destination (or its name failed to
            // resolve): the path carried them, so this is endpoint
            // evidence. A refused destination never degrades transport
            // health.
            super::health::engine::Dimension::Endpoint => {
                inner
                    .registry
                    .record_endpoint(path, &self.health, &observation, now);
            }
            _ => {
                inner
                    .registry
                    .record_transport(path, &self.health, &observation, now);
            }
        }
    }
}

/// Which health dimension a connection failure belongs to. The handshake
/// never completing (timeout, no route, exhausted setup resource) means
/// the path could not carry the connection. A refusal or an unresolvable
/// name means the path did carry it — the destination is what failed.
fn failure_dimension(failure: &ConnectFailure) -> super::health::engine::Dimension {
    match failure {
        ConnectFailure::Refused | ConnectFailure::ResolutionFailed => {
            super::health::engine::Dimension::Endpoint
        }
        _ => super::health::engine::Dimension::Transport,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::health::engine::{Dimension, FailureKind};
    use crate::health::probe::ProbeOutcome;
    use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};

    fn clock() -> (Arc<Mutex<ManualClock>>, Arc<dyn Clock>) {
        let manual = Arc::new(Mutex::new(ManualClock::at(Instant::now())));
        let handle: Arc<dyn Clock> = Arc::new(ClockHandle(Arc::clone(&manual)));
        (manual, handle)
    }

    /// Mutex wrapper so the shared handle stays `Arc<dyn Clock>`.
    struct ClockHandle(Arc<Mutex<ManualClock>>);

    impl Clock for ClockHandle {
        fn now(&self) -> Instant {
            self.0.lock().unwrap().now()
        }
    }

    fn advance(manual: &Arc<Mutex<ManualClock>>, by: Duration) {
        manual.lock().unwrap().advance(by);
    }

    fn health(threshold: u32, cooldown_secs: u32) -> HealthSettings {
        HealthSettings {
            failure_threshold: threshold,
            cooldown_secs,
            ..HealthSettings::default()
        }
    }

    fn runtime(
        policy: SelectionPolicy,
        health: HealthSettings,
        webtunnel: bool,
        clock: Arc<dyn Clock>,
        runner: Option<Arc<dyn ProbeRunner>>,
    ) -> PathRuntime {
        PathRuntime::new(PathRuntimeConfig {
            webtunnel_enabled: webtunnel,
            arti_enabled: false,
            endpoints: Vec::new(),
            policy,
            health,
            segmentation: None,
            runner,
            clock,
        })
        .expect("runtime")
    }

    fn auto_policy() -> SelectionPolicy {
        SelectionPolicy::default()
    }

    /// Seeds a transport observation without touching selection state —
    /// health evidence is not the same fact as having used the path.
    fn seed(runtime: &PathRuntime, path: PathId, observation: Observation) {
        let now = runtime.clock.now();
        let inner = runtime.lock();
        inner
            .registry
            .record_transport(path, &runtime.health, &observation, now);
    }

    fn seed_success(runtime: &PathRuntime, path: PathId, latency_ms: u64) {
        seed(
            runtime,
            path,
            Observation::success(Dimension::Transport, Duration::from_millis(latency_ms)),
        );
    }

    fn seed_failure(runtime: &PathRuntime, path: PathId, kind: FailureKind) {
        seed(
            runtime,
            path,
            Observation::failure(Dimension::Transport, kind),
        );
    }

    /// Makes `path` the committed incumbent as of now (what a successful
    /// connection would do).
    fn commit_incumbent(runtime: &PathRuntime, path: PathId) {
        let mut inner = runtime.lock();
        inner.incumbent = Some(path);
        inner.last_switch = Some(runtime.clock.now());
    }

    fn context(id: u64) -> ConnectionContext {
        ConnectionContext {
            id,
            destination: crate::outbound::Destination {
                host: crate::outbound::Host::Ip(std::net::IpAddr::V4(
                    std::net::Ipv4Addr::LOCALHOST,
                )),
                port: 9,
            },
        }
    }

    #[test]
    fn manual_selects_the_configured_path_with_a_stated_reason() {
        let (_m, clock) = clock();
        let mut policy = auto_policy();
        policy.mode = SelectionMode::Manual;
        policy.preferred = Some(PathId::Direct);
        let runtime = runtime(policy, health(3, 30), true, clock, None);
        let decision = runtime.decide(1).expect("manual decision");
        assert_eq!(decision.path, PathId::Direct);
        assert_eq!(decision.reason, REASON_MANUAL);
        assert!(!decision.switched, "first selection is not a switch");
    }

    #[test]
    fn manual_never_substitutes_an_ineligible_path() {
        let (_m, clock) = clock();
        let mut policy = auto_policy();
        policy.mode = SelectionMode::Manual;
        policy.preferred = Some(PathId::WebTunnel);
        let runtime = runtime(policy, health(3, 30), true, clock, None);
        runtime
            .lock()
            .registry
            .set_enabled(PathId::WebTunnel, false);
        let issues = runtime.decide(1).expect_err("manual must refuse");
        assert_eq!(issues[0].kind, IssueKind::InvalidParameters);
        assert_eq!(issues[0].reason, REASON_MANUAL_INELIGIBLE);
        assert_eq!(issues[0].subject, Subject::Path("webtunnel"));
    }

    #[test]
    fn prefer_falls_back_to_an_alternative_when_the_focus_is_cooling_down() {
        let (_m, clock) = clock();
        let mut policy = auto_policy();
        policy.mode = SelectionMode::Prefer;
        policy.preferred = Some(PathId::WebTunnel);
        policy.fallback = FallbackRule {
            enabled: true,
            max_attempts: 2,
            backoff: Duration::from_millis(100),
        };
        let runtime = runtime(policy, health(1, 30), true, clock, None);
        seed_failure(&runtime, PathId::WebTunnel, FailureKind::Refused);
        let decision = runtime.decide(1).expect("alternative");
        assert_eq!(decision.path, PathId::Direct);
        assert_eq!(decision.reason, REASON_PREFERRED_ALT_COOLDOWN);
        assert!(!decision.switched, "nothing was committed yet");
    }

    #[test]
    fn prefer_without_fallback_refuses_instead_of_substituting() {
        let (_m, clock) = clock();
        let mut policy = auto_policy();
        policy.mode = SelectionMode::Prefer;
        policy.preferred = Some(PathId::WebTunnel);
        policy.fallback = FallbackRule::disabled();
        let runtime = runtime(policy, health(1, 30), true, clock, None);
        seed_failure(&runtime, PathId::WebTunnel, FailureKind::Timeout);
        let issues = runtime.decide(1).expect_err("no substitution");
        assert_eq!(issues[0].reason, REASON_PREFERRED_UNAVAILABLE);
    }

    #[test]
    fn prefer_keeps_a_healthy_focus() {
        let (_m, clock) = clock();
        let mut policy = auto_policy();
        policy.mode = SelectionMode::Prefer;
        policy.preferred = Some(PathId::WebTunnel);
        let runtime = runtime(policy, health(3, 30), true, clock, None);
        seed_success(&runtime, PathId::WebTunnel, 15);
        let decision = runtime.decide(1).expect("focus");
        assert_eq!(decision.path, PathId::WebTunnel);
        assert_eq!(decision.reason, REASON_PREFERRED);
    }

    #[test]
    fn auto_without_evidence_picks_direct_by_deterministic_order() {
        let (_m, clock) = clock();
        let runtime = runtime(auto_policy(), health(3, 30), true, clock, None);
        let decision = runtime.decide(1).expect("auto decision");
        assert_eq!(decision.path, PathId::Direct);
        assert_eq!(decision.reason, REASON_NO_EVIDENCE);
    }

    #[test]
    fn auto_picks_the_path_with_better_health_and_states_the_reason() {
        let (manual, clock) = clock();
        let runtime = runtime(auto_policy(), health(3, 30), true, clock, None);
        seed_success(&runtime, PathId::Direct, 40);
        commit_incumbent(&runtime, PathId::Direct);
        seed_success(&runtime, PathId::WebTunnel, 12);
        seed_failure(&runtime, PathId::Direct, FailureKind::Refused);
        // Direct degraded (50), webtunnel healthy (100): switch after the
        // default dwell — advance past it to keep the test about scoring.
        advance(&manual, Duration::from_secs(31));
        let decision = runtime.decide(2).expect("auto decision");
        assert_eq!(decision.path, PathId::WebTunnel);
        assert_eq!(decision.reason, REASON_BEST);
        assert!(decision.switched);
    }

    #[test]
    fn auto_never_selects_a_disabled_path() {
        let (_m, clock) = clock();
        let runtime = runtime(auto_policy(), health(3, 30), true, clock, None);
        seed_success(&runtime, PathId::Direct, 10);
        runtime.lock().registry.set_enabled(PathId::Direct, false);
        let decision = runtime.decide(1).expect("webtunnel only");
        assert_eq!(decision.path, PathId::WebTunnel);
    }

    #[test]
    fn a_cooling_down_path_is_excluded_and_expiry_restores_it_via_the_clock() {
        let (manual, clock) = clock();
        let runtime = runtime(auto_policy(), health(1, 30), true, clock, None);
        seed_failure(&runtime, PathId::Direct, FailureKind::Timeout);
        // Direct is cooling: only webtunnel is a candidate.
        assert_eq!(runtime.decide(1).unwrap().path, PathId::WebTunnel);
        // 29 seconds later it is still cooling.
        advance(&manual, Duration::from_secs(29));
        assert_eq!(runtime.decide(2).unwrap().path, PathId::WebTunnel);
        // At expiry direct is eligible again. Webtunnel still has no
        // evidence (25) and direct is unhealthy (0), so webtunnel stays on
        // score — prove eligibility by removing the alternative.
        advance(&manual, Duration::from_secs(2));
        runtime
            .lock()
            .registry
            .set_enabled(PathId::WebTunnel, false);
        let decision = runtime.decide(3).expect("direct eligible again");
        assert_eq!(decision.path, PathId::Direct);
        // No path was ever committed as incumbent, so the reason is the
        // score/order one, not an incumbent change.
        assert_eq!(decision.reason, REASON_BEST);
    }

    #[test]
    fn auto_refuses_when_every_path_is_cooling_down() {
        let (_m, clock) = clock();
        let runtime = runtime(auto_policy(), health(1, 30), true, clock, None);
        seed_failure(&runtime, PathId::Direct, FailureKind::Refused);
        seed_failure(&runtime, PathId::WebTunnel, FailureKind::Refused);
        let issues = runtime.decide(1).expect_err("nothing eligible");
        assert_eq!(issues[0].reason, REASON_NO_ELIGIBLE);
        assert_eq!(issues[0].kind, IssueKind::InvalidParameters);
    }

    #[test]
    fn a_recent_failure_demotes_a_path_until_the_backoff_window_passes() {
        let (manual, clock) = clock();
        let mut policy = auto_policy();
        policy.fallback = FallbackRule {
            enabled: true,
            max_attempts: 2,
            backoff: Duration::from_millis(100),
        };
        let runtime = runtime(policy, health(3, 30), true, clock, None);
        // Direct just failed once: degraded (50) but demoted by the
        // anti-storm window, so unknown webtunnel (25) is the only fresh
        // candidate — without the demotion direct would win on score.
        seed_failure(&runtime, PathId::Direct, FailureKind::Refused);
        let decision = runtime.decide(1).expect("fresh candidate");
        assert_eq!(decision.path, PathId::WebTunnel);
        // After twice the backoff the demotion lapses and direct's higher
        // score wins again.
        advance(&manual, Duration::from_millis(201));
        let decision = runtime.decide(2).expect("direct back on score");
        assert_eq!(decision.path, PathId::Direct);
        assert_eq!(decision.reason, REASON_BEST);
    }

    #[test]
    fn hysteresis_blocks_a_same_state_challenge() {
        let (_m, clock) = clock();
        let mut policy = auto_policy();
        policy.min_dwell = Duration::ZERO;
        policy.hysteresis_points = 10;
        let runtime = runtime(policy, health(3, 30), true, clock, None);
        seed_success(&runtime, PathId::Direct, 50);
        seed_success(&runtime, PathId::WebTunnel, 10);
        commit_incumbent(&runtime, PathId::Direct);
        let decision = runtime.decide(1).expect("keep incumbent");
        assert_eq!(
            decision.path,
            PathId::Direct,
            "equal state scores never switch"
        );
        assert!(!decision.switched);
        assert_eq!(decision.reason, REASON_HYSTERESIS);
    }

    #[test]
    fn minimum_dwell_blocks_an_early_voluntary_switch() {
        let (manual, clock) = clock();
        let mut policy = auto_policy();
        policy.min_dwell = Duration::from_secs(30);
        let runtime = runtime(policy, health(3, 30), true, clock, None);
        seed_success(&runtime, PathId::Direct, 50);
        seed_success(&runtime, PathId::WebTunnel, 10);
        seed_failure(&runtime, PathId::Direct, FailureKind::Refused);
        commit_incumbent(&runtime, PathId::Direct);
        // Step past the anti-storm window so the recent failure no longer
        // demotes the incumbent: this is now a voluntary-switch question.
        advance(&manual, Duration::from_secs(1));
        // Direct degraded (50), webtunnel healthy (100): the challenger
        // beats the margin, but dwell has not elapsed.
        let decision = runtime.decide(2).expect("dwell holds");
        assert_eq!(decision.path, PathId::Direct);
        assert_eq!(decision.reason, REASON_DWELL);
        advance(&manual, Duration::from_secs(30));
        let decision = runtime.decide(3).expect("switch after dwell");
        assert_eq!(decision.path, PathId::WebTunnel);
        assert!(decision.switched);
        assert_eq!(decision.reason, REASON_BEST);
    }

    #[test]
    fn a_recovered_challenger_does_not_displace_a_healthy_incumbent() {
        let (manual, clock) = clock();
        let mut policy = auto_policy();
        policy.min_dwell = Duration::ZERO;
        let runtime = runtime(policy, health(3, 30), true, clock, None);
        seed_success(&runtime, PathId::Direct, 30);
        seed_failure(&runtime, PathId::WebTunnel, FailureKind::Refused);
        seed_success(&runtime, PathId::WebTunnel, 12);
        commit_incumbent(&runtime, PathId::Direct);
        advance(&manual, Duration::from_secs(5));
        let decision = runtime.decide(1).expect("stable incumbent");
        assert_eq!(
            decision.path,
            PathId::Direct,
            "equal scores keep the incumbent"
        );
        assert!(!decision.switched);
    }

    #[test]
    fn every_reason_is_fixed_text() {
        // The reasons are &'static str by construction; this pins the set
        // so a dynamic string cannot slip into diagnostics unnoticed.
        let known: &[&str] = &[
            REASON_MANUAL,
            REASON_PREFERRED,
            REASON_PREFERRED_ALT_COOLDOWN,
            REASON_PREFERRED_ALT_DISABLED,
            REASON_PREFERRED_ALT_FAILING,
            REASON_PREFERRED_ALT,
            REASON_PREFERRED_UNAVAILABLE,
            REASON_BEST,
            REASON_NO_EVIDENCE,
            REASON_INCUMBENT_INELIGIBLE,
            REASON_DWELL,
            REASON_HYSTERESIS,
            REASON_MANUAL_INELIGIBLE,
            REASON_NO_ELIGIBLE,
        ];
        assert!(known.iter().all(|reason| !reason.contains("wss://")));
        assert!(known.iter().all(|reason| !reason.contains('@')));
        let (_m, clock) = clock();
        let mut policy = auto_policy();
        policy.mode = SelectionMode::Manual;
        policy.preferred = Some(PathId::Direct);
        let runtime = runtime(policy, health(3, 30), true, clock, None);
        let decision = runtime.decide(1).unwrap();
        assert!(known.contains(&decision.reason));
    }

    #[test]
    fn decision_log_is_bounded_and_drained() {
        let (_m, clock) = clock();
        let runtime = runtime(auto_policy(), health(3, 30), false, clock, None);
        for id in 0..(DECISION_LOG as u64 + 10) {
            let _ = runtime.decide(id);
        }
        let drained = runtime.take_decisions();
        assert_eq!(drained.len(), DECISION_LOG, "log never grows past its cap");
        assert!(runtime.take_decisions().is_empty(), "drain empties the log");
        assert_eq!(drained.last().unwrap().connection, DECISION_LOG as u64 + 9);
    }

    #[test]
    fn probes_run_when_evidence_is_missing_and_are_interval_gated() {
        let calls = Arc::new(AtomicU32::new(0));
        struct CountingRunner(Arc<AtomicU32>);
        impl ProbeRunner for CountingRunner {
            fn probe(&self, _request: &ProbeRequest) -> ProbeOutcome {
                self.0.fetch_add(1, AtomicOrdering::SeqCst);
                ProbeOutcome::Success(Duration::from_millis(7))
            }
        }
        let (_m, clock) = clock();
        let runner: Arc<dyn ProbeRunner> = Arc::new(CountingRunner(Arc::clone(&calls)));
        let runtime = runtime(auto_policy(), health(3, 30), true, clock, Some(runner));
        let first = runtime.decide(1).expect("decide");
        assert_eq!(
            calls.load(AtomicOrdering::SeqCst),
            2,
            "both registered paths are probed once (no endpoints configured)"
        );
        assert!(
            matches!(first.path, PathId::Direct | PathId::WebTunnel),
            "a real decision is made"
        );
        let _ = runtime.decide(2).expect("decide");
        assert_eq!(
            calls.load(AtomicOrdering::SeqCst),
            2,
            "the probe interval gates re-probing within the interval"
        );
    }

    #[test]
    fn a_healthy_probed_webtunnel_wins_auto_selection() {
        struct TunnelUp;
        impl ProbeRunner for TunnelUp {
            fn probe(&self, request: &ProbeRequest) -> ProbeOutcome {
                match request {
                    ProbeRequest::Transport(PathId::WebTunnel) => {
                        ProbeOutcome::Success(Duration::from_millis(5))
                    }
                    // Direct has no anchor endpoint: nothing to dial.
                    _ => ProbeOutcome::NotApplicable,
                }
            }
        }
        let (_m, clock) = clock();
        let runner: Arc<dyn ProbeRunner> = Arc::new(TunnelUp);
        let runtime = runtime(auto_policy(), health(3, 30), true, clock, Some(runner));
        let decision = runtime.decide(1).expect("decide");
        assert_eq!(
            decision.path,
            PathId::WebTunnel,
            "healthy tunnel beats unknown direct"
        );
        assert_eq!(decision.reason, REASON_BEST);
    }

    #[test]
    fn refused_plan_surfaces_the_manual_reason_without_a_decision_record() {
        let (_m, clock) = clock();
        let mut policy = auto_policy();
        policy.mode = SelectionMode::Manual;
        policy.preferred = Some(PathId::Direct);
        let runtime = runtime(policy, health(1, 30), true, clock, None);
        seed_failure(&runtime, PathId::Direct, FailureKind::Refused);
        match runtime.plan(&context(7)) {
            Err(CoordinationError::Rejected(issues)) => {
                assert_eq!(issues[0].reason, REASON_MANUAL_INELIGIBLE);
            }
            other => panic!("expected refusal, got {other:?}"),
        }
        assert!(
            runtime.take_decisions().is_empty(),
            "refusals are not selections"
        );
    }

    #[test]
    fn plan_carries_the_selected_transport_and_segmentation() {
        let (_m, clock) = clock();
        let mut policy = auto_policy();
        policy.mode = SelectionMode::Manual;
        policy.preferred = Some(PathId::WebTunnel);
        let runtime = PathRuntime::new(PathRuntimeConfig {
            webtunnel_enabled: true,
            arti_enabled: false,
            endpoints: Vec::new(),
            policy,
            health: health(3, 30),
            segmentation: Some(SegmentationSettings::new(32, 10).unwrap()),
            runner: None,
            clock,
        })
        .expect("runtime");
        let plan = runtime.plan(&context(1)).expect("plan");
        assert_eq!(plan.transport, Transport::WebTunnel);
        assert!(plan.first_flight.is_some());
    }

    #[test]
    fn arti_path_is_registered_only_when_enabled_and_compiled_in() {
        let (_m, clock) = clock();
        let mut policy = auto_policy();
        policy.mode = SelectionMode::Manual;
        policy.preferred = Some(PathId::Arti);
        let runtime = PathRuntime::new(PathRuntimeConfig {
            webtunnel_enabled: false,
            arti_enabled: true,
            endpoints: Vec::new(),
            policy,
            health: health(3, 30),
            segmentation: None,
            runner: None,
            clock,
        })
        .expect("runtime");
        let paths: Vec<PathId> = runtime.paths().into_iter().map(|(id, _, _)| id).collect();
        if cfg!(feature = "arti-transport") {
            assert_eq!(paths, vec![PathId::Direct, PathId::Arti]);
            // Manual Arti selects Arti itself, never a substitute.
            let decision = runtime.decide(1).expect("manual arti decision");
            assert_eq!(decision.path, PathId::Arti);
            assert_eq!(decision.transport, Transport::Arti);
            assert_eq!(decision.reason, REASON_MANUAL);
        } else {
            // Without the feature the path is never registered, so manual
            // Arti refuses — there is no silent substitution with direct.
            assert_eq!(paths, vec![PathId::Direct]);
            let issues = runtime.decide(1).expect_err("manual arti must refuse");
            assert_eq!(issues[0].subject, Subject::Path("arti"));
            assert_eq!(issues[0].kind, IssueKind::InvalidParameters);
        }
    }

    #[test]
    fn a_failed_arti_connection_never_poisons_direct_health() {
        // Observer classification: an Arti transport failure lands on the
        // Arti path's transport dimension only. Direct stays unknown.
        let (_m, clock) = clock();
        let runtime = PathRuntime::new(PathRuntimeConfig {
            webtunnel_enabled: true,
            arti_enabled: true,
            endpoints: Vec::new(),
            policy: auto_policy(),
            health: health(1, 30),
            segmentation: None,
            runner: None,
            clock,
        })
        .expect("runtime");
        runtime.failed(
            Transport::Arti,
            &ConnectFailure::Failed,
            Duration::from_millis(1),
        );
        let direct = runtime
            .paths()
            .into_iter()
            .find(|(id, _, _)| *id == PathId::Direct)
            .expect("direct");
        assert_eq!(direct.2.state, HealthState::Unknown);
        if cfg!(feature = "arti-transport") {
            // With Arti registered, the failure is recorded on Arti's own
            // transport dimension (threshold 1 → unhealthy immediately).
            let arti = runtime
                .paths()
                .into_iter()
                .find(|(id, _, _)| *id == PathId::Arti)
                .expect("arti registered");
            assert_eq!(arti.2.state, HealthState::Unhealthy);
        }
    }

    #[test]
    fn the_runtime_is_shareable_across_threads() {
        // The engine and handler threads share one runtime; decisions and
        // observations must interleave safely.
        let (_m, clock) = clock();
        let runtime = Arc::new(runtime(auto_policy(), health(3, 30), true, clock, None));
        let mut handles = Vec::new();
        for id in 0..4 {
            let runtime = Arc::clone(&runtime);
            handles.push(std::thread::spawn(move || {
                for n in 0..50 {
                    let _ = runtime.decide(id * 100 + n);
                    runtime.connected(Transport::Direct, Duration::from_millis(1));
                }
            }));
        }
        for handle in handles {
            handle.join().expect("thread panicked");
        }
        assert!(runtime.take_decisions().len() <= DECISION_LOG);
    }
    /// The health-evidence contract, pinned: endpoint evidence
    /// (refused, unresolvable) must never poison transport health, and
    /// transport evidence (timeouts, unreachable networks, backend
    /// failures such as Tor circuit/bootstrap problems) must never be
    /// charged to the endpoint.
    #[test]
    fn failure_dimension_keeps_endpoint_and_transport_evidence_separate() {
        use crate::coordination::CoordinationError;
        use crate::outbound::ConnectFailure;

        let endpoint = [ConnectFailure::Refused, ConnectFailure::ResolutionFailed];
        for failure in endpoint {
            assert_eq!(
                failure_dimension(&failure),
                Dimension::Endpoint,
                "{failure:?} is endpoint evidence"
            );
        }

        let transport = [
            ConnectFailure::Timeout,
            ConnectFailure::NetworkUnreachable,
            ConnectFailure::HostUnreachable,
            ConnectFailure::Failed,
            ConnectFailure::ResolverBusy,
            ConnectFailure::Coordination(CoordinationError::Rejected(Vec::new())),
        ];
        for failure in transport {
            assert_eq!(
                failure_dimension(&failure),
                Dimension::Transport,
                "{failure:?} is transport evidence"
            );
        }
    }
}
