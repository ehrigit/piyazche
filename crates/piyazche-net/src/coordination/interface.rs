//! Types shared by the coordinator, the outbound engine, and the inbound handler.

use crate::outbound::Destination;
use crate::strategy::segmentation::SegmentationSettings;
use crate::strategy::{Capability, StrategyId};

/// How a connection is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// Ordinary TCP from this host to the destination.
    Direct,
    /// In-process WebSocket-over-TLS tunnel: TCP to a configured `wss://`
    /// endpoint, TLS, an HTTP Upgrade to RFC 6455, then the stream carried
    /// as WebSocket binary frames.
    WebTunnel,
    /// Arti-backed Tor stream: a real Tor circuit stream established by
    /// the Arti client (only in `arti-transport` builds), bridged onto a
    /// local socket pair so the relay is unchanged.
    Arti,
}

impl Transport {
    /// Stable identifier for logs and status.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Direct => "direct_tcp",
            Self::WebTunnel => "webtunnel",
            Self::Arti => "arti",
        }
    }

    /// What this transport can provide to strategies.
    ///
    /// WebTunnel carries the first flight on the local socket exactly as
    /// Direct does, so segmentation still splits the opening writes; the
    /// tunnel wraps whatever reaches it in TLS records and WebSocket frames.
    /// Arti is identical from the relay's point of view: the first flight
    /// happens on the local pair before the bridge thread, so segmentation
    /// splits the opening writes the same way.
    pub const fn capabilities(self) -> &'static [Capability] {
        match self {
            Self::Direct | Self::WebTunnel | Self::Arti => &[
                Capability::ClientHelloAccess,
                Capability::StreamWriteControl,
            ],
        }
    }
}

/// Information about one connection, given to the coordinator.
///
/// It is held in memory only. Nothing built from it is logged except what the
/// events module allows, which never includes the destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionContext {
    /// Per-run connection number.
    pub id: u64,
    pub destination: Destination,
}

/// What to do for one connection, decided before any socket is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionPlan {
    pub transport: Transport,
    /// Segmentation of the opening bytes, when that strategy is planned.
    pub first_flight: Option<SegmentationSettings>,
}

/// What a planning problem concerns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    /// A transport, named by its configuration path.
    Transport(&'static str),
    /// A traffic-handling strategy.
    Strategy(StrategyId),
    /// A registered path, named by its stable id (`direct`, `webtunnel`).
    /// Used by runtime selection refusals, which concern path state rather
    /// than a configuration section.
    Path(&'static str),
}

/// The kind of planning problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueKind {
    /// The module cannot run in this build, or the path lacks a capability.
    Unsupported,
    /// Two requested strategies cannot be combined safely.
    Conflict,
    /// A parameter is outside its allowed range, or two configured modules
    /// combine into a plan this build refuses.
    InvalidParameters,
}

impl IssueKind {
    /// Stable identifier for logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unsupported => "unsupported",
            Self::Conflict => "conflict",
            Self::InvalidParameters => "invalid_parameters",
        }
    }
}

/// One problem found while planning. Reasons are fixed text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Issue {
    pub subject: Subject,
    pub kind: IssueKind,
    pub reason: &'static str,
}

/// Fixed text for an out-of-range strategy parameter.
pub const INVALID_PARAMETERS: &str =
    "a parameter is outside its allowed range; the strategy was not planned";

/// How a path is chosen for a connection.
///
/// The configuration crate owns the user-facing enum; this is the
/// networking-side mirror, the same pattern as
/// [`super::UnsupportedPolicy`](super::UnsupportedPolicy).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionMode {
    /// Use only the configured preferred path; never substitute.
    Manual,
    /// Prefer the configured path; use an eligible alternative only under
    /// the fallback rules.
    Prefer,
    /// Choose among eligible registered paths by measured health.
    Auto,
}

impl SelectionMode {
    /// Stable identifier for logs and status.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Manual => "manual",
            Self::Prefer => "prefer",
        }
    }
}

/// The bounded-fallback rule carried by a plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FallbackRule {
    /// Whether fallback to an eligible alternative path is permitted.
    pub enabled: bool,
    /// Most extra connection attempts after the first failure. Meaningful
    /// only when `enabled`.
    pub max_attempts: u32,
    /// Delay between fallback attempts. Also the anti-storm window: a path
    /// whose most recent observation is a failure within twice this window
    /// is demoted out of the candidate set while fallback is permitted.
    pub backoff: std::time::Duration,
}

impl Default for FallbackRule {
    fn default() -> Self {
        Self {
            enabled: true,
            max_attempts: 2,
            backoff: std::time::Duration::from_millis(250),
        }
    }
}

impl FallbackRule {
    /// A rule with fallback switched off.
    pub const fn disabled() -> Self {
        Self {
            enabled: false,
            max_attempts: 0,
            backoff: std::time::Duration::ZERO,
        }
    }

    /// Short description for status lines.
    pub fn describe(&self) -> String {
        if !self.enabled {
            "disabled by configuration".to_string()
        } else {
            format!("bounded to {} extra attempt(s)", self.max_attempts)
        }
    }
}

/// Why a connection or configuration cannot be planned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoordinationError {
    /// The plan was refused. Every problem found is listed.
    Rejected(Vec<Issue>),
}

/// Decides how each connection is carried.
///
/// Implementations are pure decisions: they open no sockets. The outbound
/// engine performs the connection that the returned plan describes.
pub trait Coordination: Send + Sync {
    /// Plans one connection.
    fn plan(&self, context: &ConnectionContext) -> Result<ConnectionPlan, CoordinationError>;
}
