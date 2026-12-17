//! Cooperative shutdown flag shared by the listener and its connection threads.
//!
//! Everything that blocks does so with a short timeout and checks the flag, so
//! a request is noticed within one poll interval. No signal handling is done
//! here: the caller decides when to request shutdown.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// A clonable, thread-safe shutdown request.
#[derive(Debug, Clone, Default)]
pub struct Shutdown(Arc<AtomicBool>);

impl Shutdown {
    /// Creates a flag that has not been requested.
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests shutdown. Idempotent.
    pub fn request(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// Whether shutdown has been requested.
    pub fn is_requested(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}
