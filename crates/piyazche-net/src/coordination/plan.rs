//! Builds the execution plan from the enabled modules.
//!
//! The rules, in order:
//!
//! 1. A transport this build does not implement (snowflake) is always
//!    refused, under either policy. WebTunnel, when enabled, joins the
//!    selection pool: `manual` and `prefer` pin it only when
//!    `selection.preferred` names it, `auto` considers it per connection
//!    through the runtime selector, and the plan's initial transport under
//!    `auto` is the deterministic default (direct TCP). Nothing is ever
//!    substituted silently: every runtime decision carries a reason.
//! 2. Each requested strategy must be runnable on the path: its required
//!    capabilities must be provided by the transport, and it must have a
//!    runtime implementation.
//! 3. Conflicting pairs are checked (see [`CONFLICTS`]).
//! 4. Under [`UnsupportedPolicy::Reject`], any problem refuses the whole plan.
//!    Under [`UnsupportedPolicy::Degrade`], unsupported strategies and the later
//!    member of each conflicting pair are dropped, and each drop is recorded.
//! 5. The strategies that remain run in [`StrategyId::ORDER`].
//!
//! The plan is built once, before any listener binds. A plan that is refused
//! means nothing starts.

use super::interface::{
    ConnectionPlan, FallbackRule, Issue, IssueKind, SelectionMode, Subject, Transport,
    INVALID_PARAMETERS,
};
use crate::strategy::segmentation::SegmentationSettings;
use crate::strategy::{catalog, Descriptor, StrategyId, Support};

/// Fixed text for a transport that is enabled in configuration but has no
/// implementation in this build.
pub const TRANSPORT_NOT_IMPLEMENTED: &str =
    "transports are not implemented in this build; an enabled transport is refused, never started or simulated";
/// Fixed text when `manual` or `prefer` is configured without a preferred
/// path. Configuration validation refuses this first; the plan refuses it
/// again as defence in depth.
pub const PREFERRED_REQUIRED: &str = "mode `manual` or `prefer` requires selection.preferred";
/// The configuration path of the webtunnel transport.
pub const WEBTUNNEL_PATH: &str = "transports.webtunnel";
/// The `selection.preferred` value that selects the webtunnel transport.
pub const WEBTUNNEL_PREFERRED: &str = "webtunnel";
/// The configuration path of the Arti transport.
pub const ARTI_PATH: &str = "transports.arti";
/// The `selection.preferred` value that selects the Arti transport.
pub const ARTI_PREFERRED: &str = "arti";
/// Whether this build contains the Arti backend at all. An enabled Arti
/// transport in a build without it is refused under either policy, never
/// silently substituted (the same rule as any unimplemented transport).
pub const ARTI_COMPILED_IN: bool = cfg!(feature = "arti-transport");
/// Fixed text for a strategy that needs a capability the path lacks.
pub const MISSING_CAPABILITY: &str =
    "the transport does not provide a capability this strategy requires";
/// Fixed text for a strategy id this build does not know.
const UNKNOWN_STRATEGY: &str = "this build does not know this strategy";

/// Pairs of strategies that must not run together, with the reason. The first
/// member acts first. When such a pair is degraded, the second member is dropped.
pub const CONFLICTS: &[(StrategyId, StrategyId, &str)] = &[
    (
        StrategyId::Sni,
        StrategyId::Segmentation,
        "SNI rewriting and segmentation both change the ClientHello, and their order cannot be guaranteed without a TLS hook",
    ),
    (
        StrategyId::Sni,
        StrategyId::Padding,
        "padding must not alter the TLS framing that SNI rewriting depends on",
    ),
];

/// What to do when a requested strategy cannot run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsupportedPolicy {
    /// Refuse the whole plan. Nothing starts.
    Reject,
    /// Continue with a reduced plan. Each dropped strategy is reported.
    Degrade,
}

impl UnsupportedPolicy {
    /// Stable identifier for logs and status.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reject => "reject",
            Self::Degrade => "degrade",
        }
    }
}

/// A strategy the user asked for, with its validated parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrategyRequest {
    Sni,
    Segmentation(SegmentationSettings),
    Padding,
}

impl StrategyRequest {
    /// Which strategy this request is for.
    pub const fn id(self) -> StrategyId {
        match self {
            Self::Sni => StrategyId::Sni,
            Self::Segmentation(_) => StrategyId::Segmentation,
            Self::Padding => StrategyId::Padding,
        }
    }
}

/// Everything the coordinator needs, taken from configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoordinationSettings {
    /// Configuration paths of enabled transports, such as `transports.webtunnel`.
    pub enabled_transports: Vec<&'static str>,
    /// `selection.preferred` from configuration: an endpoint id, `direct`,
    /// or the name of a transport. `None` under mode `auto`.
    pub preferred: Option<String>,
    /// Enabled strategies, in any order.
    pub strategies: Vec<StrategyRequest>,
    pub policy: UnsupportedPolicy,
    /// `selection.mode`: how the runtime selector picks per connection.
    pub mode: SelectionMode,
    /// `selection.fallback` rules for bounded switching between paths.
    pub fallback: FallbackRule,
}

/// Fallback decisions, stated explicitly in every plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fallback {
    /// There is no other registered path in this build.
    NoAlternative,
    /// Another path exists but fallback is not permitted (manual mode, or
    /// `fallback_enabled = false`).
    Disabled,
    /// Another path exists and may be tried, bounded to this many extra
    /// connection attempts per connection.
    Bounded(u32),
}

impl Fallback {
    /// Description for status lines and plan output.
    pub fn describe(self) -> String {
        match self {
            Self::NoAlternative => "none (no alternative transport in this build)".to_string(),
            Self::Disabled => "disabled by configuration".to_string(),
            Self::Bounded(attempts) => format!("bounded to {attempts} extra attempt(s)"),
        }
    }
}

/// The outcome for one requested strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrategyState<'a> {
    /// Not requested by configuration.
    NotRequested,
    /// Runs on every eligible connection.
    Applied,
    /// Dropped under the degrade policy, for this reason.
    Dropped(&'a Issue),
}

/// A validated plan. Built once; used for every connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionPlan {
    transport: Transport,
    policy: UnsupportedPolicy,
    requested: Vec<StrategyId>,
    applied: Vec<StrategyId>,
    dropped: Vec<Issue>,
    segmentation: Option<SegmentationSettings>,
    fallback: Fallback,
}

impl ExecutionPlan {
    /// Builds a plan from the real strategy catalog after selecting the
    /// transport configuration asks for.
    pub fn build(settings: &CoordinationSettings) -> Result<Self, Vec<Issue>> {
        let transport = select_transport(settings)?;
        build_with(settings, &catalog(), transport)
    }

    /// The baseline plan: direct TCP and no strategies.
    pub fn direct_only() -> Self {
        Self {
            transport: Transport::Direct,
            policy: UnsupportedPolicy::Reject,
            requested: Vec::new(),
            applied: Vec::new(),
            dropped: Vec::new(),
            segmentation: None,
            fallback: Fallback::NoAlternative,
        }
    }

    /// The transport every connection uses.
    pub fn transport(&self) -> Transport {
        self.transport
    }

    /// The policy this plan was built under.
    pub fn policy(&self) -> UnsupportedPolicy {
        self.policy
    }

    /// Strategies requested by configuration, in execution order.
    pub fn requested(&self) -> &[StrategyId] {
        &self.requested
    }

    /// Strategies that run, in execution order.
    pub fn applied(&self) -> &[StrategyId] {
        &self.applied
    }

    /// Requested strategies dropped under the degrade policy.
    pub fn dropped(&self) -> &[Issue] {
        &self.dropped
    }

    /// Parameters for segmentation, when it is applied.
    pub fn segmentation(&self) -> Option<SegmentationSettings> {
        self.segmentation
    }

    /// The fallback decision.
    pub fn fallback(&self) -> Fallback {
        self.fallback
    }

    /// What happened to one strategy. When a strategy has more than one
    /// problem, the unsupported reason is reported in preference to a conflict,
    /// because it is the more basic fact.
    pub fn state_of(&self, id: StrategyId) -> StrategyState<'_> {
        if self.applied.contains(&id) {
            return StrategyState::Applied;
        }
        let about_id = self
            .dropped
            .iter()
            .filter(|issue| issue.subject == Subject::Strategy(id));
        let first = about_id
            .clone()
            .find(|issue| issue.kind == IssueKind::Unsupported)
            .or_else(|| about_id.clone().next());
        match first {
            Some(issue) => StrategyState::Dropped(issue),
            None => StrategyState::NotRequested,
        }
    }

    /// The per-connection plan this execution plan produces.
    pub fn connection_plan(&self) -> ConnectionPlan {
        ConnectionPlan {
            transport: self.transport,
            first_flight: self.segmentation,
        }
    }
}

/// Selects the initial transport for the plan, or refuses it with every
/// transport problem found.
///
/// Rules, in order:
/// 1. A transport this build does not implement is refused under either
///    policy; it is never started or simulated.
/// 2. `manual` and `prefer` take their initial transport from
///    `selection.preferred`: `webtunnel` names the tunnel and `arti`
///    names the Arti transport (when compiled in), anything else
///    (an endpoint id or `direct`) plans direct TCP. A missing preferred
///    path under these modes refuses the plan (configuration validation
///    refuses it first; this is defence in depth).
/// 3. `auto` plans the deterministic default, direct TCP; the runtime
///    selector chooses the actual path per connection from the registered
///    pool, with a human-readable reason for every decision.
/// 4. With no enabled transport the plan is direct TCP, exactly as before.
fn select_transport(settings: &CoordinationSettings) -> Result<Transport, Vec<Issue>> {
    // A transport path is "known" when this build implements it: webtunnel
    // always; Arti only with the `arti-transport` feature. Anything else
    // (snowflake, or Arti without the feature) refuses the plan.
    let known = |path: &str| path == WEBTUNNEL_PATH || (ARTI_COMPILED_IN && path == ARTI_PATH);
    let mut issues: Vec<Issue> = settings
        .enabled_transports
        .iter()
        .filter(|&&path| !known(path))
        .map(|&path| Issue {
            subject: Subject::Transport(path),
            kind: IssueKind::Unsupported,
            reason: TRANSPORT_NOT_IMPLEMENTED,
        })
        .collect();
    if !issues.is_empty() {
        return Err(issues);
    }
    let tunnel_enabled = settings.enabled_transports.contains(&WEBTUNNEL_PATH);
    let arti_enabled = settings.enabled_transports.contains(&ARTI_PATH);
    let wants_tunnel = settings.preferred.as_deref() == Some(WEBTUNNEL_PREFERRED);
    let wants_arti = settings.preferred.as_deref() == Some(ARTI_PREFERRED);
    let transport = match settings.mode {
        SelectionMode::Auto => Transport::Direct,
        SelectionMode::Manual | SelectionMode::Prefer => {
            if settings.preferred.is_none() {
                issues.push(Issue {
                    subject: Subject::Path("selection"),
                    kind: IssueKind::InvalidParameters,
                    reason: PREFERRED_REQUIRED,
                });
            }
            // `preferred = "webtunnel"` without the transport enabled is a
            // configuration error caught at load; here it plans direct
            // rather than pretending a tunnel exists.
            if wants_tunnel && tunnel_enabled {
                Transport::WebTunnel
            } else if wants_arti && arti_enabled && ARTI_COMPILED_IN {
                Transport::Arti
            } else {
                Transport::Direct
            }
        }
    };
    if issues.is_empty() {
        Ok(transport)
    } else {
        Err(issues)
    }
}

/// Builds a plan against an explicit catalog and transport. The public
/// [`ExecutionPlan::build`] uses the real catalog and selects the transport
/// first. Tests use other catalogs.
pub(crate) fn build_with(
    settings: &CoordinationSettings,
    catalog: &[Descriptor],
    transport: Transport,
) -> Result<ExecutionPlan, Vec<Issue>> {
    let requested: Vec<StrategyRequest> = requested_in_order(&settings.strategies);
    let requested_ids: Vec<StrategyId> = requested.iter().map(|r| r.id()).collect();

    let mut unsupported: Vec<Issue> = Vec::new();
    let mut supported: Vec<StrategyId> = Vec::new();
    for &id in &requested_ids {
        match catalog.iter().find(|d| d.id == id) {
            None => unsupported.push(strategy_issue(id, IssueKind::Unsupported, UNKNOWN_STRATEGY)),
            Some(descriptor) => match descriptor.support {
                // Implementation status is the more basic fact, so it is
                // reported first. A capability problem is only real when the
                // strategy is implemented.
                Support::NotImplemented { reason } => {
                    unsupported.push(strategy_issue(id, IssueKind::Unsupported, reason));
                }
                Support::Implemented => {
                    if descriptor
                        .requires
                        .iter()
                        .any(|c| !transport.capabilities().contains(c))
                    {
                        unsupported.push(strategy_issue(
                            id,
                            IssueKind::Unsupported,
                            MISSING_CAPABILITY,
                        ));
                    } else {
                        supported.push(id);
                    }
                }
            },
        }
    }

    let mut dropped: Vec<Issue> = Vec::new();
    let applied: Vec<StrategyId> = match settings.policy {
        UnsupportedPolicy::Reject => {
            // Under reject the whole plan is refused, so every conflict among the
            // requested strategies is a reason, the same as under degrade.
            let mut issues = unsupported;
            issues.extend(conflicts_within(&requested_ids));
            if !issues.is_empty() {
                return Err(issues);
            }
            supported
        }
        UnsupportedPolicy::Degrade => {
            dropped.extend(unsupported);
            // Only strategies that can run are compared. An unsupported strategy
            // never runs, so it cannot conflict with anything and must not cause
            // another strategy to be dropped.
            let mut remaining = supported;
            for issue in conflicts_within(&remaining) {
                if let Subject::Strategy(later) = issue.subject {
                    remaining.retain(|&id| id != later);
                    dropped.push(issue);
                }
            }
            // Conflicts that involve an unsupported strategy are still reported,
            // so the reason is complete. They drop nothing further.
            dropped.extend(conflicts_involving_unsupported(
                &requested_ids,
                &remaining,
                &dropped,
            ));
            remaining
        }
    };

    let segmentation = if applied.contains(&StrategyId::Segmentation) {
        requested.iter().find_map(|r| match r {
            StrategyRequest::Segmentation(s) => Some(*s),
            _ => None,
        })
    } else {
        None
    };

    // An alternative path exists when another implemented transport is
    // enabled: webtunnel, or Arti in a build that compiles it. Arti
    // without the feature was already refused above, so it never counts.
    let alternative_enabled = settings.enabled_transports.contains(&WEBTUNNEL_PATH)
        || (ARTI_COMPILED_IN && settings.enabled_transports.contains(&ARTI_PATH));
    let fallback = if settings.mode == SelectionMode::Manual {
        // Manual mode pins one path by configuration; the plan states that
        // even if a caller passes an enabled fallback rule.
        Fallback::Disabled
    } else if alternative_enabled {
        if settings.fallback.enabled && settings.fallback.max_attempts > 0 {
            Fallback::Bounded(settings.fallback.max_attempts)
        } else {
            Fallback::Disabled
        }
    } else {
        Fallback::NoAlternative
    };
    Ok(ExecutionPlan {
        transport,
        policy: settings.policy,
        requested: requested_ids,
        applied,
        dropped,
        segmentation,
        fallback,
    })
}

/// A parameter problem found before planning, reported as a refused plan.
pub fn invalid_parameters(id: StrategyId) -> Issue {
    strategy_issue(id, IssueKind::InvalidParameters, INVALID_PARAMETERS)
}

fn strategy_issue(id: StrategyId, kind: IssueKind, reason: &'static str) -> Issue {
    Issue {
        subject: Subject::Strategy(id),
        kind,
        reason,
    }
}

/// Requests in documented order, one per strategy. A duplicate request keeps
/// the first occurrence.
fn requested_in_order(requests: &[StrategyRequest]) -> Vec<StrategyRequest> {
    let mut ordered = Vec::new();
    for id in StrategyId::ORDER {
        if let Some(request) = requests.iter().find(|r| r.id() == id) {
            ordered.push(*request);
        }
    }
    ordered
}

/// Conflicts that involve a strategy which was dropped as unsupported. They are
/// reported for context only: the unsupported strategy cannot run, so nothing
/// else is dropped for these. A conflict is listed only against a strategy that
/// is itself dropped. Listing it against a strategy that still runs would show a
/// running strategy as dropped. Pairs already reported above are not repeated.
fn conflicts_involving_unsupported(
    requested: &[StrategyId],
    remaining: &[StrategyId],
    already: &[Issue],
) -> Vec<Issue> {
    CONFLICTS
        .iter()
        .filter(|(earlier, later, _)| {
            let both_requested = requested.contains(earlier) && requested.contains(later);
            let one_dropped = !remaining.contains(earlier) || !remaining.contains(later);
            both_requested && one_dropped && !remaining.contains(later)
        })
        .map(|&(_, later, reason)| Issue {
            subject: Subject::Strategy(later),
            kind: IssueKind::Conflict,
            reason,
        })
        .filter(|issue| !already.contains(issue))
        .collect()
}

/// Conflicting pairs present in `ids`, each reported against its later member.
fn conflicts_within(ids: &[StrategyId]) -> Vec<Issue> {
    CONFLICTS
        .iter()
        .filter(|(earlier, later, _)| ids.contains(earlier) && ids.contains(later))
        .map(|&(_, later, reason)| Issue {
            subject: Subject::Strategy(later),
            kind: IssueKind::Conflict,
            reason,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strategy::Capability;

    fn seg() -> StrategyRequest {
        StrategyRequest::Segmentation(SegmentationSettings::new(32, 10).unwrap())
    }

    fn settings(
        strategies: Vec<StrategyRequest>,
        policy: UnsupportedPolicy,
    ) -> CoordinationSettings {
        CoordinationSettings {
            enabled_transports: Vec::new(),
            preferred: None,
            strategies,
            policy,
            mode: SelectionMode::Auto,
            fallback: FallbackRule::default(),
        }
    }

    /// A catalog in which every strategy is implemented and needs nothing, so
    /// ordering and conflict rules can be tested without real support.
    fn all_implemented() -> Vec<Descriptor> {
        StrategyId::ORDER
            .iter()
            .map(|&id| Descriptor {
                id,
                requires: &[],
                support: Support::Implemented,
            })
            .collect()
    }

    #[test]
    fn no_enabled_modules_gives_the_direct_baseline() {
        let plan = ExecutionPlan::build(&settings(vec![], UnsupportedPolicy::Reject)).unwrap();
        assert_eq!(plan.transport(), Transport::Direct);
        assert!(plan.applied().is_empty());
        assert!(plan.segmentation().is_none());
        assert_eq!(plan.fallback(), Fallback::NoAlternative);
        assert_eq!(plan.connection_plan().first_flight, None);
    }

    #[test]
    fn direct_only_matches_an_empty_plan() {
        let built = ExecutionPlan::build(&settings(vec![], UnsupportedPolicy::Reject)).unwrap();
        assert_eq!(ExecutionPlan::direct_only(), built);
    }

    #[test]
    fn segmentation_alone_is_a_valid_plan_with_its_parameters() {
        let plan = ExecutionPlan::build(&settings(vec![seg()], UnsupportedPolicy::Reject)).unwrap();
        assert_eq!(plan.applied(), &[StrategyId::Segmentation]);
        assert_eq!(
            plan.segmentation(),
            Some(SegmentationSettings::new(32, 10).unwrap())
        );
        assert_eq!(
            plan.connection_plan().first_flight,
            Some(SegmentationSettings::new(32, 10).unwrap())
        );
        assert_eq!(plan.state_of(StrategyId::Sni), StrategyState::NotRequested);
    }

    #[test]
    fn sni_is_refused_under_reject_and_names_the_strategy() {
        let issues = ExecutionPlan::build(&settings(
            vec![StrategyRequest::Sni],
            UnsupportedPolicy::Reject,
        ))
        .unwrap_err();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].subject, Subject::Strategy(StrategyId::Sni));
        assert_eq!(issues[0].kind, IssueKind::Unsupported);
    }

    #[test]
    fn sni_is_dropped_and_reported_under_degrade() {
        let plan = ExecutionPlan::build(&settings(
            vec![StrategyRequest::Sni, seg()],
            UnsupportedPolicy::Degrade,
        ))
        .unwrap();
        assert_eq!(plan.applied(), &[StrategyId::Segmentation]);
        match plan.state_of(StrategyId::Sni) {
            StrategyState::Dropped(issue) => assert_eq!(issue.kind, IssueKind::Unsupported),
            other => panic!("expected dropped, got {other:?}"),
        }
    }

    #[test]
    fn padding_is_refused_under_reject_and_dropped_under_degrade() {
        assert!(ExecutionPlan::build(&settings(
            vec![StrategyRequest::Padding],
            UnsupportedPolicy::Reject
        ))
        .is_err());
        let plan = ExecutionPlan::build(&settings(
            vec![StrategyRequest::Padding],
            UnsupportedPolicy::Degrade,
        ))
        .unwrap();
        assert!(plan.applied().is_empty());
        assert!(matches!(
            plan.state_of(StrategyId::Padding),
            StrategyState::Dropped(_)
        ));
    }

    #[test]
    fn an_unimplemented_transport_is_refused_under_either_policy() {
        for policy in [UnsupportedPolicy::Reject, UnsupportedPolicy::Degrade] {
            let mut s = settings(vec![seg()], policy);
            s.enabled_transports = vec!["transports.snowflake"];
            let issues = ExecutionPlan::build(&s).unwrap_err();
            assert_eq!(issues.len(), 1);
            assert_eq!(
                issues[0].subject,
                Subject::Transport("transports.snowflake")
            );
            assert_eq!(issues[0].kind, IssueKind::Unsupported);
        }
    }

    #[test]
    fn an_enabled_webtunnel_under_auto_is_a_pool_candidate_not_a_refusal() {
        // Phase 9: `auto` selects among eligible registered paths, so an
        // enabled webtunnel no longer refuses the plan. The plan's initial
        // transport is the deterministic default, and fallback states that
        // the tunnel is a bounded alternative — never a silent drop.
        for policy in [UnsupportedPolicy::Reject, UnsupportedPolicy::Degrade] {
            let mut s = settings(vec![seg()], policy);
            s.enabled_transports = vec![WEBTUNNEL_PATH];
            let plan = ExecutionPlan::build(&s).expect("auto plans with webtunnel enabled");
            assert_eq!(plan.transport(), Transport::Direct);
            assert_eq!(plan.fallback(), Fallback::Bounded(2));
        }
    }

    #[test]
    fn manual_or_prefer_without_a_preferred_path_refuses_the_plan() {
        // Defence in depth: configuration validation refuses this first,
        // but the plan must not silently pick a path either.
        for mode in [SelectionMode::Manual, SelectionMode::Prefer] {
            let mut s = settings(vec![seg()], UnsupportedPolicy::Reject);
            s.mode = mode;
            s.enabled_transports = vec![WEBTUNNEL_PATH];
            let issues = ExecutionPlan::build(&s).unwrap_err();
            assert_eq!(issues.len(), 1);
            assert_eq!(issues[0].kind, IssueKind::InvalidParameters);
            assert_eq!(issues[0].reason, PREFERRED_REQUIRED);
        }
    }

    #[test]
    fn manual_pinned_to_direct_keeps_webtunnel_registered_but_states_no_fallback() {
        // Manual mode pins direct TCP even with webtunnel enabled: the
        // tunnel stays registered (the runtime pool lists it) but the plan
        // states fallback is disabled, so nothing substitutes silently.
        let mut s = settings(vec![seg()], UnsupportedPolicy::Reject);
        s.mode = SelectionMode::Manual;
        s.enabled_transports = vec![WEBTUNNEL_PATH];
        s.preferred = Some("endpoint-a".to_string());
        let plan = ExecutionPlan::build(&s).expect("manual plan");
        assert_eq!(plan.transport(), Transport::Direct);
        assert_eq!(plan.fallback(), Fallback::Disabled);
    }

    #[test]
    fn webtunnel_is_selected_only_when_preferred_names_it() {
        let mut s = settings(vec![seg()], UnsupportedPolicy::Reject);
        s.mode = SelectionMode::Manual;
        s.enabled_transports = vec![WEBTUNNEL_PATH];
        s.preferred = Some(WEBTUNNEL_PREFERRED.to_string());
        let plan = ExecutionPlan::build(&s).unwrap();
        assert_eq!(plan.transport(), Transport::WebTunnel);
        assert_eq!(plan.connection_plan().transport, Transport::WebTunnel);
        // Manual mode states its fallback decision explicitly.
        assert_eq!(plan.fallback(), Fallback::Disabled);
        // Selection does not change strategy behaviour.
        assert_eq!(plan.applied(), &[StrategyId::Segmentation]);
    }

    #[test]
    fn arti_is_selected_only_when_compiled_in_enabled_and_preferred() {
        let mut s = settings(vec![seg()], UnsupportedPolicy::Reject);
        s.mode = SelectionMode::Manual;
        s.enabled_transports = vec![ARTI_PATH];
        s.preferred = Some(ARTI_PREFERRED.to_string());
        if ARTI_COMPILED_IN {
            let plan = ExecutionPlan::build(&s).expect("arti manual plan");
            assert_eq!(plan.transport(), Transport::Arti);
            assert_eq!(plan.connection_plan().transport, Transport::Arti);
            assert_eq!(plan.fallback(), Fallback::Disabled);
            assert_eq!(plan.applied(), &[StrategyId::Segmentation]);
        } else {
            // Without the feature, an enabled Arti transport is refused
            // under either policy — never ignored, never planned direct.
            let issues = ExecutionPlan::build(&s).unwrap_err();
            assert_eq!(issues.len(), 1);
            assert_eq!(issues[0].subject, Subject::Transport(ARTI_PATH));
            assert_eq!(issues[0].kind, IssueKind::Unsupported);
            let mut degraded = s.clone();
            degraded.policy = UnsupportedPolicy::Degrade;
            assert!(ExecutionPlan::build(&degraded).is_err());
        }
    }

    #[test]
    fn arti_enabled_under_auto_is_a_pool_candidate_with_bounded_fallback() {
        let mut s = settings(vec![], UnsupportedPolicy::Reject);
        s.enabled_transports = vec![ARTI_PATH];
        if ARTI_COMPILED_IN {
            // auto still plans the deterministic default; the runtime
            // selector considers Arti per connection, and the plan states
            // bounded fallback because an alternative path exists.
            let plan = ExecutionPlan::build(&s).expect("arti auto plan");
            assert_eq!(plan.transport(), Transport::Direct);
            assert_eq!(plan.fallback(), Fallback::Bounded(2));
        } else {
            assert!(ExecutionPlan::build(&s).is_err());
        }
    }

    #[test]
    fn an_unimplemented_transport_is_refused_even_when_webtunnel_is_selected() {
        let mut s = settings(vec![], UnsupportedPolicy::Reject);
        s.enabled_transports = vec![WEBTUNNEL_PATH, "transports.snowflake"];
        s.preferred = Some(WEBTUNNEL_PREFERRED.to_string());
        let issues = ExecutionPlan::build(&s).unwrap_err();
        assert_eq!(issues.len(), 1);
        assert_eq!(
            issues[0].subject,
            Subject::Transport("transports.snowflake")
        );
    }

    #[test]
    fn no_enabled_transport_still_plans_direct_tcp() {
        let plan = ExecutionPlan::build(&settings(vec![], UnsupportedPolicy::Reject)).unwrap();
        assert_eq!(plan.transport(), Transport::Direct);
        // preferred alone (endpoint id, transport disabled) is refused by
        // config validation before planning; here it selects nothing.
        let mut s = settings(vec![], UnsupportedPolicy::Reject);
        s.preferred = Some(WEBTUNNEL_PREFERRED.to_string());
        let plan = ExecutionPlan::build(&s).unwrap();
        assert_eq!(plan.transport(), Transport::Direct);
    }

    #[test]
    fn a_missing_capability_is_reported_for_the_strategy_that_needs_it() {
        // Direct TCP has no TLS library hook, so SNI needs one and is refused
        // for that reason before its support status is even consulted.
        let descriptor = Descriptor {
            id: StrategyId::Sni,
            requires: &[Capability::TlsLibraryHook],
            support: Support::Implemented,
        };
        let issues = build_with(
            &settings(vec![StrategyRequest::Sni], UnsupportedPolicy::Reject),
            &[descriptor],
            Transport::Direct,
        )
        .unwrap_err();
        assert_eq!(issues[0].reason, MISSING_CAPABILITY);

        // A strategy that is not implemented reports that, not the capability.
        let not_built = Descriptor {
            id: StrategyId::Sni,
            requires: &[Capability::TlsLibraryHook],
            support: Support::NotImplemented {
                reason: "not built",
            },
        };
        let issues = build_with(
            &settings(vec![StrategyRequest::Sni], UnsupportedPolicy::Reject),
            &[not_built],
            Transport::Direct,
        )
        .unwrap_err();
        assert_eq!(issues[0].reason, "not built");
    }

    #[test]
    fn strategies_run_in_the_documented_order_regardless_of_request_order() {
        let padding = StrategyRequest::Padding;
        let plan = build_with(
            &settings(vec![padding, seg()], UnsupportedPolicy::Reject),
            &all_implemented(),
            Transport::Direct,
        )
        .unwrap();
        assert_eq!(
            plan.applied(),
            &[StrategyId::Segmentation, StrategyId::Padding]
        );
    }

    #[test]
    fn a_conflict_is_refused_under_reject_with_its_reason() {
        let issues = build_with(
            &settings(vec![StrategyRequest::Sni, seg()], UnsupportedPolicy::Reject),
            &all_implemented(),
            Transport::Direct,
        )
        .unwrap_err();
        assert!(issues.iter().any(|i| i.kind == IssueKind::Conflict
            && i.subject == Subject::Strategy(StrategyId::Segmentation)));
    }

    #[test]
    fn a_conflict_under_degrade_drops_the_later_member_only() {
        let plan = build_with(
            &settings(
                vec![StrategyRequest::Sni, seg()],
                UnsupportedPolicy::Degrade,
            ),
            &all_implemented(),
            Transport::Direct,
        )
        .unwrap();
        assert_eq!(plan.applied(), &[StrategyId::Sni]);
        assert!(plan.segmentation().is_none());
        match plan.state_of(StrategyId::Segmentation) {
            StrategyState::Dropped(issue) => assert_eq!(issue.kind, IssueKind::Conflict),
            other => panic!("expected dropped, got {other:?}"),
        }
    }

    #[test]
    fn an_unsupported_strategy_does_not_list_a_running_strategy_as_dropped() {
        // SNI is unsupported in the real catalog. Its conflict with segmentation
        // must not drop segmentation, because SNI never runs. Segmentation keeps
        // running, so it must not appear in `dropped()` at all, and the only
        // drop reported is SNI's unsupported reason.
        let plan = ExecutionPlan::build(&settings(
            vec![StrategyRequest::Sni, seg()],
            UnsupportedPolicy::Degrade,
        ))
        .unwrap();
        assert_eq!(plan.applied(), &[StrategyId::Segmentation]);
        assert_eq!(
            plan.dropped().len(),
            1,
            "only SNI is dropped: {:?}",
            plan.dropped()
        );
        assert!(plan
            .dropped()
            .iter()
            .any(|i| i.subject == Subject::Strategy(StrategyId::Sni)
                && i.kind == IssueKind::Unsupported));
        assert!(
            !plan
                .dropped()
                .iter()
                .any(|i| i.subject == Subject::Strategy(StrategyId::Segmentation)),
            "a running strategy must not be listed as dropped"
        );
        match plan.state_of(StrategyId::Sni) {
            StrategyState::Dropped(issue) => assert_eq!(issue.kind, IssueKind::Unsupported),
            other => panic!("unsupported reason must win, got {other:?}"),
        }
        assert_eq!(
            plan.state_of(StrategyId::Segmentation),
            StrategyState::Applied
        );
    }

    #[test]
    fn every_problem_is_listed_under_reject() {
        let issues = ExecutionPlan::build(&settings(
            vec![StrategyRequest::Sni, seg(), StrategyRequest::Padding],
            UnsupportedPolicy::Reject,
        ))
        .unwrap_err();
        assert!(issues
            .iter()
            .any(|i| i.subject == Subject::Strategy(StrategyId::Sni)));
        assert!(issues
            .iter()
            .any(|i| i.subject == Subject::Strategy(StrategyId::Padding)));
    }

    #[test]
    fn duplicate_requests_keep_the_first() {
        let first = StrategyRequest::Segmentation(SegmentationSettings::new(8, 0).unwrap());
        let second = StrategyRequest::Segmentation(SegmentationSettings::new(64, 0).unwrap());
        let plan = ExecutionPlan::build(&settings(vec![first, second], UnsupportedPolicy::Reject))
            .unwrap();
        assert_eq!(plan.requested(), &[StrategyId::Segmentation]);
        assert_eq!(plan.segmentation().unwrap().fragment_size, 8);
    }

    #[test]
    fn invalid_parameters_are_reported_as_a_refused_strategy() {
        let issue = invalid_parameters(StrategyId::Segmentation);
        assert_eq!(issue.kind, IssueKind::InvalidParameters);
        assert_eq!(issue.subject, Subject::Strategy(StrategyId::Segmentation));
    }

    #[test]
    fn the_plan_is_deterministic() {
        let s = settings(
            vec![StrategyRequest::Padding, seg(), StrategyRequest::Sni],
            UnsupportedPolicy::Degrade,
        );
        let a = ExecutionPlan::build(&s).unwrap();
        let b = ExecutionPlan::build(&s).unwrap();
        assert_eq!(a, b);
    }
}
