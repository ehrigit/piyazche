//! Local SOCKS5 inbound server.
//!
//! Only CONNECT is implemented, with no authentication. The listener binds to
//! loopback addresses only. Connections are handed to the outbound engine as a
//! [`crate::outbound::Destination`].

mod handler;
mod server;
pub mod socks5;

pub use server::{ServerConfig, Socks5Server};
