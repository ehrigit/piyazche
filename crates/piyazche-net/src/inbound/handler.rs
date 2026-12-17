//! Handles one client connection: handshake, connect, relay.
//!
//! The handler reports only through events, and never writes logs itself.
//! Every path ends with exactly one terminal event for the connection.

use std::fmt;
use std::io::{self, Read};
use std::net::TcpStream;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::socks5::{
    self, Address, ProtocolError, Reply, CMD_CONNECT, METHOD_NO_ACCEPTABLE, METHOD_NO_AUTH,
};
use crate::coordination::ConnectionContext;
use crate::event::{ConnectionSummary, Event, HandshakeFailure};
use crate::outbound::{relay, ConnectFailure, Destination, FirstFlightSpec, Host, OutboundEngine};
use crate::shutdown::Shutdown;

/// How often a blocked handshake read wakes to check for shutdown.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Shared, read-only settings for every connection thread.
pub(crate) struct Context {
    pub(crate) engine: Arc<OutboundEngine>,
    pub(crate) handshake_timeout: Duration,
    pub(crate) idle_timeout: Duration,
    pub(crate) shutdown: Shutdown,
}

/// The error a handshake read returns when shutdown was requested.
///
/// It is matched by type, not by I/O error kind. An operating-system error with
/// the same kind (for example a peer abort) must never be mistaken for an
/// operator shutdown.
#[derive(Debug)]
struct ShutdownRequested;

impl fmt::Display for ShutdownRequested {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("shutdown requested")
    }
}

impl std::error::Error for ShutdownRequested {}

/// Reads from a socket until a deadline, polling for shutdown.
struct Deadline<'a> {
    stream: &'a TcpStream,
    deadline: Instant,
    shutdown: &'a Shutdown,
}

impl Read for Deadline<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.shutdown.is_requested() {
                return Err(io::Error::other(ShutdownRequested));
            }
            let now = Instant::now();
            if now >= self.deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "handshake timed out",
                ));
            }
            let slice = (self.deadline - now).min(POLL_INTERVAL);
            self.stream.set_read_timeout(Some(slice))?;
            let mut reader: &TcpStream = self.stream;
            match reader.read(buffer) {
                Ok(n) => return Ok(n),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(error) => return Err(error),
            }
        }
    }
}

/// Serves one client. Returns when the connection has ended.
pub(crate) fn handle(client: TcpStream, id: u64, context: &Context, events: &Sender<Event>) {
    let started = Instant::now();
    let _ = client.set_nodelay(true);
    // Every write before relaying is bounded by the handshake timeout. A client
    // that stops reading cannot hold this thread longer than that.
    let _ = client.set_write_timeout(Some(context.handshake_timeout));

    let destination = match handshake(&client, context) {
        Ok(target) => target,
        Err(failure) => {
            let _ = events.send(Event::HandshakeFailed {
                id,
                reason: failure.reason,
            });
            if let Some(reply) = failure.reply {
                let _ = socks5::write_reply(&mut &client, reply, socks5::unspecified_address());
            }
            return;
        }
    };

    // Coordination decides the plan, then the engine opens it. A refused plan
    // opens no socket.
    let connected = match context
        .engine
        .connect(&ConnectionContext { id, destination })
    {
        Ok(connected) => connected,
        Err(reason) => {
            let _ = socks5::write_reply(
                &mut &client,
                reply_for_connect_failure(&reason),
                socks5::unspecified_address(),
            );
            let _ = events.send(Event::ConnectFailed { id, reason });
            return;
        }
    };

    let bound = connected
        .stream
        .local_addr()
        .unwrap_or_else(|_| socks5::unspecified_address());
    // The success reply completes the handshake. If the client has already gone,
    // the destination was reached but no relay starts. That is a handshake
    // failure, and it is reported as one, not as a destination failure.
    if socks5::write_reply(&mut &client, Reply::Succeeded, bound).is_err() {
        let _ = events.send(Event::HandshakeFailed {
            id,
            reason: HandshakeFailure::IoError,
        });
        return;
    }
    let _ = events.send(Event::ConnectionStarted {
        id,
        transport: connected.plan.transport.name(),
    });

    // The first-flight step waits no longer than the handshake allows.
    let first_flight = connected.plan.first_flight.map(|settings| FirstFlightSpec {
        id,
        settings,
        wait: context.handshake_timeout,
        events: events.clone(),
    });
    let outcome = relay(
        client,
        connected.stream,
        context.idle_timeout,
        &context.shutdown,
        first_flight,
    );
    let _ = events.send(Event::ConnectionClosed {
        id,
        summary: ConnectionSummary {
            bytes_up: outcome.bytes_up,
            bytes_down: outcome.bytes_down,
            duration: started.elapsed(),
            end: outcome.end,
        },
    });
}

/// A handshake that ended without a connection, with the reply to send.
struct HandshakeError {
    reason: HandshakeFailure,
    /// `None` when the client is gone or the protocol is not SOCKS5.
    reply: Option<Reply>,
}

fn handshake(client: &TcpStream, context: &Context) -> Result<Destination, HandshakeError> {
    let deadline = Instant::now() + context.handshake_timeout;
    let mut reader = Deadline {
        stream: client,
        deadline,
        shutdown: &context.shutdown,
    };

    let methods = socks5::read_greeting(&mut reader).map_err(|error| classify(&error, None))?;
    let method = if methods.contains(&METHOD_NO_AUTH) {
        METHOD_NO_AUTH
    } else {
        METHOD_NO_ACCEPTABLE
    };
    socks5::write_method_choice(&mut &*client, method).map_err(|_| HandshakeError {
        reason: HandshakeFailure::IoError,
        reply: None,
    })?;
    if method == METHOD_NO_ACCEPTABLE {
        return Err(HandshakeError {
            reason: HandshakeFailure::NoAcceptableMethod,
            reply: None,
        });
    }

    let request = socks5::read_request(&mut reader)
        .map_err(|error| classify(&error, Some(Reply::GeneralFailure)))?;
    if request.command != CMD_CONNECT {
        return Err(HandshakeError {
            reason: HandshakeFailure::UnsupportedCommand,
            reply: Some(Reply::CommandNotSupported),
        });
    }

    let host = match request.address {
        Address::Ip(ip) => Host::Ip(ip),
        Address::Domain(name) => Host::Domain(name),
    };
    Ok(Destination {
        host,
        port: request.port,
    })
}

/// Maps a parse failure to a reason, plus a reply where the protocol allows one.
fn classify(error: &ProtocolError, reply_for_malformed: Option<Reply>) -> HandshakeError {
    match error {
        ProtocolError::VersionMismatch(_) => HandshakeError {
            reason: HandshakeFailure::VersionMismatch,
            reply: None,
        },
        ProtocolError::UnsupportedAddressType => HandshakeError {
            reason: HandshakeFailure::UnsupportedAddressType,
            reply: Some(Reply::AddressTypeNotSupported),
        },
        ProtocolError::Malformed(_) => HandshakeError {
            reason: HandshakeFailure::Malformed,
            reply: reply_for_malformed,
        },
        ProtocolError::Io(io_error) => {
            let is_shutdown = io_error
                .get_ref()
                .is_some_and(|inner| inner.is::<ShutdownRequested>());
            let reason = if is_shutdown {
                HandshakeFailure::Shutdown
            } else {
                match io_error.kind() {
                    io::ErrorKind::UnexpectedEof => HandshakeFailure::Truncated,
                    io::ErrorKind::TimedOut => HandshakeFailure::Timeout,
                    _ => HandshakeFailure::IoError,
                }
            };
            HandshakeError {
                reason,
                reply: None,
            }
        }
    }
}

/// Maps an outbound failure to the reply code a SOCKS5 client expects.
fn reply_for_connect_failure(reason: &ConnectFailure) -> Reply {
    match reason {
        ConnectFailure::Refused => Reply::ConnectionRefused,
        ConnectFailure::NetworkUnreachable => Reply::NetworkUnreachable,
        ConnectFailure::HostUnreachable
        | ConnectFailure::Timeout
        | ConnectFailure::ResolutionFailed => Reply::HostUnreachable,
        ConnectFailure::Coordination(_) => Reply::NotAllowed,
        ConnectFailure::Failed | ConnectFailure::ResolverBusy => Reply::GeneralFailure,
    }
}

#[cfg(test)]
mod shutdown_classification_tests {
    use super::*;

    fn io_protocol(kind: io::ErrorKind) -> ProtocolError {
        ProtocolError::Io(io::Error::new(kind, "test"))
    }

    #[test]
    fn a_requested_shutdown_is_classified_as_shutdown() {
        let shutdown = Shutdown::new();
        shutdown.request();
        let client = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = client.local_addr().unwrap();
        let stream = TcpStream::connect(addr).unwrap();
        let mut reader = Deadline {
            stream: &stream,
            deadline: Instant::now() + Duration::from_secs(5),
            shutdown: &shutdown,
        };
        let mut byte = [0u8; 1];
        let error = reader.read(&mut byte).expect_err("read must stop");
        let classified = classify(&ProtocolError::Io(error), None);
        assert_eq!(classified.reason, HandshakeFailure::Shutdown);
    }

    #[test]
    fn an_operating_system_connection_abort_is_not_shutdown() {
        // The same error kind that the old code used for shutdown. A peer abort
        // must be an I/O error, not an operator stop.
        let classified = classify(&io_protocol(io::ErrorKind::ConnectionAborted), None);
        assert_eq!(classified.reason, HandshakeFailure::IoError);
    }

    #[test]
    fn a_plain_unexpected_eof_is_truncated_and_timeouts_stay_timeouts() {
        assert_eq!(
            classify(&io_protocol(io::ErrorKind::UnexpectedEof), None).reason,
            HandshakeFailure::Truncated
        );
        assert_eq!(
            classify(&io_protocol(io::ErrorKind::TimedOut), None).reason,
            HandshakeFailure::Timeout
        );
    }
}
