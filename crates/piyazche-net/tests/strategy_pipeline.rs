//! End-to-end strategy behaviour through the real SOCKS5 pipeline.
//!
//! Each test sends bytes through a loopback SOCKS5 server to a loopback echo
//! server, then checks that the echo received exactly what was sent. Counters
//! are checked against events the server emitted.

mod common;

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use common::*;
use piyazche_net::coordination::StrategyRequest;
use piyazche_net::coordination::{
    CoordinationSettings, ExecutionPlan, FallbackRule, IssueKind, SelectionMode, Subject,
    UnsupportedPolicy,
};
use piyazche_net::strategy::segmentation::SegmentationSettings;
use piyazche_net::{Event, StrategyId};

/// A TLS ClientHello record: 5-byte header, handshake header, and a body with
/// a session id, two cipher suites, one compression method, and an extension.
fn client_hello(total_extension_bytes: usize) -> Vec<u8> {
    let mut body = vec![0x03, 0x03];
    body.extend(std::iter::repeat_n(0x5A, 32));
    body.push(0);
    body.extend_from_slice(&[0x00, 0x04, 0x13, 0x01, 0x13, 0x02]);
    body.extend_from_slice(&[0x01, 0x00]);
    let ext_len = u16::try_from(total_extension_bytes).unwrap();
    body.extend_from_slice(&ext_len.to_be_bytes());
    body.extend(std::iter::repeat_n(0xE7, total_extension_bytes));
    let mut handshake = vec![0x01];
    let len = body.len();
    handshake.extend_from_slice(&[(len >> 16) as u8, (len >> 8) as u8, len as u8]);
    handshake.extend_from_slice(&body);
    let mut record = vec![0x16, 0x03, 0x01];
    record.extend_from_slice(&u16::try_from(handshake.len()).unwrap().to_be_bytes());
    record.extend_from_slice(&handshake);
    record
}

fn segmentation_plan(size: u32, delay_ms: u32) -> ExecutionPlan {
    ExecutionPlan::build(&CoordinationSettings {
        enabled_transports: Vec::new(),
        preferred: None,
        strategies: vec![StrategyRequest::Segmentation(
            SegmentationSettings::new(size, delay_ms).unwrap(),
        )],
        policy: UnsupportedPolicy::Reject,
        mode: SelectionMode::Auto,
        fallback: FallbackRule::default(),
    })
    .expect("segmentation plan")
}

/// Sends `payload` through SOCKS5 to `echo` and returns what came back.
fn round_trip(harness: &Harness, echo: &Echo, payload: &[u8]) -> Vec<u8> {
    let mut client = connect(harness.addr);
    greet(&mut client);
    let reply = request(&mut client, 1, &ipv4(Ipv4Addr::LOCALHOST), echo.port());
    assert_eq!(reply.code, 0, "connect must succeed");
    client.write_all(payload).unwrap();
    client.shutdown(std::net::Shutdown::Write).unwrap();
    let mut back = Vec::new();
    client.read_to_end(&mut back).unwrap();
    back
}

fn segmented_events(events: &[Event]) -> Vec<u32> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::StrategyApplied {
                strategy: StrategyId::Segmentation,
                writes,
                ..
            } => Some(*writes),
            _ => None,
        })
        .collect()
}

#[test]
fn baseline_without_strategies_forwards_a_client_hello_unchanged() {
    let Some(echo) = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)) else {
        return;
    };
    let harness = Harness::start(16, Duration::from_secs(5), Duration::from_secs(30));
    let hello = client_hello(8);
    let back = round_trip(&harness, &echo, &hello);
    let (summary, events) = harness.stop();
    assert_eq!(back, hello, "bytes must round-trip exactly");
    assert_eq!(summary.segmented_writes, 0);
    assert!(segmented_events(&events).is_empty());
}

#[test]
fn segmentation_writes_a_client_hello_in_counted_fragments_and_keeps_every_byte() {
    let Some(echo) = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)) else {
        return;
    };
    let harness = Harness::start_with_plan(segmentation_plan(32, 0));
    let hello = client_hello(40);
    let back = round_trip(&harness, &echo, &hello);
    let (summary, events) = harness.stop();

    assert_eq!(back, hello, "exact bytes, in order, once each");
    let expected_writes = u32::try_from(hello.len().div_ceil(32)).unwrap();
    assert_eq!(segmented_events(&events), vec![expected_writes]);
    assert_eq!(summary.segmented_connections, 1);
    assert_eq!(summary.segmented_writes, u64::from(expected_writes));
}

#[test]
fn segmentation_forwards_bytes_after_the_client_hello_without_changing_them() {
    let Some(echo) = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)) else {
        return;
    };
    let harness = Harness::start_with_plan(segmentation_plan(16, 0));
    let mut payload = client_hello(24);
    payload.extend_from_slice(b"GET / HTTP/1.1\r\nHost: example.invalid\r\n\r\n");
    let back = round_trip(&harness, &echo, &payload);
    let (_summary, events) = harness.stop();
    assert_eq!(back, payload);
    assert_eq!(segmented_events(&events).len(), 1);
}

#[test]
fn non_tls_bytes_pass_through_and_report_a_skip_not_a_segmentation() {
    let Some(echo) = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)) else {
        return;
    };
    let harness = Harness::start_with_plan(segmentation_plan(8, 0));
    let payload = b"GET / HTTP/1.1\r\n\r\n".to_vec();
    let back = round_trip(&harness, &echo, &payload);
    let (summary, events) = harness.stop();
    assert_eq!(back, payload, "non-TLS bytes must be unchanged");
    assert_eq!(summary.segmented_writes, 0);
    assert!(segmented_events(&events).is_empty());
    assert!(events.iter().any(|e| matches!(
        e,
        Event::StrategySkipped {
            strategy: StrategyId::Segmentation,
            ..
        }
    )));
}

#[test]
fn a_malformed_or_oversized_record_is_forwarded_whole_and_reported() {
    let Some(echo) = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)) else {
        return;
    };
    let harness = Harness::start_with_plan(segmentation_plan(8, 0));
    // Record length 0xFFFF exceeds the TLS limit; the rest is arbitrary.
    let mut payload = vec![0x16, 0x03, 0x01, 0xFF, 0xFF];
    payload.extend(std::iter::repeat_n(0x42, 300));
    let back = round_trip(&harness, &echo, &payload);
    let (summary, _events) = harness.stop();
    assert_eq!(back, payload);
    assert_eq!(summary.segmented_writes, 0);
}

#[test]
fn a_client_that_closes_mid_record_gets_its_partial_bytes_forwarded() {
    let Some(echo) = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)) else {
        return;
    };
    let harness = Harness::start_with_plan(segmentation_plan(8, 0));
    let hello = client_hello(40);
    let partial = hello[..20].to_vec();
    let back = round_trip(&harness, &echo, &partial);
    let (summary, _events) = harness.stop();
    assert_eq!(back, partial, "partial bytes must not be lost");
    assert_eq!(summary.segmented_writes, 0);
}

#[test]
fn sni_under_reject_is_refused_before_any_connection_is_opened() {
    let Some(echo) = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)) else {
        return;
    };
    let issues = ExecutionPlan::build(&CoordinationSettings {
        enabled_transports: Vec::new(),
        preferred: None,
        strategies: vec![StrategyRequest::Sni],
        policy: UnsupportedPolicy::Reject,
        mode: SelectionMode::Auto,
        fallback: FallbackRule::default(),
    })
    .expect_err("SNI must be refused");
    assert_eq!(issues[0].subject, Subject::Strategy(StrategyId::Sni));
    assert_eq!(issues[0].kind, IssueKind::Unsupported);

    // The refused plan is never turned into a server, so the echo sees nothing.
    // Under degrade, the same request runs without SNI and reports it.
    let plan = ExecutionPlan::build(&CoordinationSettings {
        enabled_transports: Vec::new(),
        preferred: None,
        strategies: vec![StrategyRequest::Sni],
        policy: UnsupportedPolicy::Degrade,
        mode: SelectionMode::Auto,
        fallback: FallbackRule::default(),
    })
    .expect("degrade plan");
    let harness = Harness::start_with_plan(plan);
    let payload = client_hello(8);
    let back = round_trip(&harness, &echo, &payload);
    let (summary, events) = harness.stop();
    assert_eq!(back, payload, "degraded plan must not change bytes");
    assert_eq!(summary.segmented_writes, 0);
    assert!(events.iter().all(|e| !matches!(
        e,
        Event::StrategyApplied {
            strategy: StrategyId::Sni,
            ..
        }
    )));
}

#[test]
fn large_payload_through_segmentation_has_no_loss_or_duplication() {
    let Some(echo) = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)) else {
        return;
    };
    let harness = Harness::start_with_plan(segmentation_plan(64, 0));
    // A ClientHello followed by a large stream, so the pump path is exercised too.
    let mut payload = client_hello(200);
    payload.extend((0..200_000u32).map(|i| (i % 251) as u8));
    let back = round_trip(&harness, &echo, &payload);
    let (_summary, _events) = harness.stop();
    assert_eq!(back.len(), payload.len());
    assert!(back == payload, "bytes differ after relay");
}

#[test]
fn segmentation_delay_is_applied_between_writes() {
    let Some(echo) = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)) else {
        return;
    };
    // 3 writes at 40 ms: at least two pauses, so at least 80 ms in total.
    let harness = Harness::start_with_plan(segmentation_plan(40, 40));
    let hello = client_hello(60);
    let writes = hello.len().div_ceil(40);
    assert!(writes >= 3, "fixture must produce several writes");
    let started = std::time::Instant::now();
    let back = round_trip(&harness, &echo, &hello);
    let elapsed = started.elapsed();
    let (_summary, events) = harness.stop();
    assert_eq!(back, hello);
    assert!(
        elapsed >= Duration::from_millis(80),
        "expected pauses between writes, got {elapsed:?}"
    );
    assert_eq!(
        segmented_events(&events),
        vec![u32::try_from(writes).unwrap()]
    );
}

#[test]
fn relay_byte_totals_count_skipped_first_flight_and_the_rest_exactly() {
    // A non-TLS first flight is forwarded by the first-flight step, then the
    // ordinary pump carries the rest. The reported totals must be the exact
    // number of bytes sent, not double-counted and not short.
    let Some(echo) = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)) else {
        return;
    };
    let harness = Harness::start_with_plan(segmentation_plan(8, 0));
    let first = b"GET / HTTP/1.1\r\nHost: x\r\n\r\n".to_vec();
    let rest: Vec<u8> = (0..5_000u32).map(|i| (i % 253) as u8).collect();
    let mut payload = first.clone();
    payload.extend_from_slice(&rest);
    let back = round_trip(&harness, &echo, &payload);
    let (_summary, events) = harness.stop();
    assert_eq!(back, payload, "bytes must be exact");

    let closed: Vec<(u64, u64)> = events
        .iter()
        .filter_map(|e| match e {
            Event::ConnectionClosed { summary, .. } => Some((summary.bytes_up, summary.bytes_down)),
            _ => None,
        })
        .collect();
    assert_eq!(closed.len(), 1, "one relayed connection: {events:?}");
    assert_eq!(
        closed[0].0,
        payload.len() as u64,
        "bytes_up must equal bytes sent"
    );
    assert_eq!(
        closed[0].1,
        payload.len() as u64,
        "bytes_down must equal bytes echoed"
    );
}
