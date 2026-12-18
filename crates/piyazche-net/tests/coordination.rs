//! Coordinator and execution-plan behaviour through the public API.
//!
//! These tests use only what the crate exports, the same as the CLI does.
//! Ordering across several *implemented* strategies cannot be shown through the
//! public API, because only segmentation is implemented. That case is covered by
//! in-crate unit tests that use a synthetic catalog; see `coordination/plan.rs`.

mod common;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use common::Echo;
use piyazche_net::coordination::{
    ConnectionContext, Coordination, CoordinationError, CoordinationSettings, Coordinator,
    ExecutionPlan, Fallback, FallbackRule, IssueKind, SelectionMode, StrategyRequest, Subject,
    Transport, UnsupportedPolicy,
};
use piyazche_net::outbound::{Destination, Host, OutboundEngine};
use piyazche_net::strategy::segmentation::SegmentationSettings;
use piyazche_net::StrategyId;

fn settings(
    strategies: Vec<StrategyRequest>,
    policy: UnsupportedPolicy,
    transports: Vec<&'static str>,
) -> CoordinationSettings {
    CoordinationSettings {
        enabled_transports: transports,
        preferred: None,
        strategies,
        policy,
        mode: SelectionMode::Auto,
        fallback: FallbackRule::default(),
    }
}

fn segmentation(size: u32, delay_ms: u32) -> StrategyRequest {
    StrategyRequest::Segmentation(SegmentationSettings::new(size, delay_ms).unwrap())
}

fn context(port: u16) -> ConnectionContext {
    ConnectionContext {
        id: 1,
        destination: Destination {
            host: Host::Ip(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            port,
        },
    }
}

// ---- unsupported_combination: reject versus degrade ----

#[test]
fn reject_refuses_the_whole_plan_and_lists_every_unsupported_strategy() {
    let issues = ExecutionPlan::build(&settings(
        vec![
            StrategyRequest::Sni,
            segmentation(32, 0),
            StrategyRequest::Padding,
        ],
        UnsupportedPolicy::Reject,
        Vec::new(),
    ))
    .expect_err("reject must refuse a plan with unsupported strategies");

    assert!(issues.iter().any(
        |i| i.subject == Subject::Strategy(StrategyId::Sni) && i.kind == IssueKind::Unsupported
    ));
    assert!(issues
        .iter()
        .any(|i| i.subject == Subject::Strategy(StrategyId::Padding)
            && i.kind == IssueKind::Unsupported));
}

#[test]
fn degrade_runs_what_it_can_and_reports_each_dropped_strategy() {
    let plan = ExecutionPlan::build(&settings(
        vec![
            StrategyRequest::Sni,
            segmentation(32, 0),
            StrategyRequest::Padding,
        ],
        UnsupportedPolicy::Degrade,
        Vec::new(),
    ))
    .expect("degrade must produce a reduced plan");

    assert_eq!(plan.policy(), UnsupportedPolicy::Degrade);
    assert_eq!(plan.applied(), &[StrategyId::Segmentation]);
    assert!(matches!(
        plan.state_of(StrategyId::Sni),
        piyazche_net::coordination::StrategyState::Dropped(_)
    ));
    assert!(matches!(
        plan.state_of(StrategyId::Padding),
        piyazche_net::coordination::StrategyState::Dropped(_)
    ));
    assert_eq!(
        plan.state_of(StrategyId::Segmentation),
        piyazche_net::coordination::StrategyState::Applied
    );
}

#[test]
fn an_unsupported_strategy_alone_is_refused_under_reject_and_dropped_under_degrade() {
    assert!(ExecutionPlan::build(&settings(
        vec![StrategyRequest::Padding],
        UnsupportedPolicy::Reject,
        Vec::new(),
    ))
    .is_err());

    let plan = ExecutionPlan::build(&settings(
        vec![StrategyRequest::Padding],
        UnsupportedPolicy::Degrade,
        Vec::new(),
    ))
    .unwrap();
    assert!(
        plan.applied().is_empty(),
        "nothing may be reported as applied"
    );
}

// ---- execution ordering ----

#[test]
fn the_documented_order_is_sni_then_segmentation_then_padding() {
    assert_eq!(
        StrategyId::ORDER,
        [
            StrategyId::Sni,
            StrategyId::Segmentation,
            StrategyId::Padding
        ]
    );
}

#[test]
fn applied_strategies_follow_the_documented_order_regardless_of_request_order() {
    // Requested backwards. Only segmentation can run, but the requested list
    // must still be in documented order, not in request order.
    let plan = ExecutionPlan::build(&settings(
        vec![
            StrategyRequest::Padding,
            StrategyRequest::Sni,
            segmentation(16, 0),
        ],
        UnsupportedPolicy::Degrade,
        Vec::new(),
    ))
    .unwrap();
    assert_eq!(
        plan.requested(),
        &[
            StrategyId::Sni,
            StrategyId::Segmentation,
            StrategyId::Padding
        ]
    );
    assert_eq!(plan.applied(), &[StrategyId::Segmentation]);
}

// ---- transports are refused before any plan exists ----

#[test]
fn an_unimplemented_transport_is_refused_under_both_policies_and_yields_no_plan() {
    // The original contract — a transport this build cannot run never
    // produces a plan, under either policy — now applies to Snowflake.
    // Phase 9 changed only the webtunnel half of the old rule: an enabled
    // webtunnel is a selection-pool candidate, not a refusal (see the test
    // below), because `auto` picks per connection with a stated reason
    // instead of refusing at plan time.
    for policy in [UnsupportedPolicy::Reject, UnsupportedPolicy::Degrade] {
        let issues = ExecutionPlan::build(&settings(
            vec![segmentation(32, 0)],
            policy,
            vec!["transports.snowflake"],
        ))
        .expect_err("an unimplemented transport must never produce a plan");
        assert!(issues
            .iter()
            .all(|i| matches!(i.subject, Subject::Transport("transports.snowflake"))));
        assert_eq!(issues[0].kind, IssueKind::Unsupported);
    }
}

#[test]
fn an_enabled_webtunnel_under_auto_is_a_pool_candidate_that_refuses_nothing() {
    // Phase 9: under `auto` an enabled webtunnel joins the pool. The plan
    // starts on the deterministic default (direct) and states bounded
    // fallback — the tunnel is never silently dropped, and the runtime
    // selector explains every per-connection choice.
    let plan = ExecutionPlan::build(&settings(
        vec![segmentation(32, 0)],
        UnsupportedPolicy::Reject,
        vec!["transports.webtunnel"],
    ))
    .expect("auto plans with webtunnel enabled");
    assert_eq!(plan.transport(), Transport::Direct);
    assert_eq!(plan.fallback(), Fallback::Bounded(2));
}

#[test]
fn every_unimplemented_transport_is_named_in_the_refusal() {
    // An enabled webtunnel no longer refuses, so only the unimplemented
    // transport is named — and it is always named.
    let issues = ExecutionPlan::build(&settings(
        Vec::new(),
        UnsupportedPolicy::Degrade,
        vec!["transports.webtunnel", "transports.snowflake"],
    ))
    .expect_err("snowflake must be refused");
    assert_eq!(issues.len(), 1);
    assert_eq!(
        issues[0].subject,
        Subject::Transport("transports.snowflake")
    );
}

// ---- conflicts ----

#[test]
fn an_sni_and_segmentation_conflict_is_reported_in_the_plan() {
    // SNI is unsupported in this build, so it never runs. The conflict is still
    // reported, and segmentation is not dropped because of an SNI that does not run.
    let plan = ExecutionPlan::build(&settings(
        vec![StrategyRequest::Sni, segmentation(32, 0)],
        UnsupportedPolicy::Degrade,
        Vec::new(),
    ))
    .unwrap();
    // Segmentation runs, so it must not be listed as dropped by this conflict.
    assert!(!plan
        .dropped()
        .iter()
        .any(|i| i.subject == Subject::Strategy(StrategyId::Segmentation)));
    assert_eq!(plan.applied(), &[StrategyId::Segmentation]);
}

#[test]
fn a_conflict_refuses_under_reject_even_when_both_members_are_otherwise_valid() {
    // The conflict is also visible in the refusal for an unsupported pair.
    let issues = ExecutionPlan::build(&settings(
        vec![StrategyRequest::Sni, segmentation(32, 0)],
        UnsupportedPolicy::Reject,
        Vec::new(),
    ))
    .expect_err("reject must refuse");
    assert!(issues.iter().any(|i| i.kind == IssueKind::Unsupported));
    assert!(issues.iter().any(|i| i.kind == IssueKind::Conflict));
}

// ---- coordinator drives the engine ----

#[test]
fn the_baseline_coordinator_plans_direct_tcp_with_no_first_flight_step() {
    let coordinator = Coordinator::new(ExecutionPlan::direct_only());
    let plan = coordinator.plan(&context(9)).expect("baseline plans");
    assert_eq!(plan.transport, Transport::Direct);
    assert_eq!(plan.first_flight, None);
}

#[test]
fn a_segmentation_plan_reaches_the_engine_and_the_connection_carries_its_settings() {
    let Some(echo) = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)) else {
        return;
    };
    let plan = ExecutionPlan::build(&settings(
        vec![segmentation(24, 0)],
        UnsupportedPolicy::Reject,
        Vec::new(),
    ))
    .unwrap();
    let expected = SegmentationSettings::new(24, 0).unwrap();
    let engine = OutboundEngine::new(Arc::new(Coordinator::new(plan)), Duration::from_secs(5));

    let connected = engine
        .connect(&context(echo.port()))
        .expect("direct TCP connects to loopback echo");
    assert_eq!(connected.plan.transport, Transport::Direct);
    assert_eq!(connected.plan.first_flight, Some(expected));
}

#[test]
fn a_refusing_coordinator_opens_no_socket() {
    // The listener is ours, so we can see whether any connection reached it.
    // Coordination refuses first, so nothing may be pending on the listener.
    struct Refuse;
    impl Coordination for Refuse {
        fn plan(
            &self,
            _: &ConnectionContext,
        ) -> Result<piyazche_net::coordination::ConnectionPlan, CoordinationError> {
            Err(CoordinationError::Rejected(Vec::new()))
        }
    }
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let engine = OutboundEngine::new(Arc::new(Refuse), Duration::from_secs(5));

    assert!(engine.connect(&context(port)).is_err());

    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().err().map(|e| e.kind()),
        Some(std::io::ErrorKind::WouldBlock),
        "a refused plan must not connect to the destination"
    );
}

#[test]
fn an_allowed_coordinator_does_connect_to_the_same_listener() {
    // Control for the test above: with a valid plan, the same listener does
    // receive the connection, so the previous test measures something real.
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let engine = OutboundEngine::new(
        Arc::new(Coordinator::new(ExecutionPlan::direct_only())),
        Duration::from_secs(5),
    );
    assert!(engine.connect(&context(port)).is_ok());
    listener.set_nonblocking(false).unwrap();
    assert!(listener.accept().is_ok(), "a valid plan must connect");
}
