//! Outbound connection engine.
//!
//! The engine accepts a [`Destination`] and returns a connected TCP stream. It
//! has no knowledge of SOCKS5. Phase 2 carries connections directly over TCP,
//! which is a baseline for testing and not a circumvention mechanism.

mod engine;
mod relay;

use std::net::IpAddr;

pub use engine::{ConnectFailure, OutboundEngine};
pub use relay::{relay, RelayOutcome};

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
