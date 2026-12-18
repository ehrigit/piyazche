//! Outbound connection engine.
//!
//! The engine accepts a [`Destination`] (inside a [`crate::coordination::ConnectionContext`])
//! and returns a connected TCP stream plus the plan it was opened under. It has
//! no knowledge of SOCKS5. Two transports exist: direct TCP (a baseline, not
//! a circumvention mechanism) and the [`webtunnel`] bridge, which the
//! coordinator must select explicitly.

pub(crate) mod engine;
mod relay;
pub mod webtunnel;

use std::net::IpAddr;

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
