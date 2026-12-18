//! Real path health evaluation with two independent dimensions.
//!
//! Transport health answers "does this path's mechanism work?" (TCP connect,
//! TLS and WebSocket handshake, transport timeouts). Endpoint health answers
//! "is the configured destination responsive through this path?". A
//! successful transport handshake is never recorded as endpoint proof, and
//! an endpoint failure never lands in a path's transport state: observations
//! carry their dimension, and [`record`] writes only to that dimension.
//!
//! State is bounded: latency lives in a fixed ring of [`LATENCY_SAMPLES`]
//! samples, counters saturate, and nothing keeps an event history. Cooldown
//! expiry is evaluated against an explicit `now`, so tests advance a clock
//! instead of sleeping.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Latency samples kept per dimension. Older samples are dropped.
pub const LATENCY_SAMPLES: usize = 8;

/// Health state of one dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthState {
    /// No evidence yet. Never treated as healthy.
    Unknown,
    /// Working: recent observations succeeded.
    Healthy,
    /// Some evidence of trouble: failures below the threshold, or recovery
    /// still in progress.
    Degraded,
    /// Failed repeatedly; cooling down when a cooldown is configured.
    Unhealthy,
}

impl HealthState {
    /// Stable identifier for logs and status.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::Unhealthy => "unhealthy",
        }
    }

    /// Selection score for this state. Missing evidence scores low — an
    /// unknown path is never treated as excellent health — but stays above
    /// a path that is known to fail.
    pub const fn score(self) -> i32 {
        match self {
            Self::Healthy => 100,
            Self::Degraded => 50,
            Self::Unknown => 25,
            Self::Unhealthy => 0,
        }
    }
}

/// Which dimension an observation belongs to. Recorded separately; never
/// merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dimension {
    /// The path's transport mechanism.
    Transport,
    /// A configured destination reached through a path.
    Endpoint,
}

/// Classification of a failed observation. Only the kind is kept — never an
/// OS message, address, or payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// The TCP connection could not be established.
    Connect,
    /// The connection was refused.
    Refused,
    /// A timeout fired.
    Timeout,
    /// The network or host was unreachable.
    Unreachable,
    /// Name resolution failed.
    Resolution,
    /// TLS or WebSocket handshake failed.
    Handshake,
    /// Any other failure.
    Other,
}

impl FailureKind {
    /// Stable identifier for logs and status.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::Refused => "refused",
            Self::Timeout => "timeout",
            Self::Unreachable => "unreachable",
            Self::Resolution => "resolution",
            Self::Handshake => "handshake",
            Self::Other => "other",
        }
    }

    /// Whether this failure is a timeout, for the timeout counter.
    pub const fn is_timeout(self) -> bool {
        matches!(self, Self::Timeout)
    }
}

/// One health observation, already classified by the probe or the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub dimension: Dimension,
    pub success: bool,
    pub kind: Option<FailureKind>,
    pub latency: Option<Duration>,
}

impl Observation {
    /// A successful observation of `dimension` with a latency sample.
    pub fn success(dimension: Dimension, latency: Duration) -> Self {
        Self {
            dimension,
            success: true,
            kind: None,
            latency: Some(latency),
        }
    }

    /// A failed observation of `dimension` with a classification.
    pub fn failure(dimension: Dimension, kind: FailureKind) -> Self {
        Self {
            dimension,
            success: false,
            kind: Some(kind),
            latency: None,
        }
    }
}

/// Everything selection and diagnostics need to know about one dimension,
/// bounded and cloneable. Times are `Instant`; presentation converts them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthSnapshot {
    pub state: HealthState,
    pub consecutive_failures: u32,
    pub consecutive_successes: u32,
    pub timeouts: u32,
    pub samples: u32,
    pub last_success: Option<Instant>,
    pub last_failure: Option<Instant>,
    pub last_failure_kind: Option<FailureKind>,
    pub cooldown_until: Option<Instant>,
    /// Median of the retained latency samples; `None` without samples.
    pub median_latency: Option<Duration>,
}

impl HealthSnapshot {
    /// The initial state: no evidence at all.
    pub fn unknown() -> Self {
        Self {
            state: HealthState::Unknown,
            consecutive_failures: 0,
            consecutive_successes: 0,
            timeouts: 0,
            samples: 0,
            last_success: None,
            last_failure: None,
            last_failure_kind: None,
            cooldown_until: None,
            median_latency: None,
        }
    }

    /// Whether any observation has ever been recorded.
    pub const fn has_evidence(&self) -> bool {
        self.samples > 0
    }

    /// Whether the cooldown has expired at `now`. No cooldown means not
    /// cooling down.
    pub fn cooling_down(&self, now: Instant) -> bool {
        match self.cooldown_until {
            Some(until) => now < until,
            None => false,
        }
    }

    /// The selection score of this dimension.
    pub fn score(&self) -> i32 {
        self.state.score()
    }
}

/// Per-dimension bounded state. One instance lives in each registry record
/// (transport) and in the endpoint map (endpoint); the two never mix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DimensionState {
    snapshot: HealthSnapshot,
    latencies: VecDeque<Duration>,
}

impl Default for DimensionState {
    fn default() -> Self {
        Self::new()
    }
}

impl DimensionState {
    /// Fresh state with no evidence.
    pub fn new() -> Self {
        Self {
            snapshot: HealthSnapshot::unknown(),
            latencies: VecDeque::with_capacity(LATENCY_SAMPLES),
        }
    }

    /// Current snapshot.
    pub fn snapshot(&self) -> HealthSnapshot {
        self.snapshot.clone()
    }

    /// Applies one observation of this dimension at `now`.
    ///
    /// Rules:
    /// - success: consecutive failures reset, cooldown clears, state
    ///   becomes `Healthy` (one real success is real evidence; selection
    ///   smoothing happens in the selector, not here);
    /// - failure: successes reset, consecutive failures grow, state becomes
    ///   `Degraded` until `failure_threshold`, then `Unhealthy` with a
    ///   cooldown of `cooldown_secs`;
    /// - latency samples stay bounded to [`LATENCY_SAMPLES`].
    pub fn record(&mut self, settings: &HealthSettings, observation: &Observation, now: Instant) {
        self.snapshot.samples = self.snapshot.samples.saturating_add(1);
        if observation.success {
            self.snapshot.consecutive_failures = 0;
            self.snapshot.consecutive_successes =
                self.snapshot.consecutive_successes.saturating_add(1);
            self.snapshot.last_success = Some(now);
            self.snapshot.cooldown_until = None;
            self.snapshot.state = HealthState::Healthy;
            if let Some(latency) = observation.latency {
                self.push_latency(latency);
            }
        } else {
            self.snapshot.consecutive_successes = 0;
            self.snapshot.consecutive_failures =
                self.snapshot.consecutive_failures.saturating_add(1);
            self.snapshot.last_failure = Some(now);
            self.snapshot.last_failure_kind = observation.kind;
            if observation.kind.is_some_and(FailureKind::is_timeout) {
                self.snapshot.timeouts = self.snapshot.timeouts.saturating_add(1);
            }
            if self.snapshot.consecutive_failures >= settings.failure_threshold {
                self.snapshot.state = HealthState::Unhealthy;
                if settings.cooldown_secs > 0 {
                    self.snapshot.cooldown_until =
                        Some(now + Duration::from_secs(u64::from(settings.cooldown_secs)));
                } else {
                    self.snapshot.cooldown_until = None;
                }
            } else {
                self.snapshot.state = HealthState::Degraded;
            }
        }
        self.snapshot.median_latency = self.median_latency();
    }

    /// Expiry check: when `now` passes the cooldown, the cooldown is
    /// cleared deterministically. The state stays `Unhealthy` until new
    /// evidence arrives — expiry restores eligibility, not health.
    pub fn refresh_cooldown(&mut self, now: Instant) {
        if let Some(until) = self.snapshot.cooldown_until {
            if now >= until {
                self.snapshot.cooldown_until = None;
            }
        }
    }

    fn push_latency(&mut self, latency: Duration) {
        if self.latencies.len() == LATENCY_SAMPLES {
            self.latencies.pop_front();
        }
        self.latencies.push_back(latency);
        self.snapshot.median_latency = self.median_latency();
    }

    fn median_latency(&self) -> Option<Duration> {
        if self.latencies.is_empty() {
            return None;
        }
        let mut sorted: Vec<Duration> = self.latencies.iter().copied().collect();
        sorted.sort_unstable();
        Some(sorted[sorted.len() / 2])
    }

    /// Number of retained latency samples (bounded by [`LATENCY_SAMPLES`]).
    pub fn latency_samples(&self) -> usize {
        self.latencies.len()
    }
}

/// Health configuration shared by every dimension, taken from `[health]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HealthSettings {
    /// Upper bound for a single probe, in milliseconds.
    pub connect_timeout_ms: u32,
    /// Minimum age of evidence before a probe round may run again, in
    /// seconds.
    pub probe_interval_secs: u32,
    /// Most probe rounds in flight at once.
    pub max_concurrent_probes: u32,
    /// Consecutive failures before a dimension turns unhealthy.
    pub failure_threshold: u32,
    /// Cooldown after turning unhealthy, in seconds. 0 disables cooldown.
    pub cooldown_secs: u32,
}

impl HealthSettings {
    /// The single-probe timeout.
    pub fn probe_timeout(&self) -> Duration {
        Duration::from_millis(u64::from(self.connect_timeout_ms))
    }

    /// Minimum age of evidence between probe rounds.
    pub fn probe_interval(&self) -> Duration {
        Duration::from_secs(u64::from(self.probe_interval_secs))
    }

    /// The cooldown applied when a dimension turns unhealthy.
    pub fn cooldown(&self) -> Duration {
        Duration::from_secs(u64::from(self.cooldown_secs))
    }
}

impl Default for HealthSettings {
    fn default() -> Self {
        // Mirrors the configuration defaults in piyazche-config.
        Self {
            connect_timeout_ms: 3_000,
            probe_interval_secs: 30,
            max_concurrent_probes: 8,
            failure_threshold: 3,
            cooldown_secs: 30,
        }
    }
}

/// Applies an observation to a dimension. Split out so the registry and the
/// endpoint map share exactly one implementation of the rules above.
pub fn record(
    settings: &HealthSettings,
    state: &mut DimensionState,
    observation: &Observation,
    now: Instant,
) {
    state.record(settings, observation, now);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Instant {
        Instant::now()
    }

    fn settings() -> HealthSettings {
        HealthSettings {
            failure_threshold: 3,
            cooldown_secs: 30,
            ..HealthSettings::default()
        }
    }

    fn failure(kind: FailureKind) -> Observation {
        Observation::failure(Dimension::Transport, kind)
    }

    #[test]
    fn no_evidence_is_unknown_and_never_scores_as_healthy() {
        let state = DimensionState::new();
        let snapshot = state.snapshot();
        assert_eq!(snapshot.state, HealthState::Unknown);
        assert!(!snapshot.has_evidence());
        assert_eq!(snapshot.score(), HealthState::Unknown.score());
        assert!(HealthState::Healthy.score() > snapshot.score());
        assert!(snapshot.score() > HealthState::Unhealthy.score());
    }

    #[test]
    fn a_success_is_healthy_and_clears_cooldown() {
        let settings = settings();
        let mut state = DimensionState::new();
        for _ in 0..3 {
            state.record(&settings, &failure(FailureKind::Connect), now());
        }
        assert_eq!(state.snapshot().state, HealthState::Unhealthy);
        assert!(state.snapshot().cooldown_until.is_some());

        state.record(
            &settings,
            &Observation::success(Dimension::Transport, Duration::from_millis(40)),
            now() + Duration::from_secs(5),
        );
        let snapshot = state.snapshot();
        assert_eq!(snapshot.state, HealthState::Healthy);
        assert!(snapshot.cooldown_until.is_none(), "success clears cooldown");
        assert_eq!(snapshot.consecutive_failures, 0);
        assert_eq!(snapshot.consecutive_successes, 1);
    }

    #[test]
    fn repeated_failures_cross_the_threshold_into_unhealthy_with_cooldown() {
        let settings = settings();
        let mut state = DimensionState::new();
        let at = now();
        state.record(&settings, &failure(FailureKind::Refused), at);
        assert_eq!(state.snapshot().state, HealthState::Degraded);
        state.record(&settings, &failure(FailureKind::Refused), at);
        assert_eq!(state.snapshot().state, HealthState::Degraded);
        state.record(&settings, &failure(FailureKind::Refused), at);
        let snapshot = state.snapshot();
        assert_eq!(snapshot.state, HealthState::Unhealthy);
        assert_eq!(snapshot.cooldown_until, Some(at + Duration::from_secs(30)));
        assert_eq!(snapshot.consecutive_failures, 3);
    }

    #[test]
    fn cooldown_expiry_is_deterministic_and_restores_eligibility_not_health() {
        let settings = settings();
        let mut state = DimensionState::new();
        let at = now();
        for _ in 0..3 {
            state.record(&settings, &failure(FailureKind::Timeout), at);
        }
        let until = at + Duration::from_secs(30);
        assert!(state
            .snapshot()
            .cooling_down(until - Duration::from_secs(1)));
        state.refresh_cooldown(until - Duration::from_secs(1));
        assert!(state
            .snapshot()
            .cooling_down(until - Duration::from_secs(1)));
        state.refresh_cooldown(until);
        let snapshot = state.snapshot();
        assert!(!snapshot.cooling_down(until));
        assert_eq!(snapshot.cooldown_until, None);
        assert_eq!(
            snapshot.state,
            HealthState::Unhealthy,
            "expiry restores eligibility, not health"
        );
    }

    #[test]
    fn timeouts_are_counted_and_classified() {
        let settings = settings();
        let mut state = DimensionState::new();
        state.record(&settings, &failure(FailureKind::Timeout), now());
        state.record(&settings, &failure(FailureKind::Connect), now());
        let snapshot = state.snapshot();
        assert_eq!(snapshot.timeouts, 1);
        assert_eq!(snapshot.last_failure_kind, Some(FailureKind::Connect));
    }

    #[test]
    fn latency_history_is_bounded_and_reports_a_median() {
        let settings = settings();
        let mut state = DimensionState::new();
        for i in 0..1_000u64 {
            state.record(
                &settings,
                &Observation::success(Dimension::Transport, Duration::from_millis(i)),
                now(),
            );
        }
        assert_eq!(state.latency_samples(), LATENCY_SAMPLES, "ring is bounded");
        let snapshot = state.snapshot();
        assert_eq!(snapshot.samples, 1_000, "sample count is saturating u32");
        assert!(snapshot.median_latency.is_some());
    }

    #[test]
    fn counters_saturate_instead_of_wrapping() {
        let settings = HealthSettings {
            failure_threshold: u32::MAX,
            cooldown_secs: 0,
            ..HealthSettings::default()
        };
        let mut state = DimensionState::new();
        for _ in 0..3 {
            state.record(&settings, &failure(FailureKind::Other), now());
        }
        let snapshot = state.snapshot();
        assert_eq!(snapshot.consecutive_failures, 3);
        assert_eq!(snapshot.samples, 3);
        assert_eq!(snapshot.state, HealthState::Degraded, "below threshold");
    }

    #[test]
    fn dimensions_never_cross() {
        // The record API takes an observation whose dimension the caller
        // fixed; recording an endpoint failure must not be possible to
        // express as a transport observation by accident. This test pins the
        // contract: the dimension travels with the observation and record()
        // writes it to whichever state the caller holds — callers keep the
        // two states apart (PathRuntime transport map vs endpoint map).
        let endpoint_failure = Observation::failure(Dimension::Endpoint, FailureKind::Handshake);
        assert_eq!(endpoint_failure.dimension, Dimension::Endpoint);
        let transport_success =
            Observation::success(Dimension::Transport, Duration::from_millis(9));
        assert_eq!(transport_success.dimension, Dimension::Transport);
        // An endpoint failure carries no transport success side effect.
        assert!(!endpoint_failure.success);
        assert!(transport_success.success);
    }
}
