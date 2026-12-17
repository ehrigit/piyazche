//! Outbound connection engine.
//!
//! The engine accepts a [`Destination`] (inside a [`crate::coordination::ConnectionContext`])
//! and returns a connected TCP stream plus the plan it was opened under. It has
//! no knowledge of SOCKS5. Phase 3 carries connections directly over TCP. That
//! is a baseline, not a circumvention mechanism.

mod engine;
mod relay;

use std::net::IpAddr;

pub use engine::{ConnectFailure, Connected, OutboundEngine};
pub use relay::{relay, FirstFlightSpec, RelayOutcome};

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
