//! Privacy of network events: planted destinations, client metadata, and
//! payload bytes must never appear in anything an event carries.
//!
//! Every event is checked through its full `Debug` output. Matching uses token
//! boundaries for numbers, so a planted port cannot pass because it happens to
//! be a substring of a counter.

mod common;

use std::io::{Read, Write};
use std::net::Ipv4Addr;
use std::time::Duration;

use common::*;
use piyazche_net::Event;

const CONNECT: u8 = 1;

/// Planted destination port. Distinctive, so token matching cannot collide with
/// durations or counters in debug output.
const PLANTED_PORT: u16 = 48611;

/// Planted payload. Payload bytes are forwarded, never logged.
const PAYLOAD_SECRET: &str = "PLANTED-PAYLOAD-SECRET-7f3a9c";
/// Planted host name. It resolves on loopback only.
const PLANTED_HOST: &str = "localhost";
/// Planted host name that never resolves (RFC 2606 `.invalid`).
const PLANTED_BAD_HOST: &str = "planted-host-5e21.invalid";

/// True when `needle` occurs in `haystack` as a whole token, not inside a longer
/// digit or letter run. Used for port numbers.
fn contains_token(haystack: &str, needle: &str) -> bool {
    haystack.match_indices(needle).any(|(start, _)| {
        let before = haystack[..start].chars().next_back();
        let after = haystack[start + needle.len()..].chars().next();
        let boundary = |c: Option<char>| c.is_none_or(|c| !c.is_ascii_alphanumeric());
        boundary(before) && boundary(after)
    })
}

#[test]
fn network_events_never_expose_destinations_clients_or_payload() {
    let echo = Echo::start(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST)).expect("echo server");
    let harness = Harness::start(16, Duration::from_secs(5), Duration::from_secs(30));

    // 1. Successful CONNECT by planted host name, with the secret in the payload.
    let mut client = connect(harness.addr);
    let client_port = client.local_addr().expect("client address").port();
    greet(&mut client);
    let reply = request(&mut client, CONNECT, &domain(PLANTED_HOST), echo.port());
    assert_eq!(reply.code, 0, "CONNECT by name must succeed");
    client
        .write_all(PAYLOAD_SECRET.as_bytes())
        .expect("send payload");
    let mut echoed = vec![0u8; PAYLOAD_SECRET.len()];
    client.read_exact(&mut echoed).expect("read echo");
    assert_eq!(echoed, PAYLOAD_SECRET.as_bytes());
    drop(client);

    // 2. CONNECT by planted IPv4 literal to the same echo server.
    let mut client = connect(harness.addr);
    greet(&mut client);
    let reply = request(
        &mut client,
        CONNECT,
        &ipv4(Ipv4Addr::LOCALHOST),
        echo.port(),
    );
    assert_eq!(reply.code, 0, "CONNECT by IPv4 literal must succeed");
    drop(client);

    // 3. CONNECT to a planted name that cannot resolve.
    let mut client = connect(harness.addr);
    greet(&mut client);
    let reply = request(
        &mut client,
        CONNECT,
        &domain(PLANTED_BAD_HOST),
        PLANTED_PORT,
    );
    assert_ne!(reply.code, 0, "unresolvable name must fail");
    drop(client);

    let (_summary, events) = harness.stop();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::ConnectionClosed { .. })),
        "the successful relays must have produced events: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::ConnectFailed { .. })),
        "the failed connect must have produced an event: {events:?}"
    );

    let rendered: Vec<String> = events.iter().map(|e| format!("{e:?}")).collect();
    for text in &rendered {
        for forbidden in [
            PLANTED_HOST,
            PLANTED_BAD_HOST,
            PAYLOAD_SECRET,
            "127.0.0.1",
            "::1",
            "localhost",
        ] {
            assert!(
                !text.contains(forbidden),
                "event leaks {forbidden:?}: {text}"
            );
        }
        for port in [echo.port(), client_port, PLANTED_PORT] {
            assert!(
                !contains_token(text, &port.to_string()),
                "event leaks port {port}: {text}"
            );
        }
    }
}

#[test]
fn token_matching_only_flags_whole_numbers() {
    assert!(contains_token("port: 40123,", "40123"));
    assert!(!contains_token("count=140123", "40123"));
    assert!(!contains_token("x40123", "40123"));
    assert!(contains_token("40123", "40123"));
}

/// A planted SNI host name inside a ClientHello that segmentation handles.
/// The name is payload, so it must never reach an event.
const PLANTED_SNI: &str = "planted-sni-host-44c2.example";

/// Builds a ClientHello record carrying `PLANTED_SNI` in an SNI extension.
fn client_hello_with_sni(host: &str) -> Vec<u8> {
    let name = host.as_bytes();
    // server_name extension: list length, name type 0, name length, name.
    let mut sni = Vec::new();
    sni.extend_from_slice(&u16::try_from(name.len() + 3).unwrap().to_be_bytes());
    sni.push(0);
    sni.extend_from_slice(&u16::try_from(name.len()).unwrap().to_be_bytes());
    sni.extend_from_slice(name);
    let mut extension = vec![0x00, 0x00];
    extension.extend_from_slice(&u16::try_from(sni.len()).unwrap().to_be_bytes());
    extension.extend_from_slice(&sni);

    let mut body = vec![0x03, 0x03];
    body.extend(std::iter::repeat_n(0x11, 32));
    body.push(0);
    body.extend_from_slice(&[0x00, 0x02, 0x13, 0x01]);
    body.extend_from_slice(&[0x01, 0x00]);
    body.extend_from_slice(&u16::try_from(extension.len()).unwrap().to_be_bytes());
    body.extend_from_slice(&extension);
    let mut handshake = vec![0x01];
    let len = body.len();
    handshake.extend_from_slice(&[(len >> 16) as u8, (len >> 8) as u8, len as u8]);
    handshake.extend_from_slice(&body);
    let mut record = vec![0x16, 0x03, 0x01];
    record.extend_from_slice(&u16::try_from(handshake.len()).unwrap().to_be_bytes());
    record.extend_from_slice(&handshake);
    record
}

#[test]
fn strategy_events_never_carry_planted_sni_or_payload() {
    use piyazche_net::coordination::{
        CoordinationSettings, ExecutionPlan, FallbackRule, SelectionMode, StrategyRequest,
        UnsupportedPolicy,
    };
    use piyazche_net::strategy::segmentation::SegmentationSettings;
    use piyazche_net::StrategyId;

    let echo = Echo::start(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST)).expect("echo server");
    let plan = ExecutionPlan::build(&CoordinationSettings {
        enabled_transports: Vec::new(),
        preferred: None,
        strategies: vec![
            StrategyRequest::Sni,
            StrategyRequest::Segmentation(SegmentationSettings::new(16, 0).unwrap()),
        ],
        policy: UnsupportedPolicy::Degrade,
        mode: SelectionMode::Auto,
        fallback: FallbackRule::default(),
    })
    .expect("degraded plan");
    let harness = Harness::start_with_plan(plan);

    let hello = client_hello_with_sni(PLANTED_SNI);
    let mut client = connect(harness.addr);
    greet(&mut client);
    let reply = request(
        &mut client,
        CONNECT,
        &ipv4(Ipv4Addr::LOCALHOST),
        echo.port(),
    );
    assert_eq!(reply.code, 0);
    client.write_all(&hello).expect("send hello");
    let mut echoed = vec![0u8; hello.len()];
    client.read_exact(&mut echoed).expect("read echo");
    assert_eq!(echoed, hello, "bytes must be exact");
    drop(client);

    // A refused connection to a planted name produces a failure event too.
    let mut client = connect(harness.addr);
    greet(&mut client);
    let _ = request(&mut client, CONNECT, &domain(PLANTED_SNI), 9);
    drop(client);

    let (summary, events) = harness.stop();
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::StrategyApplied {
                strategy: StrategyId::Segmentation,
                ..
            }
        )),
        "segmentation must have run: {events:?}"
    );
    assert!(summary.segmented_writes > 0);

    for event in &events {
        let text = format!("{event:?}");
        assert!(!text.contains(PLANTED_SNI), "event leaks SNI: {text}");
        assert!(
            !text.contains("planted-sni"),
            "event leaks SNI part: {text}"
        );
        assert!(!text.contains("127.0.0.1"), "event leaks address: {text}");
    }
}

/// Concurrent failures of every kind, each carrying planted destinations and
/// payload: truncated requests, refused connects, unresolvable names, and
/// handshake garbage. Retained events and the summary must stay clean, and the
/// ledger must balance.
#[test]
fn concurrent_failures_never_expose_planted_destinations_or_payload() {
    const HOST: &str = "planted-concurrent-host-2a8e.invalid";
    const PAYLOAD: &[u8] = b"PLANTED-CONCURRENT-PAYLOAD-5c19";
    const CLIENTS: usize = 24;

    let harness = Harness::start(CLIENTS, Duration::from_secs(2), Duration::from_secs(30));
    let addr = harness.addr;
    let workers: Vec<_> = (0..CLIENTS)
        .map(|n| {
            std::thread::spawn(move || {
                let mut c = connect(addr);
                match n % 4 {
                    0 => {
                        // Truncated request that carries the payload, then drop.
                        c.write_all(&[5, 1, 0]).ok();
                        let mut choice = [0u8; 2];
                        let _ = c.read_exact(&mut choice);
                        c.write_all(&[5, 1, 0, 3, 40]).ok();
                        c.write_all(PAYLOAD).ok();
                    }
                    1 => {
                        // Garbage greeting carrying the payload.
                        let mut bytes = vec![0x09];
                        bytes.extend_from_slice(PAYLOAD);
                        c.write_all(&bytes).ok();
                        let mut rest = Vec::new();
                        let _ = c.read_to_end(&mut rest);
                    }
                    2 => {
                        // Planted name that cannot resolve.
                        greet(&mut c);
                        let reply = request(&mut c, CONNECT, &domain(HOST), 48612);
                        assert_ne!(reply.code, 0, "unresolvable name must fail");
                    }
                    _ => {
                        // Planted loopback address with nothing listening.
                        greet(&mut c);
                        let port = {
                            let l = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                                .expect("bind");
                            l.local_addr().expect("addr").port()
                        };
                        let reply = request(&mut c, CONNECT, &ipv4(Ipv4Addr::LOCALHOST), port);
                        assert_eq!(reply.code, 5, "refused connect must map to 5");
                    }
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().expect("client thread");
    }

    let (summary, events) = harness.stop();
    assert_ledger_balanced(&summary);
    assert_eq!(
        summary.accepted, CLIENTS as u64,
        "every client was accepted"
    );
    assert!(summary.failed > 0, "failures must be counted: {summary:?}");

    let rendered = format!("{events:?} {summary:?}");
    for forbidden in [
        HOST,
        "planted-concurrent",
        "PLANTED-CONCURRENT",
        "127.0.0.1",
        "::1",
    ] {
        assert!(
            !rendered.contains(forbidden),
            "concurrent failure output leaked {forbidden:?}"
        );
    }
}
