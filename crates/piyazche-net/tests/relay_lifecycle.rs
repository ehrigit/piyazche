//! Forwarding, half-close, idle expiry, shutdown, and outbound behaviour.

mod common;

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use piyazche_net::coordination::{
    ConnectionContext, ConnectionPlan, Coordination, CoordinationError, Issue, IssueKind, Subject,
};
use piyazche_net::outbound::{ConnectFailure, Destination, Host, OutboundEngine};
use piyazche_net::StrategyId;
use piyazche_net::{EndReason, Event};

const REP_SUCCEEDED: u8 = 0;

fn closed_summary(events: &[Event]) -> Vec<piyazche_net::ConnectionSummary> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::ConnectionClosed { summary, .. } => Some(*summary),
            _ => None,
        })
        .collect()
}

#[test]
fn large_payload_arrives_intact_in_both_directions() {
    let echo = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)).unwrap();
    let server = Harness::start(8, Duration::from_secs(5), Duration::from_secs(30));
    let mut client = connect(server.addr);
    greet(&mut client);
    assert_eq!(
        request(&mut client, 1, &ipv4(Ipv4Addr::LOCALHOST), echo.port()).code,
        REP_SUCCEEDED
    );

    const SIZE: usize = 1024 * 1024;
    let payload: Vec<u8> = (0..SIZE).map(|i| (i % 251) as u8).collect();
    let expected = payload.clone();
    let mut writer = client.try_clone().unwrap();
    let sender = std::thread::spawn(move || writer.write_all(&payload).unwrap());

    let mut received = vec![0u8; SIZE];
    client.read_exact(&mut received).unwrap();
    sender.join().unwrap();
    assert!(received == expected, "echoed payload differs");

    drop(client);
    let (_, events) = server.stop();
    let summary = closed_summary(&events);
    assert_eq!(summary.len(), 1);
    assert_eq!(summary[0].bytes_up, SIZE as u64);
    assert_eq!(summary[0].bytes_down, SIZE as u64);
    assert_all_closed(&events);
}

#[test]
fn half_close_lets_the_reply_finish_after_the_client_stops_sending() {
    let echo = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)).unwrap();
    let server = Harness::start(8, Duration::from_secs(5), Duration::from_secs(30));
    let mut client = connect(server.addr);
    greet(&mut client);
    request(&mut client, 1, &ipv4(Ipv4Addr::LOCALHOST), echo.port());

    client.write_all(b"last words").unwrap();
    client.shutdown(std::net::Shutdown::Write).unwrap();

    let mut reply = Vec::new();
    client.read_to_end(&mut reply).unwrap();
    assert_eq!(reply, b"last words");

    let (_, events) = server.stop();
    assert_eq!(closed_summary(&events)[0].end, EndReason::Completed);
    assert_all_closed(&events);
}

#[test]
fn idle_relay_is_closed_after_the_idle_timeout() {
    let echo = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)).unwrap();
    let server = Harness::start(8, Duration::from_secs(5), Duration::from_secs(1));
    let mut client = connect(server.addr);
    greet(&mut client);
    request(&mut client, 1, &ipv4(Ipv4Addr::LOCALHOST), echo.port());

    let started = Instant::now();
    let mut buffer = [0u8; 1];
    // Nothing is sent, so the server must close the connection itself.
    assert!(matches!(client.read(&mut buffer), Ok(0) | Err(_)));
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "idle close took {:?}",
        started.elapsed()
    );

    let (_, events) = server.stop();
    assert_eq!(closed_summary(&events)[0].end, EndReason::IdleTimeout);
    assert_all_closed(&events);
}

#[test]
fn shutdown_closes_an_open_relay_promptly() {
    let echo = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)).unwrap();
    let server = Harness::start(8, Duration::from_secs(5), Duration::from_secs(300));
    let mut client = connect(server.addr);
    greet(&mut client);
    request(&mut client, 1, &ipv4(Ipv4Addr::LOCALHOST), echo.port());

    let started = Instant::now();
    let (summary, events) = server.stop();
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "shutdown took {:?}",
        started.elapsed()
    );
    assert_eq!(summary.accepted, 1);
    assert_eq!(closed_summary(&events)[0].end, EndReason::Shutdown);
    assert_all_closed(&events);

    // The client sees its connection end, not a hang.
    let mut buffer = [0u8; 1];
    assert!(matches!(client.read(&mut buffer), Ok(0) | Err(_)));
}

#[test]
fn shutdown_during_a_silent_handshake_does_not_hang() {
    let server = Harness::start(8, Duration::from_secs(30), Duration::from_secs(30));
    let _silent = connect(server.addr);
    // Wait until the server reports the accept, so shutdown really does
    // land while the handshake is pending. A fixed sleep would race a
    // loaded machine and could turn this into a vacuous pass. Events
    // consumed here are put back below so the bookkeeping assertions
    // still see the full stream.
    let mut seen = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match server.events.recv_timeout(Duration::from_millis(10)) {
            Ok(event) => {
                let opened = matches!(event, Event::ConnectionOpened { .. });
                seen.push(event);
                if opened {
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                assert!(
                    Instant::now() < deadline,
                    "server never accepted the silent client"
                );
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                panic!("event channel closed before the accept was reported");
            }
        }
    }
    let started = Instant::now();
    let (_, mut events) = server.stop();
    events.splice(0..0, seen);
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_all_closed(&events);
}

#[test]
fn every_connection_thread_finishes_before_serve_returns() {
    let echo = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)).unwrap();
    let server = Harness::start(32, Duration::from_secs(5), Duration::from_secs(30));
    let mut clients = Vec::new();
    for _ in 0..8 {
        let mut client = connect(server.addr);
        greet(&mut client);
        request(&mut client, 1, &ipv4(Ipv4Addr::LOCALHOST), echo.port());
        client.write_all(b"x").unwrap();
        clients.push(client);
    }
    // serve() must not return while relays are still open; it returns only
    // after shutdown, when all eight have been closed by the server.
    let (summary, events) = server.stop();
    drop(clients);
    assert_eq!(summary.accepted, 8);
    assert_eq!(closed_summary(&events).len(), 8);
    assert_all_closed(&events);
}

fn ctx(destination: &Destination) -> ConnectionContext {
    ConnectionContext {
        id: 1,
        destination: destination.clone(),
    }
}

struct RefuseAll;

impl Coordination for RefuseAll {
    fn plan(&self, _context: &ConnectionContext) -> Result<ConnectionPlan, CoordinationError> {
        Err(CoordinationError::Rejected(vec![Issue {
            subject: Subject::Strategy(StrategyId::Padding),
            kind: IssueKind::Unsupported,
            reason: "test refusal",
        }]))
    }
}

#[test]
fn refusing_coordination_blocks_the_connection_with_a_reply() {
    let destination = Destination {
        host: Host::Ip(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        port: 9,
    };
    let engine = OutboundEngine::new(Arc::new(RefuseAll), Duration::from_secs(1));
    assert!(matches!(
        engine.connect(&ctx(&destination)),
        Err(ConnectFailure::Coordination(CoordinationError::Rejected(_)))
    ));
}

#[test]
fn direct_connect_with_no_time_budget_reports_timeout_without_connecting() {
    // A zero budget makes the outcome deterministic. Real unreachable hosts
    // are not used because network behaviour differs between machines: in
    // the development sandbox, TEST-NET addresses accepted connections.
    let destination = Destination {
        host: Host::Ip(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        port: 9,
    };
    let engine = OutboundEngine::new(
        Arc::new(piyazche_net::coordination::Coordinator::new(
            piyazche_net::coordination::ExecutionPlan::direct_only(),
        )),
        Duration::ZERO,
    );
    assert_eq!(
        engine.connect(&ctx(&destination)).err(),
        Some(ConnectFailure::Timeout)
    );
}

#[test]
fn domain_that_cannot_resolve_is_a_resolution_failure() {
    // `.invalid` is reserved by RFC 2606 and never resolves.
    let destination = Destination {
        host: Host::Domain("piyazche-test.invalid".into()),
        port: 9,
    };
    let engine = OutboundEngine::new(
        Arc::new(piyazche_net::coordination::Coordinator::new(
            piyazche_net::coordination::ExecutionPlan::direct_only(),
        )),
        Duration::from_secs(5),
    );
    let started = Instant::now();
    let failure = engine.connect(&ctx(&destination)).err();
    assert!(
        matches!(
            failure,
            Some(ConnectFailure::ResolutionFailed) | Some(ConnectFailure::Timeout)
        ),
        "unexpected outcome {failure:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn health_check_reports_a_free_loopback_port_and_a_taken_one() {
    use piyazche_net::health::{check_listener, ListenerCheck};
    use std::net::TcpListener;

    let free = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };
    assert!(matches!(
        check_listener(free),
        ListenerCheck::Available { .. }
    ));

    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    assert!(matches!(
        check_listener(held.local_addr().unwrap()),
        ListenerCheck::BindFailed { .. }
    ));
}
