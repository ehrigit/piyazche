//! Coordination between connections, transports, and traffic strategies.
//!
//! The coordinator validates the enabled modules once, before any listener
//! binds, and produces an [`ExecutionPlan`]. For each connection it returns a
//! [`ConnectionPlan`]: the transport and the strategy steps to apply. Transport
//! selection and traffic strategies are separate concepts, and both are checked
//! here.
//!
//! Two transports exist in this build: direct TCP (the default) and the
//! webtunnel bridge. The plan's initial transport follows `selection.mode`:
//! `manual` and `prefer` pin `selection.preferred`, `auto` starts on direct
//! TCP and lets the runtime path selector choose per connection with a
//! stated reason. A transport this build does not implement refuses the
//! plan; nothing is ever substituted silently. One strategy (segmentation)
//! runs; SNI and padding are refused, or dropped under the degrade policy,
//! and reported either way.

mod interface;
mod plan;

pub use interface::{
    ConnectionContext, ConnectionPlan, Coordination, CoordinationError, FallbackRule, Issue,
    IssueKind, SelectionMode, Subject, Transport, INVALID_PARAMETERS,
};
pub use plan::{
    invalid_parameters, CoordinationSettings, ExecutionPlan, Fallback, StrategyRequest,
    StrategyState, UnsupportedPolicy, CONFLICTS, MISSING_CAPABILITY, PREFERRED_REQUIRED,
    TRANSPORT_NOT_IMPLEMENTED, WEBTUNNEL_PATH, WEBTUNNEL_PREFERRED,
};

/// The coordinator used by the listener: a validated plan, shared by every
/// connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coordinator {
    plan: ExecutionPlan,
}

impl Coordinator {
    /// Wraps a validated plan.
    pub fn new(plan: ExecutionPlan) -> Self {
        Self { plan }
    }

    /// The plan this coordinator enforces.
    pub fn execution_plan(&self) -> &ExecutionPlan {
        &self.plan
    }
}

impl Coordination for Coordinator {
    fn plan(&self, _context: &ConnectionContext) -> Result<ConnectionPlan, CoordinationError> {
        Ok(self.plan.connection_plan())
    }
}
