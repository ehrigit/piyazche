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
}

impl Transport {
    /// Stable identifier for logs and status.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Direct => "direct_tcp",
            Self::WebTunnel => "webtunnel",
        }
    }

    /// What this transport can provide to strategies.
    ///
    /// WebTunnel carries the first flight on the local socket exactly as
    /// Direct does, so segmentation still splits the opening writes; the
    /// tunnel wraps whatever reaches it in TLS records and WebSocket frames.
    pub const fn capabilities(self) -> &'static [Capability] {
        match self {
            Self::Direct | Self::WebTunnel => &[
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
