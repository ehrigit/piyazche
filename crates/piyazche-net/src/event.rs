//! Events emitted by the listener. They carry no destinations, client
//! addresses, host names, or payload, so the CLI can log them safely.
//!
//! Connections are identified only by a per-run number. Strategy and transport
//! names are fixed identifiers, and reasons are fixed words.

use std::io;
use std::time::Duration;

use crate::outbound::ConnectFailure;
use crate::strategy::segmentation::SkipReason;
use crate::strategy::StrategyId;

/// Why a client's handshake did not complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandshakeFailure {
    /// The client did not send SOCKS version 5.
    VersionMismatch,
    /// The client offered no method that this server accepts.
    NoAcceptableMethod,
    /// The request asked for a command other than CONNECT.
    UnsupportedCommand,
    /// The request used an address type this server does not support.
    UnsupportedAddressType,
    /// The request was syntactically invalid.
    Malformed,
    /// The client closed the connection before the handshake finished.
    Truncated,
    /// The handshake took longer than `handshake_timeout`.
    Timeout,
    /// Shutdown was requested during the handshake.
    Shutdown,
    /// A socket operation failed.
    IoError,
}

impl HandshakeFailure {
    /// Stable identifier for logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VersionMismatch => "version_mismatch",
            Self::NoAcceptableMethod => "no_acceptable_method",
            Self::UnsupportedCommand => "unsupported_command",
            Self::UnsupportedAddressType => "unsupported_address_type",
            Self::Malformed => "malformed_request",
            Self::Truncated => "truncated",
            Self::Timeout => "timeout",
            Self::Shutdown => "shutdown",
            Self::IoError => "io_error",
        }
    }
}

/// How a relayed connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// Both directions finished normally.
    Completed,
    /// No traffic for `idle_timeout`.
    IdleTimeout,
    /// Shutdown was requested while the connection was open.
    Shutdown,
    /// A socket operation failed.
    Error,
}

impl EndReason {
    /// Stable identifier for logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::IdleTimeout => "idle_timeout",
            Self::Shutdown => "shutdown",
            Self::Error => "error",
        }
    }
}

/// Totals for one relayed connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionSummary {
    /// Bytes forwarded from the client to the destination.
    pub bytes_up: u64,
    /// Bytes forwarded from the destination to the client.
    pub bytes_down: u64,
    pub duration: Duration,
    pub end: EndReason,
}

/// Totals for the whole listener run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServeSummary {
    /// Connections accepted and handed to a handler.
    pub accepted: u64,
    /// Connections closed immediately because the limit was reached.
    pub rejected: u64,
    /// Accepted connections that ended cleanly: completed relays, including
    /// idle timeout and shutdown, and handshakes cut short by shutdown.
    pub completed: u64,
    /// Accepted connections that failed: a handshake the client did not finish
    /// (other than by shutdown), a connect refused by coordination or the
    /// network, a relay socket error, or an internal panic. After `serve` returns, every accepted
    /// connection is counted exactly once, so `accepted == completed + failed`.
    pub failed: u64,
    /// Most connections open at the same time during the run.
    pub peak_active: u64,
    /// Connections where segmentation wrote the ClientHello.
    pub segmented_connections: u64,
    /// Application writes made by segmentation, in total. Not packet counts.
    pub segmented_writes: u64,
}

/// One thing that happened. `id` is a per-run counter, not an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// `accept` failed. The listener keeps running.
    AcceptFailed { kind: io::ErrorKind },
    /// A client connection was accepted.
    ConnectionOpened { id: u64 },
    /// A client connection was closed because `max_connections` was reached.
    ConnectionRejected { id: u64 },
    /// The client never completed the handshake, including the success reply.
    /// A handshake cut short by shutdown is reported with reason `Shutdown`, and
    /// counted as a clean end, not a failure.
    HandshakeFailed { id: u64, reason: HandshakeFailure },
    /// The destination was reached under this transport and relaying begins.
    ConnectionStarted { id: u64, transport: &'static str },
    /// A strategy ran on this connection's opening bytes.
    StrategyApplied {
        id: u64,
        strategy: StrategyId,
        /// Application writes made by the strategy.
        writes: u32,
    },
    /// A planned strategy did not run on this connection, and why.
    StrategySkipped {
        id: u64,
        strategy: StrategyId,
        reason: SkipReason,
    },
    /// The destination could not be reached, or coordination refused the
    /// connection. The client received a reply code.
    ConnectFailed { id: u64, reason: ConnectFailure },
    /// A connection finished, with totals and the reason it ended.
    ConnectionClosed { id: u64, summary: ConnectionSummary },
    /// A connection's handler panicked. The panic was caught, the connection
    /// was dropped, and the listener kept running. Counted as a failure.
    HandlerPanicked { id: u64 },
    /// The listener stopped accepting. Every connection thread has finished.
    Stopped { summary: ServeSummary },
}
