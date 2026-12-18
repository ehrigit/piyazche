//! Outbound connection engine.
//!
//! The engine accepts a [`Destination`] (inside a [`crate::coordination::ConnectionContext`])
//! and returns a connected TCP stream plus the plan it was opened under. It has
//! no knowledge of SOCKS5. Three transports exist: direct TCP (a baseline, not
//! a circumvention mechanism), the [`webtunnel`] bridge, and — only in
//! `arti-transport` builds — the [`arti`] backend, each of which the
//! coordinator must select explicitly.

#[cfg(feature = "arti-transport")]
pub mod arti;
pub(crate) mod engine;
mod relay;
pub mod webtunnel;

use std::net::IpAddr;

#[cfg(feature = "arti-transport")]
pub use arti::{
    ArtiBackend, ArtiBackendError, ArtiFailureKind, ArtiPtTransport, ArtiPtTransportKind,
    ArtiSettings, ArtiState,
};
pub use engine::{ConnectFailure, Connected, ConnectionObserver, OutboundEngine, RetryPolicy};
pub use relay::{relay, FirstFlightSpec, RelayOutcome};
pub use webtunnel::{WebTunnelError, WebTunnelSettings};

/// Where a connection should go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    pub host: Host,
    /// Non-zero TCP port.
    pub port: u16,
}

/// A destination host, either a literal IP address or a DNS name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    Ip(IpAddr),
    Domain(String),
}
