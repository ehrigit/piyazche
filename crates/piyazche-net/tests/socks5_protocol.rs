//! SOCKS5 protocol behaviour over real loopback sockets.

mod common;

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};
use std::time::{Duration, Instant};

use common::*;
use piyazche_net::{Event, HandshakeFailure};

const CONNECT: u8 = 1;
const BIND: u8 = 2;
const UDP_ASSOCIATE: u8 = 3;

const REP_SUCCEEDED: u8 = 0;
const REP_GENERAL: u8 = 1;
const REP_CONNECTION_REFUSED: u8 = 5;
const REP_COMMAND_NOT_SUPPORTED: u8 = 7;
const REP_ADDRESS_NOT_SUPPORTED: u8 = 8;

fn harness() -> Harness {
    Harness::start(16, Duration::from_secs(5), Duration::from_secs(30))
}

/// Returns true when the peer closed without sending anything more.
///
/// A reset counts as closed. The server may close while unread client bytes
/// are still queued, and Linux then sends RST instead of FIN. A timeout does
/// not count: that would mean the server kept the connection open.
fn closed_without_reply(stream: &mut std::net::TcpStream) -> bool {
    let mut byte = [0u8; 1];
    match stream.read(&mut byte) {
        Ok(0) => true,
        Err(error) => matches!(
            error.kind(),
            std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::BrokenPipe
        ),
        Ok(_) => false,
    }
}

#[test]
fn successful_no_auth_handshake_selects_method_zero() {
    let server = harness();
    let mut client = connect(server.addr);
    client.write_all(&[5, 2, 2, 0]).unwrap();
    let mut choice = [0u8; 2];
    client.read_exact(&mut choice).unwrap();
    assert_eq!(choice, [5, 0]);
    drop(client);
    let (summary, events) = server.stop();
    assert_eq!(summary.accepted, 1);
    assert_all_closed(&events);
}

#[test]
fn unsupported_method_gets_no_acceptable_and_is_closed() {
    let server = harness();
    let mut client = connect(server.addr);
    client.write_all(&[5, 1, 2]).unwrap();
    let mut choice = [0u8; 2];
    client.read_exact(&mut choice).unwrap();
    assert_eq!(choice, [5, 0xFF]);
    assert!(closed_without_reply(&mut client));
    let (_, events) = server.stop();
    assert!(events.iter().any(|e| matches!(
        e,
        Event::HandshakeFailed {
            reason: HandshakeFailure::NoAcceptableMethod,
            ..
        }
    )));
    assert_all_closed(&events);
}

#[test]
fn invalid_version_is_closed_without_reply() {
    let server = harness();
    let mut client = connect(server.addr);
    client.write_all(&[4, 1, 0]).unwrap();
    assert!(closed_without_reply(&mut client));
    let (_, events) = server.stop();
    assert!(events.iter().any(|e| matches!(
        e,
        Event::HandshakeFailed {
            reason: HandshakeFailure::VersionMismatch,
            ..
        }
    )));
    assert_all_closed(&events);
}

#[test]
fn bind_and_udp_associate_are_refused_with_command_not_supported() {
    let server = harness();
    for command in [BIND, UDP_ASSOCIATE] {
        let mut client = connect(server.addr);
        greet(&mut client);
        let reply = request(&mut client, command, &ipv4(Ipv4Addr::LOCALHOST), 80);
        assert_eq!(reply.code, REP_COMMAND_NOT_SUPPORTED, "command {command}");
        assert!(closed_without_reply(&mut client));
    }
    let (_, events) = server.stop();
    assert_all_closed(&events);
}

#[test]
fn unknown_address_type_gets_address_type_not_supported() {
    let server = harness();
    let mut client = connect(server.addr);
    greet(&mut client);
    let reply = request(&mut client, CONNECT, &[9, 1, 2, 3, 4], 80);
    assert_eq!(reply.code, REP_ADDRESS_NOT_SUPPORTED);
    let (_, events) = server.stop();
    assert_all_closed(&events);
}

#[test]
fn zero_length_domain_gets_general_failure() {
    let server = harness();
    let mut client = connect(server.addr);
    greet(&mut client);
    let reply = request(&mut client, CONNECT, &[3, 0], 80);
    assert_eq!(reply.code, REP_GENERAL);
    let (_, events) = server.stop();
    assert_all_closed(&events);
}

#[test]
fn zero_port_gets_general_failure() {
    let server = harness();
    let mut client = connect(server.addr);
    greet(&mut client);
    let reply = request(&mut client, CONNECT, &ipv4(Ipv4Addr::LOCALHOST), 0);
    assert_eq!(reply.code, REP_GENERAL);
    let (_, events) = server.stop();
    assert_all_closed(&events);
}

#[test]
fn truncated_request_is_closed_without_reply() {
    let server = harness();
    let mut client = connect(server.addr);
    greet(&mut client);
    // Claims an IPv4 address but stops after two octets, then half-closes.
    client.write_all(&[5, CONNECT, 0, 1, 127, 0]).unwrap();
    client.shutdown(std::net::Shutdown::Write).unwrap();
    assert!(closed_without_reply(&mut client));
    let (_, events) = server.stop();
    assert!(events.iter().any(|e| matches!(
        e,
        Event::HandshakeFailed {
            reason: HandshakeFailure::Truncated,
            ..
        }
    )));
    assert_all_closed(&events);
}

#[test]
fn connect_to_closed_port_reports_connection_refused() {
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let server = harness();
    let mut client = connect(server.addr);
    greet(&mut client);
    let reply = request(&mut client, CONNECT, &ipv4(Ipv4Addr::LOCALHOST), closed);
    assert_eq!(reply.code, REP_CONNECTION_REFUSED);
    let (_, events) = server.stop();
    assert_all_closed(&events);
}

#[test]
fn ipv4_connect_relays_bytes_both_ways() {
    let echo = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)).unwrap();
    let server = harness();
    let mut client = connect(server.addr);
    greet(&mut client);
    let reply = request(
        &mut client,
        CONNECT,
        &ipv4(Ipv4Addr::LOCALHOST),
        echo.port(),
    );
    assert_eq!(reply.code, REP_SUCCEEDED);
    assert!(
        reply.bound.ip().is_loopback(),
        "bound address {}",
        reply.bound
    );

    client.write_all(b"hello over socks").unwrap();
    let mut back = [0u8; 16];
    client.read_exact(&mut back).unwrap();
    assert_eq!(&back, b"hello over socks");

    drop(client);
    let (_, events) = server.stop();
    assert_all_closed(&events);
}

#[test]
fn ipv6_connect_relays_bytes() {
    let echo = match Echo::start(IpAddr::V6(Ipv6Addr::LOCALHOST)) {
        Some(echo) => echo,
        None => {
            skip_notice("IPv6 loopback (ipv6_connect_relays_bytes)");
            return;
        }
    };
    let server = harness();
    let mut client = connect(server.addr);
    greet(&mut client);
    let mut addr = vec![4];
    addr.extend_from_slice(&Ipv6Addr::LOCALHOST.octets());
    let reply = request(&mut client, CONNECT, &addr, echo.port());
    assert_eq!(reply.code, REP_SUCCEEDED);

    client.write_all(b"ipv6 path").unwrap();
    let mut back = [0u8; 9];
    client.read_exact(&mut back).unwrap();
    assert_eq!(&back, b"ipv6 path");
    drop(client);
    let (_, events) = server.stop();
    assert_all_closed(&events);
}

#[test]
fn domain_connect_resolves_and_relays_bytes() {
    let echo = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)).unwrap();
    let server = harness();
    let mut client = connect(server.addr);
    greet(&mut client);
    let reply = request(&mut client, CONNECT, &domain("localhost"), echo.port());
    assert_eq!(reply.code, REP_SUCCEEDED);

    client.write_all(b"by name").unwrap();
    let mut back = [0u8; 7];
    client.read_exact(&mut back).unwrap();
    assert_eq!(&back, b"by name");
    drop(client);
    let (_, events) = server.stop();
    assert_all_closed(&events);
}

#[test]
fn handshake_timeout_closes_idle_client() {
    let server = Harness::start(16, Duration::from_millis(300), Duration::from_secs(30));
    let mut client = connect(server.addr);
    let started = Instant::now();
    assert!(
        closed_without_reply(&mut client),
        "server must close a silent client"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "timeout took {:?}",
        started.elapsed()
    );
    let (_, events) = server.stop();
    assert!(events.iter().any(|e| matches!(
        e,
        Event::HandshakeFailed {
            reason: HandshakeFailure::Timeout,
            ..
        }
    )));
    assert_all_closed(&events);
}

#[test]
fn client_disconnect_mid_handshake_does_not_affect_later_clients() {
    let echo = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)).unwrap();
    let server = harness();
    {
        let mut quitter = connect(server.addr);
        quitter.write_all(&[5]).unwrap();
    } // dropped mid-greeting

    let mut client = connect(server.addr);
    greet(&mut client);
    let reply = request(
        &mut client,
        CONNECT,
        &ipv4(Ipv4Addr::LOCALHOST),
        echo.port(),
    );
    assert_eq!(reply.code, REP_SUCCEEDED);
    drop(client);
    let (_, events) = server.stop();
    assert_all_closed(&events);
}

#[test]
fn connection_limit_rejects_extra_clients_and_recovers() {
    let echo = Echo::start(IpAddr::V4(Ipv4Addr::LOCALHOST)).unwrap();
    let server = Harness::start(1, Duration::from_secs(5), Duration::from_secs(30));

    let mut holder = connect(server.addr);
    greet(&mut holder);
    let reply = request(
        &mut holder,
        CONNECT,
        &ipv4(Ipv4Addr::LOCALHOST),
        echo.port(),
    );
    assert_eq!(reply.code, REP_SUCCEEDED);

    // The second client is closed without service while the first holds the slot.
    let mut extra = connect(server.addr);
    assert!(closed_without_reply(&mut extra));

    drop(holder);
    // Once the slot is free, a new client is served again.
    let mut again = None;
    for _ in 0..100 {
        let mut client = connect(server.addr);
        if client.write_all(&[5, 1, 0]).is_ok() {
            let mut choice = [0u8; 2];
            if client.read_exact(&mut choice).is_ok() && choice == [5, 0] {
                again = Some(client);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        again.is_some(),
        "slot was not released after the holder closed"
    );

    let (summary, events) = server.stop();
    assert!(summary.rejected >= 1);
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::ConnectionRejected { .. })));
    assert_all_closed(&events);
}

#[test]
fn bind_to_a_taken_port_is_reported_not_silently_ignored() {
    use piyazche_net::coordination::{Coordinator, ExecutionPlan};
    use piyazche_net::inbound::{ServerConfig, Socks5Server};
    use piyazche_net::outbound::OutboundEngine;
    use piyazche_net::NetError;
    use std::sync::Arc;

    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let config = ServerConfig {
        listen: taken.local_addr().unwrap(),
        max_connections: 1,
        handshake_timeout: Duration::from_secs(1),
        idle_timeout: Duration::from_secs(1),
    };
    let engine = OutboundEngine::new(
        Arc::new(Coordinator::new(ExecutionPlan::direct_only())),
        Duration::from_secs(1),
    );
    match Socks5Server::bind(config, engine) {
        Err(NetError::Bind { kind, .. }) => assert_eq!(kind, std::io::ErrorKind::AddrInUse),
        other => panic!("expected a bind error, got {:?}", other.map(|_| "server")),
    }
}

#[test]
fn non_loopback_listen_address_is_refused_before_binding() {
    use piyazche_net::coordination::{Coordinator, ExecutionPlan};
    use piyazche_net::inbound::{ServerConfig, Socks5Server};
    use piyazche_net::outbound::OutboundEngine;
    use piyazche_net::NetError;
    use std::sync::Arc;

    let config = ServerConfig {
        listen: SocketAddr::from(([0, 0, 0, 0], 0)),
        max_connections: 1,
        handshake_timeout: Duration::from_secs(1),
        idle_timeout: Duration::from_secs(1),
    };
    let engine = OutboundEngine::new(
        Arc::new(Coordinator::new(ExecutionPlan::direct_only())),
        Duration::from_secs(1),
    );
    assert!(matches!(
        Socks5Server::bind(config, engine),
        Err(NetError::InvalidConfig(_))
    ));
}
