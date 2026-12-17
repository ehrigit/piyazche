//! Coordination between outbound connections, transports, and strategies.
//!
//! Phase 2 defines the extension point only. The one implementation,
//! [`DirectOnly`], plans every connection as a direct TCP connection. Enabled
//! transports and strategies are not planned. They are refused with an explicit
//! [`CoordinationError::NotImplemented`], never silently ignored or simulated.
//!
//! Planned later, behind this interface: capability requirements per module,
//! compatibility checks between modules, execution order, conflict reports,
//! and fallback decisions when a path fails.

mod interface;

pub use interface::{Coordination, CoordinationError, DirectOnly, Plan};

/// Refuses to continue when any module outside the direct path is enabled.
///
/// `enabled_modules` holds configuration paths such as
/// `transports.webtunnel`. The first one is named in the error. Nothing is
/// started either way.
pub fn ensure_direct_only(enabled_modules: &[&'static str]) -> Result<(), CoordinationError> {
    match enabled_modules.first() {
        None => Ok(()),
        Some(&feature) => Err(CoordinationError::NotImplemented { feature }),
    }
}
