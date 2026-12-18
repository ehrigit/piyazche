//! Bounded in-memory registry of the outbound paths this build can use.
//!
//! A path is one way of carrying a connection: direct TCP, or the in-process
//! webtunnel bridge. The registry is the single source of truth for which
//! paths exist, whether they are enabled, what they can provide, and their
//! current health view. It never stores destinations, URLs, credentials, or
//! bridge strings — only path identity, capabilities, and observations
//! expressed as kinds and durations.
//!
//! The registry is bounded: [`PathRegistry::with_capacity`] fixes the maximum
//! number of distinct paths, registration past the limit fails with
//! [`RegistryError::Full`], and a duplicate id fails with
//! [`RegistryError::Duplicate`]. Removing a path makes it immediately absent
//! from lookups, so stale state cannot keep it selectable.

use std::collections::HashMap;
use std::time::Instant;

use crate::coordination::Transport;
use crate::health::engine::{
    record as apply_observation, DimensionState, HealthSettings, HealthSnapshot, Observation,
};

/// Largest number of distinct paths the standard registry holds.
///
/// This build registers direct TCP, webtunnel, and (only in
/// `arti-transport` builds with Arti enabled) the Arti Tor path, so the
/// real count is at most three; the larger bound keeps future capacity
/// explicit and testable without ever growing unbounded.
pub const MAX_PATHS: usize = 8;

/// Identity of a registered path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PathId {
    /// Ordinary TCP from this host to the destination.
    Direct,
    /// The in-process WebSocket-over-TLS bridge.
    WebTunnel,
    /// Arti-backed Tor streams. Registered only when the transport is
    /// compiled in (`arti-transport`) and enabled in configuration —
    /// a build without Arti compiled in never registers this path, so
    /// it can never be selected.
    Arti,
}

impl PathId {
    /// Stable identifier for logs, status, and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::WebTunnel => "webtunnel",
            Self::Arti => "arti",
        }
    }

    /// The transport this path uses to carry connections.
    pub const fn transport(self) -> Transport {
        match self {
            Self::Direct => Transport::Direct,
            Self::WebTunnel => Transport::WebTunnel,
            Self::Arti => Transport::Arti,
        }
    }

    /// Every path this build knows, in deterministic selection order.
    ///
    /// Direct is listed first, so equal-health ties resolve to the baseline
    /// transport and selection stays deterministic across runs.
    pub const ORDER: [PathId; 3] = [PathId::Direct, PathId::WebTunnel, PathId::Arti];
}

/// Why a registry operation failed. No path contents are included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistryError {
    /// The registry already holds [`MAX_PATHS`] (or its configured capacity)
    /// distinct paths.
    Full,
    /// A path with this id is already registered. Re-registration requires
    /// removing the existing path first; there is no implicit overwrite.
    Duplicate,
    /// No path with this id is registered.
    NotFound,
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Full => "path registry is at capacity",
            Self::Duplicate => "path is already registered",
            Self::NotFound => "path is not registered",
        })
    }
}

/// One registered path: identity, configuration-facing state, and the
/// current health view. Diagnostic-facing by construction — it holds no
/// hosts, URLs, or secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathRecord {
    id: PathId,
    transport: Transport,
    enabled: bool,
    /// The live transport-dimension state. The registry is the single
    /// authority for path state; health observations are written here.
    health: DimensionState,
    /// The live endpoint-dimension state: destinations reachable through
    /// this path. Kept strictly separate from transport health — a
    /// refused destination does not mean a broken path.
    endpoint: DimensionState,
    last_success: Option<Instant>,
    last_failure: Option<Instant>,
}

impl PathRecord {
    /// Creates a registered-path record in its initial state: enabled, with
    /// no health evidence yet.
    pub fn new(id: PathId) -> Self {
        Self {
            id,
            transport: id.transport(),
            enabled: true,
            health: DimensionState::new(),
            endpoint: DimensionState::new(),
            last_success: None,
            last_failure: None,
        }
    }

    /// The path identity.
    pub const fn id(&self) -> PathId {
        self.id
    }

    /// The transport that carries this path's connections.
    pub const fn transport(&self) -> Transport {
        self.transport
    }

    /// Whether the path is administratively enabled. A disabled path is
    /// never eligible for selection.
    pub const fn enabled(&self) -> bool {
        self.enabled
    }

    /// Capabilities the path's transport provides to strategies.
    pub const fn capabilities(&self) -> &'static [crate::strategy::Capability] {
        self.transport.capabilities()
    }

    /// Current transport-level health view.
    pub fn health(&self) -> HealthSnapshot {
        self.health.snapshot()
    }

    /// Current endpoint-level health view: can destinations be reached
    /// through this path?
    pub fn endpoint_health(&self) -> HealthSnapshot {
        self.endpoint.snapshot()
    }

    /// Time of the last successful observation recorded for this path.
    pub const fn last_success(&self) -> Option<Instant> {
        self.last_success
    }

    /// Time of the last failed observation recorded for this path.
    pub const fn last_failure(&self) -> Option<Instant> {
        self.last_failure
    }
}

/// Registry state held behind one lock. Operations are short and purely
/// in-memory; no network I/O ever happens while this is borrowed.
#[derive(Debug)]
struct RegistryState {
    capacity: usize,
    paths: HashMap<PathId, PathRecord>,
}

/// A bounded, in-memory registry of outbound paths.
///
/// Safe under the project's concurrency model: every method takes the
/// internal lock for the duration of one map operation only.
#[derive(Debug)]
pub struct PathRegistry {
    state: std::sync::Mutex<RegistryState>,
}

impl PathRegistry {
    /// Creates a registry that holds at most `capacity` distinct paths.
    /// Capacity 0 is raised to 1 so a registry is always usable.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            state: std::sync::Mutex::new(RegistryState {
                capacity: capacity.max(1),
                paths: HashMap::new(),
            }),
        }
    }

    /// The standard registry for this build: room for [`MAX_PATHS`] paths.
    pub fn standard() -> Self {
        Self::with_capacity(MAX_PATHS)
    }

    /// Registers a path. Fails with [`RegistryError::Duplicate`] when the
    /// id exists (no implicit overwrite) and [`RegistryError::Full`] when
    /// the capacity would be exceeded. A failed registration changes
    /// nothing.
    pub fn register(&self, record: PathRecord) -> Result<(), RegistryError> {
        let mut state = self.lock();
        if state.paths.contains_key(&record.id) {
            return Err(RegistryError::Duplicate);
        }
        if state.paths.len() >= state.capacity {
            return Err(RegistryError::Full);
        }
        state.paths.insert(record.id, record);
        Ok(())
    }

    /// Removes a path. Returns `true` when a path was removed. A removed
    /// path is immediately absent from [`get`](Self::get) and
    /// [`list`](Self::list), so it can never be selected through stale
    /// state. Re-registration after removal succeeds.
    pub fn remove(&self, id: PathId) -> bool {
        self.lock().paths.remove(&id).is_some()
    }

    /// Enables or disables a path without removing it. Returns `false`
    /// when the path is not registered. A disabled path is never eligible
    /// for selection.
    pub fn set_enabled(&self, id: PathId, enabled: bool) -> bool {
        match self.lock().paths.get_mut(&id) {
            Some(record) => {
                record.enabled = enabled;
                true
            }
            None => false,
        }
    }

    /// Looks up one path by id.
    pub fn get(&self, id: PathId) -> Option<PathRecord> {
        self.lock().paths.get(&id).cloned()
    }

    /// All registered paths in deterministic [`PathId::ORDER`] order.
    pub fn list(&self) -> Vec<PathRecord> {
        let state = self.lock();
        let mut records: Vec<PathRecord> = PathId::ORDER
            .iter()
            .filter_map(|id| state.paths.get(id).cloned())
            .collect();
        records.sort_by_key(|record| record.id);
        records
    }

    /// Number of registered paths.
    pub fn len(&self) -> usize {
        self.lock().paths.len()
    }

    /// Whether no paths are registered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Applies one transport-level observation to the registered path at
    /// `at`, updating the health state and last-observation times. Returns
    /// `false` when the path is not registered. Network I/O never happens
    /// under the registry lock: the observation arrives already classified.
    pub fn record_transport(
        &self,
        id: PathId,
        settings: &HealthSettings,
        observation: &Observation,
        at: Instant,
    ) -> bool {
        let mut state = self.lock();
        match state.paths.get_mut(&id) {
            Some(record) => {
                let success = observation.success;
                apply_observation(settings, &mut record.health, observation, at);
                if success {
                    record.last_success = Some(at);
                } else {
                    record.last_failure = Some(at);
                }
                true
            }
            None => false,
        }
    }

    /// Records an endpoint-dimension observation: a destination was or
    /// was not reachable through this path. Transport health is untouched.
    pub fn record_endpoint(
        &self,
        id: PathId,
        settings: &HealthSettings,
        observation: &Observation,
        at: Instant,
    ) -> bool {
        let mut state = self.lock();
        match state.paths.get_mut(&id) {
            Some(record) => {
                let success = observation.success;
                apply_observation(settings, &mut record.endpoint, observation, at);
                if success {
                    record.last_success = Some(at);
                } else {
                    record.last_failure = Some(at);
                }
                true
            }
            None => false,
        }
    }

    /// Deterministically expires cooldowns for every registered path at
    /// `now`, on both dimensions. Eligibility is restored when a cooldown
    /// passes; health state itself changes only through new observations.
    pub fn refresh_cooldowns(&self, now: Instant) {
        let mut state = self.lock();
        for record in state.paths.values_mut() {
            record.health.refresh_cooldown(now);
            record.endpoint.refresh_cooldown(now);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RegistryState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::health::engine::HealthState;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn register_and_lookup_round_trip() {
        let registry = PathRegistry::standard();
        assert!(registry.is_empty());
        registry.register(PathRecord::new(PathId::Direct)).unwrap();
        let record = registry.get(PathId::Direct).expect("registered");
        assert_eq!(record.id(), PathId::Direct);
        assert_eq!(record.transport(), Transport::Direct);
        assert!(record.enabled());
        assert_eq!(record.health().state, HealthState::Unknown);
        assert!(record.last_success().is_none());
        assert!(record.last_failure().is_none());
        assert_eq!(registry.len(), 1);
        assert_eq!(registry.list().len(), 1);
    }

    #[test]
    fn duplicate_registration_is_refused_without_overwriting() {
        let registry = PathRegistry::standard();
        registry.register(PathRecord::new(PathId::Direct)).unwrap();
        let mut disabled = PathRecord::new(PathId::Direct);
        disabled.enabled = false;
        assert_eq!(registry.register(disabled), Err(RegistryError::Duplicate));
        // The original record is untouched: no implicit overwrite.
        assert!(registry.get(PathId::Direct).unwrap().enabled());
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn registration_past_capacity_fails_predictably() {
        let registry = PathRegistry::with_capacity(1);
        registry.register(PathRecord::new(PathId::Direct)).unwrap();
        assert_eq!(
            registry.register(PathRecord::new(PathId::WebTunnel)),
            Err(RegistryError::Full)
        );
        // A failed registration changes nothing.
        assert_eq!(registry.len(), 1);
        assert!(registry.get(PathId::WebTunnel).is_none());
    }

    #[test]
    fn remove_makes_the_path_immediately_unavailable_and_frees_the_slot() {
        let registry = PathRegistry::with_capacity(1);
        registry.register(PathRecord::new(PathId::Direct)).unwrap();
        assert!(registry.remove(PathId::Direct));
        assert!(registry.get(PathId::Direct).is_none());
        assert!(!registry.remove(PathId::Direct), "removing twice is false");
        // The slot is reusable: stale state cannot pin capacity.
        registry
            .register(PathRecord::new(PathId::WebTunnel))
            .unwrap();
        assert!(registry.get(PathId::WebTunnel).is_some());
    }

    #[test]
    fn disabling_a_path_keeps_it_registered_but_marks_it_disabled() {
        let registry = PathRegistry::standard();
        registry.register(PathRecord::new(PathId::Direct)).unwrap();
        assert!(registry.set_enabled(PathId::Direct, false));
        let record = registry.get(PathId::Direct).unwrap();
        assert!(!record.enabled());
        assert!(registry.set_enabled(PathId::Direct, true));
        assert!(registry.get(PathId::Direct).unwrap().enabled());
        assert!(!registry.set_enabled(PathId::WebTunnel, true));
    }

    #[test]
    fn list_returns_paths_in_deterministic_order() {
        let registry = PathRegistry::standard();
        registry
            .register(PathRecord::new(PathId::WebTunnel))
            .unwrap();
        registry.register(PathRecord::new(PathId::Direct)).unwrap();
        let ids: Vec<PathId> = registry.list().iter().map(|r| r.id()).collect();
        assert_eq!(ids, vec![PathId::Direct, PathId::WebTunnel]);
    }

    #[test]
    fn concurrent_registrations_and_reads_stay_consistent() {
        let registry = Arc::new(PathRegistry::standard());
        let mut handles = Vec::new();
        for _ in 0..8 {
            let registry = Arc::clone(&registry);
            handles.push(thread::spawn(move || {
                for _ in 0..100 {
                    // Direct may already exist; duplicates are expected and
                    // must never corrupt the map.
                    let _ = registry.register(PathRecord::new(PathId::Direct));
                    let _ = registry.register(PathRecord::new(PathId::WebTunnel));
                    let _ = registry.list();
                    let _ = registry.len();
                }
            }));
        }
        for handle in handles {
            handle.join().expect("registry thread panicked");
        }
        assert_eq!(registry.len(), 2, "exactly the two known paths survive");
        assert!(registry.get(PathId::Direct).is_some());
        assert!(registry.get(PathId::WebTunnel).is_some());
    }

    #[test]
    fn arti_path_identity_is_stable_and_orders_last() {
        assert_eq!(PathId::Arti.as_str(), "arti");
        assert_eq!(PathId::Arti.transport(), Transport::Arti);
        // Deterministic order: direct first, arti last, so equal-health
        // ties keep resolving to the baseline transports.
        assert_eq!(
            PathId::ORDER,
            [PathId::Direct, PathId::WebTunnel, PathId::Arti]
        );
        let record = PathRecord::new(PathId::Arti);
        assert_eq!(record.id(), PathId::Arti);
        assert_eq!(record.transport(), Transport::Arti);
        assert_eq!(record.health().state, HealthState::Unknown);
    }

    #[test]
    fn records_carry_no_configured_destinations() {
        // PathRecord fields are identity, transport, enabled, health
        // snapshot, and observation times — compile-time guarantee: adding a
        // host/url field would require editing this struct, which the
        // privacy tests inspect via Debug output.
        let record = PathRecord::new(PathId::WebTunnel);
        let debug = format!("{record:?}");
        assert!(!debug.contains("wss://"));
        assert!(!debug.contains("host"));
        assert!(!debug.contains("192.0.2"));
    }
}
