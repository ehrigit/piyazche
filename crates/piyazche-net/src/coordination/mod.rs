//! Coordination between connections, transports, and traffic strategies.
//!
//! The coordinator validates the enabled modules once, before any listener
//! binds, and produces an [`ExecutionPlan`]. For each connection it returns a
//! [`ConnectionPlan`]: the transport and the strategy steps to apply. Transport
//! selection and traffic strategies are separate concepts, and both are checked
//! here.
//!
//! Two transports exist in this build: direct TCP (the default) and the
//! webtunnel bridge, which configuration must select explicitly with
//! `selection.preferred = "webtunnel"`. A transport that is enabled but not
//! selected, or not implemented at all, refuses the plan; nothing ever falls
//! back to direct TCP silently. One strategy (segmentation) runs; SNI and
//! padding are refused, or dropped under the degrade policy, and reported
//! either way.

mod interface;
mod plan;

pub use interface::{
    ConnectionContext, ConnectionPlan, Coordination, CoordinationError, Issue, IssueKind, Subject,
    Transport, INVALID_PARAMETERS,
};
pub use plan::{
    invalid_parameters, CoordinationSettings, ExecutionPlan, Fallback, StrategyRequest,
    StrategyState, UnsupportedPolicy, CONFLICTS, MISSING_CAPABILITY, TRANSPORT_NOT_IMPLEMENTED,
    TRANSPORT_NOT_SELECTED, WEBTUNNEL_PATH, WEBTUNNEL_PREFERRED,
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
