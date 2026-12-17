//! Basic local checks for the `check` command.
//!
//! These checks never contact external hosts. They verify that the configured
//! loopback listener can bind, then release it immediately. Endpoint probing,
//! health scoring, and path selection are not implemented.

use std::io;
use std::net::{SocketAddr, TcpListener};

/// Result of a local listener bind check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListenerCheck {
    /// The address could be bound. The probe socket has been closed.
    Available { addr: SocketAddr },
    /// The address could not be bound. Only the error kind is kept.
    BindFailed {
        addr: SocketAddr,
        kind: io::ErrorKind,
    },
}

/// Checks whether `addr` can be bound, then releases it.
///
/// There is a short race: another program may take the port between this
/// check and a later `run`. `run` reports its own bind error if that happens.
pub fn check_listener(addr: SocketAddr) -> ListenerCheck {
    match TcpListener::bind(addr) {
        Ok(listener) => {
            let bound = listener.local_addr().unwrap_or(addr);
            drop(listener);
            ListenerCheck::Available { addr: bound }
        }
        Err(error) => ListenerCheck::BindFailed {
            addr,
            kind: error.kind(),
        },
    }
}
