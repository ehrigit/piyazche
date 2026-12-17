//! Local networking foundation for piyazche (Phase 2).
//!
//! The data path is:
//!
//! ```text
//! applications -> inbound::Socks5Server (SOCKS5 parsing, handshake, relay)
//!              -> outbound::OutboundEngine (connect, timeouts)
//!              -> coordination::Coordination (decides how to connect)
//!              -> direct TCP
//! ```
//!
//! The inbound server and the outbound engine do not know about each other's
//! internals. The outbound engine takes a [`outbound::Destination`], never
//! SOCKS5 types. Phase 2 carries every connection directly over TCP. No
//! transport, traffic-shaping, or DPI-circumvention code exists in this crate.
//!
//! Only `std` is used. There is no `unsafe` code and no global mutable state.

pub mod coordination;
pub mod error;
pub mod event;
pub mod health;
pub mod inbound;
pub mod outbound;
pub mod shutdown;

pub use error::NetError;
pub use event::{ConnectionSummary, EndReason, Event, HandshakeFailure, ServeSummary};
pub use shutdown::Shutdown;

/// Implementation status of each networking component, for `status` and
/// `diagnostics`. Stated plainly so that nothing reads as more than it is.
pub const SUBSYSTEM_STATUS: &[(&str, &str)] = &[
    (
        "inbound.socks5",
        "implemented: RFC 1928 CONNECT over IPv4, IPv6, and domain names; no authentication; loopback only",
    ),
    (
        "outbound",
        "implemented: direct TCP only; no transports or traffic strategies",
    ),
    (
        "coordination",
        "minimal: direct plan only; enabled transports and strategies are refused",
    ),
    (
        "health",
        "local listener bind check only; no endpoint probing or path selection",
    ),
];
