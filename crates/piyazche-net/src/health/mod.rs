//! Local checks, path health evaluation, and bounded probes.
//!
//! [`check_listener`] never contacts external hosts: it verifies that the
//! configured loopback listener can bind, then releases it immediately, and
//! `check` uses only that. [`engine`] holds the two-dimensional health
//! model (transport vs endpoint) and [`probe`] performs the real, bounded
//! probes that feed it under `run`. Path selection lives in
//! [`crate::selection`].

pub mod engine;
pub mod probe;

use std::io;
use std::net::{SocketAddr, TcpListener};

pub use engine::{
    Dimension, DimensionState, FailureKind, HealthSettings, HealthSnapshot, HealthState,
    Observation, LATENCY_SAMPLES,
};
pub use probe::{
    kind_of, EndpointTarget, ProbeOutcome, ProbeRequest, ProbeRunner, SystemProbeRunner,
};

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
