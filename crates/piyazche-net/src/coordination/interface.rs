//! The coordination trait and its direct-only implementation.

use crate::outbound::Destination;

/// How one outbound connection is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Ordinary TCP connection from this host to the destination.
    Direct,
}

/// Why a connection cannot be planned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoordinationError {
    /// The requested behaviour exists in the design but not in this build.
    NotImplemented { feature: &'static str },
    /// Two requested behaviours cannot be combined.
    Conflict { reason: &'static str },
}

/// Decides how outbound connections are carried.
///
/// Implementations must be pure decisions: they do not open sockets. The
/// outbound engine performs the connection the plan describes.
pub trait Coordination: Send + Sync {
    /// Plans a connection to `destination`.
    fn plan(&self, destination: &Destination) -> Result<Plan, CoordinationError>;
}

/// The only coordination in Phase 2: every connection is direct TCP.
#[derive(Debug, Clone, Copy, Default)]
pub struct DirectOnly;

impl Coordination for DirectOnly {
    fn plan(&self, _destination: &Destination) -> Result<Plan, CoordinationError> {
        Ok(Plan::Direct)
    }
}
