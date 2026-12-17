//! Coordination between connections, transports, and traffic strategies.
//!
//! The coordinator validates the enabled modules once, before any listener
//! binds, and produces an [`ExecutionPlan`]. For each connection it returns a
//! [`ConnectionPlan`]: the transport and the strategy steps to apply. Transport
//! selection and traffic strategies are separate concepts, and both are checked
//! here.
//!
//! Phase 3 implements one transport (direct TCP) and one strategy
//! (segmentation). Enabled transports are always refused. SNI and padding are
//! refused, or dropped under the degrade policy, and reported either way.

mod interface;
mod plan;

pub use interface::{
    ConnectionContext, ConnectionPlan, Coordination, CoordinationError, Issue, IssueKind,
    Subject, Transport, INVALID_PARAMETERS,
};
pub use plan::{
    invalid_parameters, CoordinationSettings, ExecutionPlan, Fallback, StrategyRequest,
    StrategyState, UnsupportedPolicy, CONFLICTS, MISSING_CAPABILITY, TRANSPORT_NOT_IMPLEMENTED,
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

/// The baseline coordinator: direct TCP and no strategies. It is what a
/// configuration with every module disabled produces.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirectOnly;

impl Coordination for DirectOnly {
    fn plan(&self, _context: &ConnectionContext) -> Result<ConnectionPlan, CoordinationError> {
        Ok(ExecutionPlan::direct_only().connection_plan())
    }
}
