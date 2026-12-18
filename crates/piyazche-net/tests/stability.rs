//! Stability, fault injection, and resource-limit tests.
//!
//! Everything runs on loopback with local mock peers. Waits are bounded by
//! deadlines, and synchronisation uses channels rather than fixed sleeps. Where
//! a scenario needs a client to pause, the pause is part of the scenario, with
//! margins far larger than the timing it exercises. Assertions use our own end
//! reasons and counters, not operating-system error strings.

mod common;

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown as NetShutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use common::*;
use piyazche_net::coordination::{
    ConnectionContext, ConnectionPlan, Coordination, CoordinationError, CoordinationSettings,
    Coordinator, ExecutionPlan, FallbackRule, SelectionMode, StrategyRequest, UnsupportedPolicy,
};
use piyazche_net::strategy::segmentation::{SegmentationSettings, SkipReason};
use piyazche_net::{EndReason, Event, HandshakeFailure, StrategyId};

/// Upper bound for any wait that is expected to succeed.
const DEADLINE: Duration = Duration::from_secs(10);

fn localhost() -> Ipv4Addr {
    Ipv4Addr::LOCALHOST
}

/// Returns a loopback port with nothing listening on it.
fn closed_port() -> u16 {
    let listener = TcpListener::bind((localhost(), 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

/// A TLS ClientHello record with `extension_bytes` of extension data.
fn client_hello(extension_bytes: usize) -> Vec<u8> {
    let mut body = vec![0x03, 0x03];
    body.extend(std::iter::repeat_n(0x5A, 32));
    body.push(0);
    body.extend_from_slice(&[0x00, 0x04, 0x13, 0x01, 0x13, 0x02]);
    body.extend_from_slice(&[0x01, 0x00]);
    body.extend_from_slice(&u16::try_from(extension_bytes).unwrap().to_be_bytes());
    body.extend(std::iter::repeat_n(0xE7, extension_bytes));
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

/// Collects events from the harness until `done` matches one of them, or the
/// deadline passes. Returns everything collected.
fn collect_until(harness: &Harness, done: impl Fn(&Event) -> bool) -> Vec<Event> {
    let deadline = Instant::now() + DEADLINE;
    let mut seen = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match harness
            .events
            .recv_timeout(remaining.max(Duration::from_millis(1)))
        {
            Ok(event) => {
                let hit = done(&event);
                seen.push(event);
                if hit {
                    return seen;
                }
            }
            Err(_) => return seen,
        }
        if Instant::now() >= deadline {
            return seen;
        }
    }
}

/// Connects and completes the SOCKS5 greeting, retrying while the server is
/// at capacity. A rejected connection is closed before the greeting reply, so
/// the retry only spans the window in which a released slot becomes free.
fn connect_when_free(addr: SocketAddr) -> TcpStream {
    let deadline = Instant::now() + DEADLINE;
    loop {
        let mut client = connect(addr);
        // A rejected connection may already be closed, so this write may fail.
        let _ = client.write_all(&[5, 1, 0]);
        let mut choice = [0u8; 2];
        if client.read_exact(&mut choice).is_ok() && choice == [5, 0] {
            return client;
        }
        assert!(Instant::now() < deadline, "no slot became free in time");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Requests a connection to `port` on loopback and returns the reply code.
fn connect_to(client: &mut TcpStream, port: u16) -> u8 {
    request(client, 1, &ipv4(localhost()), port).code
}

/// Writes `payload` through an established relay and checks the echo.
fn echo_round_trip(client: &mut TcpStream, payload: &[u8]) {
    client.write_all(payload).unwrap();
    let mut back = vec![0u8; payload.len()];
    client.read_exact(&mut back).unwrap();
    assert_eq!(back, payload, "echo must return the exact bytes");
}

// ---------------------------------------------------------------------------
// 1. Repeated connection creation and closure
// ---------------------------------------------------------------------------

#[test]
fn repeated_connections_open_and_close_without_leaking_slots() {
    let Some(echo) = Echo::start(IpAddr::V4(localhost())) else {
        return;
    };
    // Two slots only: a leaked slot would make the loop below fail quickly.
    let harness = Harness::start(2, Duration::from_secs(5), Duration::from_secs(30));
    for round in 0..200u32 {
        let mut client = connect_when_free(harness.addr);
        assert_eq!(connect_to(&mut client, echo.port()), 0, "round {round}");
        echo_round_trip(&mut client, &round.to_be_bytes());
        client.shutdown(NetShutdown::Write).unwrap();
        let mut rest = Vec::new();
        client.read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty());
    }
    let (summary, events) = harness.stop();
    assert_eq!(summary.accepted, 200);
    assert_eq!(summary.completed, 200);
    assert_eq!(summary.failed, 0);
    assert!(summary.peak_active <= 2, "peak {}", summary.peak_active);
    assert_ledger_balanced(&summary);
    assert_all_closed(&events);
}

// ---------------------------------------------------------------------------
// 2. Abrupt disconnect during SOCKS5 negotiation
// ---------------------------------------------------------------------------

#[test]
fn abrupt_disconnect_during_negotiation_is_a_truncated_handshake() {
    let harness = Harness::start(8, Duration::from_secs(5), Duration::from_secs(30));
    {
        // Greeting promises two methods; the client sends one and disappears.
        let mut client = connect(harness.addr);
        client.write_all(&[5, 2, 0]).unwrap();
    }
    let events = collect_until(&harness, |e| matches!(e, Event::HandshakeFailed { .. }));
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::HandshakeFailed {
                reason: HandshakeFailure::Truncated,
                ..
            }
        )),
        "{events:?}"
    );
    // The listener is still serving. A client that greets and then leaves is
    // also a truncated handshake, and it is counted as one.
    {
        let mut client = connect(harness.addr);
        greet(&mut client);
    }
    let second = collect_until(&harness, |e| matches!(e, Event::HandshakeFailed { .. }));
    assert!(second.iter().any(|e| matches!(
        e,
        Event::HandshakeFailed {
            reason: HandshakeFailure::Truncated,
            ..
        }
    )));
    let (summary, _) = harness.stop();
    assert_eq!(summary.failed, 2);
    assert_ledger_balanced(&summary);
}

// ---------------------------------------------------------------------------
// 3. Client disconnect during outbound connection establishment
// ---------------------------------------------------------------------------

/// Blocks the first plan until released, so a test controls when the outbound
/// step runs. This stands in for a slow connect without depending on the
/// network.
struct GatedOnce {
    armed: AtomicBool,
    entered: Mutex<Sender<()>>,
    release: Mutex<Receiver<()>>,
    inner: Coordinator,
}

impl Coordination for GatedOnce {
    fn plan(&self, context: &ConnectionContext) -> Result<ConnectionPlan, CoordinationError> {
        if self.armed.swap(false, Ordering::SeqCst) {
            let _ = self.entered.lock().unwrap().send(());
            let _ = self.release.lock().unwrap().recv_timeout(DEADLINE);
        }
        self.inner.plan(context)
    }
}

#[test]
fn client_disconnect_during_outbound_establishment_releases_the_slot() {
    let Some(echo) = Echo::start(IpAddr::V4(localhost())) else {
        return;
    };
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let coordination = Arc::new(GatedOnce {
        armed: AtomicBool::new(true),
        entered: Mutex::new(entered_tx),
        release: Mutex::new(release_rx),
        inner: Coordinator::new(ExecutionPlan::direct_only()),
    });
    // One slot: the test proves the slot comes back after the abandoned attempt.
    let harness = Harness::start_with_coordination(
        1,
        Duration::from_secs(5),
        Duration::from_secs(30),
        coordination,
    );

    {
        let mut client = connect(harness.addr);
        greet(&mut client);
        client
            .write_all(&[5, 1, 0, 1, 127, 0, 0, 1])
            .and_then(|()| client.write_all(&echo.port().to_be_bytes()))
            .unwrap();
        entered_rx
            .recv_timeout(DEADLINE)
            .expect("the server must reach the outbound step");
        // The client gives up while the outbound step is still pending.
    }
    release_tx.send(()).unwrap();

    let events = collect_until(&harness, |e| {
        matches!(
            e,
            Event::ConnectionClosed { .. } | Event::ConnectFailed { .. }
        )
    });
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::ConnectionClosed { .. } | Event::ConnectFailed { .. }
        )),
        "the abandoned connection must reach a terminal event: {events:?}"
    );

    // The single slot is free again, and a new client works end to end.
    let mut client = connect_when_free(harness.addr);
    assert_eq!(connect_to(&mut client, echo.port()), 0);
    echo_round_trip(&mut client, b"after the abandoned attempt");
    client.shutdown(NetShutdown::Write).unwrap();
    let mut rest = Vec::new();
    client.read_to_end(&mut rest).unwrap();

    let (summary, _) = harness.stop();
    assert_ledger_balanced(&summary);
    assert!(summary.peak_active <= 1);
}

// ---------------------------------------------------------------------------
// 4. Reset or broken pipe during relay
// ---------------------------------------------------------------------------

/// A destination that reads one byte, then closes with data still unread.
/// Closing with unread data makes the kernel send a reset, which the relay
/// sees as a socket error.
fn reset_destination() -> SocketAddr {
    let listener = TcpListener::bind((localhost(), 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut first = [0u8; 1];
            let _ = stream.read(&mut first);
            // Dropping here, with the rest of the client's data unread.
        }
    });
    addr
}

#[test]
fn reset_during_relay_ends_the_connection_and_the_server_survives() {
    let destination = reset_destination();
    let harness = Harness::start(4, Duration::from_secs(5), Duration::from_secs(30));
    let mut client = connect(harness.addr);
    greet(&mut client);
    let reply = request(&mut client, 1, &ipv4(localhost()), destination.port());
    assert_eq!(reply.code, 0);
    // Send more than the destination will read. Write errors are expected
    // once the reset arrives, so the result is not checked.
    let _ = client.write_all(&[0xAB; 4096]);

    let events = collect_until(&harness, |e| matches!(e, Event::ConnectionClosed { .. }));
    let closed = events.iter().find_map(|e| match e {
        Event::ConnectionClosed { summary, .. } => Some(*summary),
        _ => None,
    });
    let closed = closed.expect("the reset relay must close");
    assert_eq!(closed.end, EndReason::Error);

    // A new client is served after the reset.
    let Some(echo) = Echo::start(IpAddr::V4(localhost())) else {
        let (summary, _) = harness.stop();
        assert_ledger_balanced(&summary);
        return;
    };
    let mut next = connect_when_free(harness.addr);
    assert_eq!(connect_to(&mut next, echo.port()), 0);
    echo_round_trip(&mut next, b"still serving");

    let (summary, _) = harness.stop();
    assert_eq!(summary.failed, 1);
    assert_ledger_balanced(&summary);
}

// ---------------------------------------------------------------------------
// 5. Slow and incomplete SOCKS5 requests
// ---------------------------------------------------------------------------

#[test]
fn a_stalled_greeting_times_out_while_other_clients_are_served() {
    let Some(echo) = Echo::start(IpAddr::V4(localhost())) else {
        return;
    };
    let harness = Harness::start(8, Duration::from_millis(500), Duration::from_secs(30));

    // The stalled client sends the greeting and then nothing.
    let mut stalled = connect(harness.addr);
    stalled.write_all(&[5, 1, 0]).unwrap();
    let mut choice = [0u8; 2];
    stalled.read_exact(&mut choice).unwrap();

    // Another client is served while the first one is still stalled.
    let mut other = connect(harness.addr);
    greet(&mut other);
    assert_eq!(connect_to(&mut other, echo.port()), 0);
    echo_round_trip(&mut other, b"not blocked by the stall");
    other.shutdown(NetShutdown::Write).unwrap();
    let mut rest = Vec::new();
    other.read_to_end(&mut rest).unwrap();

    // The server closes the stalled client at its handshake deadline.
    let mut tail = Vec::new();
    stalled.read_to_end(&mut tail).unwrap();
    assert!(tail.is_empty());

    let (summary, events) = harness.stop();
    assert!(events.iter().any(|e| matches!(
        e,
        Event::HandshakeFailed {
            reason: HandshakeFailure::Timeout,
            ..
        }
    )));
    assert_ledger_balanced(&summary);
}

#[test]
fn a_slowly_trickled_request_completes_within_the_deadline() {
    let Some(echo) = Echo::start(IpAddr::V4(localhost())) else {
        return;
    };
    // Generous deadline: the trickle takes well under it.
    let harness = Harness::start(8, Duration::from_millis(1500), Duration::from_secs(30));
    let mut client = connect(harness.addr);
    for byte in [5u8, 1, 0] {
        client.write_all(&[byte]).unwrap();
        thread::sleep(Duration::from_millis(20));
    }
    let mut choice = [0u8; 2];
    client.read_exact(&mut choice).unwrap();
    assert_eq!(choice, [5, 0]);
    let request_bytes = [5u8, 1, 0, 1, 127, 0, 0, 1];
    for byte in request_bytes {
        client.write_all(&[byte]).unwrap();
        thread::sleep(Duration::from_millis(20));
    }
    client.write_all(&echo.port().to_be_bytes()).unwrap();
    let reply = read_reply(&mut client);
    assert_eq!(reply.code, 0);
    echo_round_trip(&mut client, b"trickled");
    client.shutdown(NetShutdown::Write).unwrap();
    let mut rest = Vec::new();
    client.read_to_end(&mut rest).unwrap();
    let (summary, _) = harness.stop();
    assert_eq!(summary.completed, 1);
    assert_eq!(summary.failed, 0);
}

// ---------------------------------------------------------------------------
// 6. Incomplete or slowly delivered ClientHello data
// ---------------------------------------------------------------------------

#[test]
fn an_incomplete_client_hello_is_forwarded_unchanged_at_the_deadline() {
    let Some(echo) = Echo::start(IpAddr::V4(localhost())) else {
        return;
    };
    let harness = Harness::start_with_coordination(
        8,
        Duration::from_millis(800),
        Duration::from_secs(30),
        Arc::new(Coordinator::new(segmentation_plan(16, 0))),
    );
    let record = client_hello(64);
    let partial = &record[..10];

    let mut client = connect(harness.addr);
    greet(&mut client);
    assert_eq!(connect_to(&mut client, echo.port()), 0);
    client.write_all(partial).unwrap();

    // Nothing else is sent. At the deadline the partial bytes go out as they
    // were received, and the echo returns exactly them.
    let mut back = vec![0u8; partial.len()];
    client.read_exact(&mut back).unwrap();
    assert_eq!(back, partial, "partial bytes must be forwarded unchanged");

    let events = collect_until(&harness, |e| matches!(e, Event::StrategySkipped { .. }));
    assert!(events.iter().any(|e| matches!(
        e,
        Event::StrategySkipped {
            strategy: StrategyId::Segmentation,
            reason: SkipReason::Timeout,
            ..
        }
    )));
    client.shutdown(NetShutdown::Write).unwrap();
    let mut rest = Vec::new();
    client.read_to_end(&mut rest).unwrap();
    let (summary, _) = harness.stop();
    assert_eq!(summary.segmented_connections, 0);
    assert_ledger_balanced(&summary);
}

#[test]
fn a_slowly_delivered_client_hello_is_segmented_with_exact_bytes() {
    let Some(echo) = Echo::start(IpAddr::V4(localhost())) else {
        return;
    };
    let harness = Harness::start_with_coordination(
        8,
        Duration::from_secs(5),
        Duration::from_secs(30),
        Arc::new(Coordinator::new(segmentation_plan(32, 0))),
    );
    let record = client_hello(96);
    let mut client = connect(harness.addr);
    greet(&mut client);
    assert_eq!(connect_to(&mut client, echo.port()), 0);
    // Deliver the record in three pieces, each well inside the deadline.
    client.write_all(&record[..5]).unwrap();
    thread::sleep(Duration::from_millis(30));
    client.write_all(&record[5..40]).unwrap();
    thread::sleep(Duration::from_millis(30));
    client.write_all(&record[40..]).unwrap();

    let mut back = vec![0u8; record.len()];
    client.read_exact(&mut back).unwrap();
    assert_eq!(back, record, "segmented bytes must reassemble exactly");
    client.shutdown(NetShutdown::Write).unwrap();
    let mut rest = Vec::new();
    client.read_to_end(&mut rest).unwrap();

    let (summary, _) = harness.stop();
    assert_eq!(summary.segmented_connections, 1);
    assert_eq!(
        summary.segmented_writes,
        record.len().div_ceil(32) as u64,
        "writes must equal the real application writes"
    );
    assert_ledger_balanced(&summary);
}

// ---------------------------------------------------------------------------
// 7. Timeout during segmentation (write stall)
// ---------------------------------------------------------------------------

#[test]
fn a_destination_that_stops_reading_ends_by_idle_timeout_with_exact_counts() {
    // The destination accepts and then does not read until the test releases
    // it. The relay's writes therefore stall. After release it drains what
    // arrived and reports the count.
    let listener = TcpListener::bind((localhost(), 0)).unwrap();
    let destination = listener.local_addr().unwrap();
    let (report_tx, report_rx) = mpsc::channel::<u64>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = release_rx.recv_timeout(DEADLINE);
            let mut received = 0u64;
            let mut buffer = [0u8; 65536];
            let _ = stream.set_read_timeout(Some(DEADLINE));
            loop {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => received += n as u64,
                }
            }
            let _ = report_tx.send(received);
        }
    });

    let harness = Harness::start(4, Duration::from_secs(5), Duration::from_millis(800));
    let mut client = connect(harness.addr);
    greet(&mut client);
    assert_eq!(connect_to(&mut client, destination.port()), 0);
    // Far more than the socket buffers hold, so the relay's writes must stall.
    let writer = thread::spawn(move || {
        let payload = vec![0x5Au8; 8 * 1024 * 1024];
        // Errors are expected once the relay closes; the count is what matters.
        let _ = client.write_all(&payload);
        client
    });

    let events = collect_until(&harness, |e| matches!(e, Event::ConnectionClosed { .. }));
    let closed = events
        .iter()
        .find_map(|e| match e {
            Event::ConnectionClosed { summary, .. } => Some(*summary),
            _ => None,
        })
        .expect("the stalled relay must close");
    assert_eq!(closed.end, EndReason::IdleTimeout);

    release_tx.send(()).unwrap();
    let received = report_rx
        .recv_timeout(DEADLINE)
        .expect("destination report");
    assert_eq!(
        closed.bytes_up, received,
        "the counter must equal the bytes the destination really received"
    );
    assert!(
        closed.bytes_up < 8 * 1024 * 1024,
        "the stall must cut the transfer short"
    );
    let _ = writer.join();
    let (summary, _) = harness.stop();
    assert_ledger_balanced(&summary);
}

// ---------------------------------------------------------------------------
// 8 and 9. max_connections saturation, and reuse after release
// ---------------------------------------------------------------------------

#[test]
fn saturation_rejects_excess_connections_cleanly() {
    let harness = Harness::start(2, Duration::from_secs(10), Duration::from_secs(30));
    // Two clients hold both slots by staying in the handshake.
    let holder_a = connect(harness.addr);
    let holder_b = connect(harness.addr);

    let mut excess = connect(harness.addr);
    let mut buffer = [0u8; 2];
    // The excess connection is closed without any reply.
    let outcome = excess.read(&mut buffer);
    assert!(
        matches!(outcome, Ok(0) | Err(_)),
        "a rejected connection must be closed, got {outcome:?}"
    );
    drop(excess);

    drop(holder_a);
    drop(holder_b);
    let events = collect_until(&harness, |e| matches!(e, Event::ConnectionRejected { .. }));
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::ConnectionRejected { .. })));
    let (summary, _) = harness.stop();
    assert_eq!(summary.rejected, 1);
    assert_eq!(summary.peak_active, 2);
    assert_ledger_balanced(&summary);
}

#[test]
fn a_released_slot_accepts_a_new_connection() {
    let Some(echo) = Echo::start(IpAddr::V4(localhost())) else {
        return;
    };
    let harness = Harness::start(2, Duration::from_secs(5), Duration::from_secs(30));
    // Fill both slots with completed sessions, then reuse them repeatedly.
    for round in 0..6 {
        let mut client = connect_when_free(harness.addr);
        assert_eq!(connect_to(&mut client, echo.port()), 0, "round {round}");
        echo_round_trip(&mut client, b"reuse");
        client.shutdown(NetShutdown::Write).unwrap();
        let mut rest = Vec::new();
        client.read_to_end(&mut rest).unwrap();
    }
    let (summary, _) = harness.stop();
    assert_eq!(summary.completed, 6);
    assert!(summary.peak_active <= 2);
    assert_ledger_balanced(&summary);
}

// ---------------------------------------------------------------------------
// 10. Concurrent connections with exact counters
// ---------------------------------------------------------------------------

#[test]
fn concurrent_clients_produce_exact_active_completed_and_failed_counts() {
    let Some(echo) = Echo::start(IpAddr::V4(localhost())) else {
        return;
    };
    let refused = closed_port();
    let harness = Harness::start(64, Duration::from_secs(5), Duration::from_secs(30));
    let addr = harness.addr;

    const THREADS: usize = 12;
    const OPS: usize = 6;
    let mut workers = Vec::new();
    for _ in 0..THREADS {
        let echo_port = echo.port();
        workers.push(thread::spawn(move || {
            for op in 0..OPS {
                match op % OPS {
                    // Abrupt disconnect during the greeting.
                    0 => {
                        let mut client = connect(addr);
                        client.write_all(&[5]).unwrap();
                    }
                    // Destination refused.
                    1 => {
                        let mut client = connect(addr);
                        greet(&mut client);
                        let reply = request(&mut client, 1, &ipv4(localhost()), refused);
                        assert_eq!(reply.code, 5, "connection refused reply");
                    }
                    // Successful echo.
                    _ => {
                        let mut client = connect(addr);
                        greet(&mut client);
                        assert_eq!(connect_to(&mut client, echo_port), 0);
                        echo_round_trip(&mut client, &[op as u8; 100]);
                        client.shutdown(NetShutdown::Write).unwrap();
                        let mut rest = Vec::new();
                        client.read_to_end(&mut rest).unwrap();
                    }
                }
            }
        }));
    }
    for worker in workers {
        worker.join().expect("client thread");
    }

    let (summary, events) = harness.stop();
    let per_thread_failed = 2; // one abrupt greeting, one refused connect
    let per_thread_completed = OPS - per_thread_failed;
    assert_eq!(summary.accepted, (THREADS * OPS) as u64);
    assert_eq!(summary.completed, (THREADS * per_thread_completed) as u64);
    assert_eq!(summary.failed, (THREADS * per_thread_failed) as u64);
    assert_eq!(summary.rejected, 0);
    // A finished client's handler may still hold its slot briefly, so the peak
    // can exceed the thread count. It can never exceed the configured limit.
    assert!(summary.peak_active >= 1 && summary.peak_active <= 64);
    assert_ledger_balanced(&summary);
    assert_all_closed(&events);
}

// ---------------------------------------------------------------------------
// 12. Survival after many independent failures, including a panic
// ---------------------------------------------------------------------------

/// Panics for one planted destination port. The panic happens inside the
/// connection's own thread, so it must not end the listener.
struct PanicOnPort {
    port: u16,
    inner: Coordinator,
}

impl Coordination for PanicOnPort {
    fn plan(&self, context: &ConnectionContext) -> Result<ConnectionPlan, CoordinationError> {
        if context.destination.port == self.port {
            panic!("planted panic for the fault-injection test");
        }
        self.inner.plan(context)
    }
}

#[test]
fn the_server_survives_many_independent_failures_including_a_panic() {
    let Some(echo) = Echo::start(IpAddr::V4(localhost())) else {
        return;
    };
    const PANIC_PORT: u16 = 1;
    let harness = Harness::start_with_coordination(
        8,
        Duration::from_secs(2),
        Duration::from_secs(30),
        Arc::new(PanicOnPort {
            port: PANIC_PORT,
            inner: Coordinator::new(ExecutionPlan::direct_only()),
        }),
    );

    // 1. Abrupt close during the greeting.
    {
        let mut c = connect(harness.addr);
        c.write_all(&[5]).unwrap();
    }
    // 2. Wrong SOCKS version.
    {
        let mut c = connect(harness.addr);
        c.write_all(&[4, 1, 0]).unwrap();
        let mut rest = Vec::new();
        let _ = c.read_to_end(&mut rest);
    }
    // 3. Unsupported command (BIND) gets a reply, then the connection closes.
    {
        let mut c = connect(harness.addr);
        greet(&mut c);
        assert_eq!(request(&mut c, 2, &ipv4(localhost()), 9).code, 7);
    }
    // 4. Truncated request.
    {
        let mut c = connect(harness.addr);
        greet(&mut c);
        c.write_all(&[5, 1, 0, 1, 127]).unwrap();
    }
    // 5. Destination that panics the planner. The panicking connection never
    // sends a reply, so the request is written raw and its outcome is ignored.
    {
        let mut c = connect(harness.addr);
        greet(&mut c);
        let mut message = vec![5, 1, 0, 1, 127, 0, 0, 1];
        message.extend_from_slice(&PANIC_PORT.to_be_bytes());
        let _ = c.write_all(&message);
        let mut sink = [0u8; 10];
        let _ = c.read(&mut sink);
    }
    // 6. Refused destination.
    {
        let mut c = connect(harness.addr);
        greet(&mut c);
        assert_eq!(connect_to(&mut c, closed_port()), 5);
    }

    // The listener still serves a normal client.
    let mut good = connect_when_free(harness.addr);
    assert_eq!(connect_to(&mut good, echo.port()), 0);
    echo_round_trip(&mut good, b"survived");
    good.shutdown(NetShutdown::Write).unwrap();
    let mut rest = Vec::new();
    good.read_to_end(&mut rest).unwrap();

    // `stop` panics if `serve` panicked, so a clean return proves the listener
    // survived the injected panic.
    let (summary, events) = harness.stop();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::HandlerPanicked { .. })),
        "the panic must be reported as a failed connection: {events:?}"
    );
    assert!(summary.failed >= 5, "failed {}", summary.failed);
    assert_eq!(summary.completed, 1);
    assert_ledger_balanced(&summary);
    assert_all_closed(&events);
}

// ---------------------------------------------------------------------------
// 13. Privacy through the real event path
// ---------------------------------------------------------------------------

#[test]
fn failure_events_never_carry_planted_hosts_addresses_or_payloads() {
    const PLANTED_HOST: &str = "planted-secret-host-7f3a.invalid";
    const PLANTED_PAYLOAD: &[u8] = b"PLANTED-PAYLOAD-91c2-SECRET";
    let harness = Harness::start(8, Duration::from_secs(2), Duration::from_secs(30));

    // A garbage greeting carrying the planted payload.
    {
        let mut c = connect(harness.addr);
        let mut bytes = vec![0x09];
        bytes.extend_from_slice(PLANTED_PAYLOAD);
        let _ = c.write_all(&bytes);
        let mut rest = Vec::new();
        let _ = c.read_to_end(&mut rest);
    }
    // A request for a planted host name that cannot resolve.
    {
        let mut c = connect(harness.addr);
        greet(&mut c);
        let reply = request(&mut c, 1, &domain(PLANTED_HOST), 9);
        assert_ne!(reply.code, 0);
    }
    // A request for a planted loopback address with no listener.
    {
        let mut c = connect(harness.addr);
        greet(&mut c);
        let reply = request(&mut c, 1, &ipv4(localhost()), closed_port());
        assert_eq!(reply.code, 5);
    }

    let (summary, events) = harness.stop();
    let rendered = format!("{events:?} {summary:?}");
    for forbidden in [
        PLANTED_HOST,
        "planted-secret",
        "PLANTED-PAYLOAD",
        "127.0.0.1",
        "::1",
    ] {
        assert!(
            !rendered.contains(forbidden),
            "event output leaked {forbidden:?}: {rendered}"
        );
    }
    assert_ledger_balanced(&summary);
}

// ---------------------------------------------------------------------------
// Server-level behaviour around shutdown
// ---------------------------------------------------------------------------

#[test]
fn shutdown_with_several_stalled_clients_finishes_within_the_handshake_bound() {
    let harness = Harness::start(8, Duration::from_secs(10), Duration::from_secs(30));
    let mut stalled: Vec<TcpStream> = (0..4).map(|_| connect(harness.addr)).collect();
    for client in &mut stalled {
        client.write_all(&[5]).unwrap();
    }
    // Stop only after every stalled client has been accepted. Events read here
    // are kept, so the closed-versus-opened check still sees all of them.
    let mut events = Vec::new();
    let deadline = Instant::now() + DEADLINE;
    let mut opened = 0;
    while opened < 4 {
        let event = harness
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("all four clients must be accepted");
        if matches!(event, Event::ConnectionOpened { .. }) {
            opened += 1;
        }
        events.push(event);
    }
    let started = Instant::now();
    let (summary, rest) = harness.stop();
    events.extend(rest);
    let elapsed = started.elapsed();
    // Shutdown is noticed within a poll interval, far below the 10 s handshake.
    assert!(
        elapsed < Duration::from_secs(5),
        "shutdown took {elapsed:?} with stalled clients"
    );
    // Handshakes cut short by shutdown are a clean end, not failures. Every
    // stalled client is still accounted for exactly once.
    assert_eq!(summary.failed, 0, "{summary:?}");
    assert_eq!(summary.completed, 4, "{summary:?}");
    assert_ledger_balanced(&summary);
    assert_all_closed(&events);
    drop(stalled);
}

// ---------------------------------------------------------------------------
// Client leaves after the destination is reached
// ---------------------------------------------------------------------------

#[test]
fn a_client_that_leaves_after_connect_is_never_reported_as_a_destination_failure() {
    // The destination is reachable. The client sends a valid CONNECT and then
    // closes while the server is still busy. Depending on timing the server
    // either writes the reply into a dead socket, or notices the close during
    // relay. In both cases the destination was reached, so the result must not
    // be `ConnectFailed`, and every connection must reach one terminal event.
    let Some(echo) = Echo::start(IpAddr::V4(localhost())) else {
        return;
    };
    let harness = Harness::start(4, Duration::from_secs(5), Duration::from_secs(30));
    {
        let mut client = connect(harness.addr);
        greet(&mut client);
        client
            .write_all(&[5, 1, 0, 1, 127, 0, 0, 1])
            .and_then(|()| client.write_all(&echo.port().to_be_bytes()))
            .unwrap();
        // Drop without reading the reply.
    }
    let events = collect_until(&harness, |e| {
        matches!(
            e,
            Event::ConnectionClosed { .. }
                | Event::ConnectFailed { .. }
                | Event::HandshakeFailed { .. }
        )
    });
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::ConnectFailed { .. })),
        "a destination that was reached must not be reported as a connect failure: {events:?}"
    );
    let (summary, rest) = harness.stop();
    assert!(rest
        .iter()
        .all(|e| !matches!(e, Event::ConnectFailed { .. })));
    assert_ledger_balanced(&summary);
    assert_eq!(summary.accepted, 1);
    assert_eq!(summary.completed + summary.failed, 1);
}
