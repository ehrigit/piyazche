//! Bidirectional forwarding between a client and a destination.
//!
//! Each direction runs with short read timeouts, so every blocking call notices
//! shutdown and idle expiry within one poll interval. Buffers are fixed-size, so
//! memory per connection does not grow with traffic.
//!
//! When a strategy is planned for the opening bytes, the uplink first runs the
//! first-flight step (see [`crate::strategy::segmentation`]) and then the
//! ordinary pump. Every byte is forwarded exactly once, in order.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown as NetShutdown, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use crate::event::{EndReason, Event};
use crate::shutdown::Shutdown;
use crate::strategy::segmentation::{apply_first_flight, FirstFlightOutcome, SegmentationSettings};
use crate::strategy::StrategyId;

/// Read timeout used to poll for shutdown and idle expiry.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Size of each direction's transfer buffer.
const BUFFER_BYTES: usize = 16 * 1024;

/// A strategy step to run on the client's opening bytes.
pub struct FirstFlightSpec {
    /// Per-run connection number, for events.
    pub id: u64,
    pub settings: SegmentationSettings,
    /// How long the step may wait for a complete ClientHello.
    pub wait: Duration,
    /// Where the step reports what it decided.
    pub events: Sender<Event>,
}

/// Totals for one relayed connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayOutcome {
    pub bytes_up: u64,
    pub bytes_down: u64,
    pub end: EndReason,
    /// The first-flight decision, when one was planned.
    pub first_flight: Option<FirstFlightOutcome>,
}

struct Pumped {
    bytes: u64,
    end: EndReason,
}

/// Forwards bytes both ways until both directions finish, one side fails, the
/// connection is idle for `idle`, or shutdown is requested.
///
/// A finished direction half-closes the write side of its peer, so the other
/// direction can still complete. Both sockets are closed before this returns,
/// and the function does not return until both threads have ended.
pub fn relay(
    client: TcpStream,
    upstream: TcpStream,
    idle: Duration,
    shutdown: &Shutdown,
    first_flight: Option<FirstFlightSpec>,
) -> RelayOutcome {
    let started = Instant::now();
    let last_activity = AtomicU64::new(0);
    for stream in [&client, &upstream] {
        // Failures here only mean the timeout is not applied; the pump loop
        // still polls, so correctness does not depend on these calls.
        let _ = stream.set_read_timeout(Some(POLL_INTERVAL));
        let _ = stream.set_write_timeout(Some(idle));
    }

    let client_ref = &client;
    let upstream_ref = &upstream;
    let last_ref = &last_activity;
    let (up, first, down) = thread::scope(|scope| {
        let uplink = scope.spawn(move || {
            uplink(
                client_ref,
                upstream_ref,
                idle,
                shutdown,
                last_ref,
                started,
                first_flight,
            )
        });
        let downlink = pump(&upstream, &client, idle, shutdown, &last_activity, started);
        // A panicked uplink cannot report its byte count. The direction is
        // reported as an error with zero bytes, which can under-count bytes
        // already forwarded. This is a known limitation, and no panic is
        // expected. Both sockets are closed so the peer sees the failure.
        let (uplink, first) = match uplink.join() {
            Ok(result) => result,
            Err(_) => {
                close_both(client_ref, upstream_ref);
                (
                    Pumped {
                        bytes: 0,
                        end: EndReason::Error,
                    },
                    None,
                )
            }
        };
        (uplink, first, downlink)
    });

    RelayOutcome {
        bytes_up: up.bytes,
        bytes_down: down.bytes,
        end: most_severe(up.end, down.end),
        first_flight: first,
    }
}

/// The client-to-destination direction: optional first-flight step, then pump.
fn uplink(
    client: &TcpStream,
    upstream: &TcpStream,
    idle: Duration,
    shutdown: &Shutdown,
    last_activity: &AtomicU64,
    started: Instant,
    first_flight: Option<FirstFlightSpec>,
) -> (Pumped, Option<FirstFlightOutcome>) {
    let Some(spec) = first_flight else {
        return (
            pump(client, upstream, idle, shutdown, last_activity, started),
            None,
        );
    };

    // Ask for each write to leave immediately. This is a request: the OS may
    // still coalesce writes, so no packet boundary is promised.
    let _ = upstream.set_nodelay(true);

    let mut reader: &TcpStream = client;
    let mut writer: &TcpStream = upstream;
    let step = apply_first_flight(&mut reader, &mut writer, spec.settings, spec.wait, shutdown);
    let outcome = step.outcome;

    // Report the decision before anything else. A dropped receiver only means
    // the listener has stopped, so the send result is ignored.
    match outcome {
        FirstFlightOutcome::Applied { writes } => {
            let _ = spec.events.send(Event::StrategyApplied {
                id: spec.id,
                strategy: StrategyId::Segmentation,
                writes,
            });
        }
        FirstFlightOutcome::Skipped(reason) => {
            let _ = spec.events.send(Event::StrategySkipped {
                id: spec.id,
                strategy: StrategyId::Segmentation,
                reason,
            });
        }
        FirstFlightOutcome::Stopped | FirstFlightOutcome::Failed(_) => {}
    }

    let carried = Pumped {
        bytes: step.forwarded,
        end: EndReason::Completed,
    };
    match outcome {
        FirstFlightOutcome::Stopped => {
            close_both(client, upstream);
            (
                Pumped {
                    end: EndReason::Shutdown,
                    ..carried
                },
                Some(outcome),
            )
        }
        FirstFlightOutcome::Failed(_) => {
            close_both(client, upstream);
            (
                Pumped {
                    end: EndReason::Error,
                    ..carried
                },
                Some(outcome),
            )
        }
        FirstFlightOutcome::Applied { .. } | FirstFlightOutcome::Skipped(_) => {
            touch(last_activity, started);
            let mut pumped = pump(client, upstream, idle, shutdown, last_activity, started);
            pumped.bytes += carried.bytes;
            (pumped, Some(outcome))
        }
    }
}

/// Picks the reason worth reporting when two directions end differently.
fn most_severe(a: EndReason, b: EndReason) -> EndReason {
    fn rank(reason: EndReason) -> u8 {
        match reason {
            EndReason::Completed => 0,
            EndReason::Shutdown => 1,
            EndReason::IdleTimeout => 2,
            EndReason::Error => 3,
        }
    }
    if rank(a) >= rank(b) {
        a
    } else {
        b
    }
}

fn pump(
    source: &TcpStream,
    destination: &TcpStream,
    idle: Duration,
    shutdown: &Shutdown,
    last_activity: &AtomicU64,
    started: Instant,
) -> Pumped {
    let mut buffer = vec![0u8; BUFFER_BYTES];
    let mut bytes = 0u64;
    let mut reader: &TcpStream = source;
    let mut writer: &TcpStream = destination;

    let finish = |bytes, end| Pumped { bytes, end };
    loop {
        if shutdown.is_requested() {
            close_both(source, destination);
            return finish(bytes, EndReason::Shutdown);
        }
        match reader.read(&mut buffer) {
            Ok(0) => {
                // Clean end of this direction: pass the end-of-stream on.
                let _ = destination.shutdown(NetShutdown::Write);
                return finish(bytes, EndReason::Completed);
            }
            Ok(n) => {
                if writer.write_all(&buffer[..n]).is_err() {
                    close_both(source, destination);
                    return finish(bytes, EndReason::Error);
                }
                touch(last_activity, started);
                bytes += n as u64;
            }
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                if idle_for(last_activity, started) >= idle {
                    close_both(source, destination);
                    return finish(bytes, EndReason::IdleTimeout);
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => {
                close_both(source, destination);
                return finish(bytes, EndReason::Error);
            }
        }
    }
}

fn touch(last_activity: &AtomicU64, started: Instant) {
    last_activity.store(elapsed_millis(started), Ordering::SeqCst);
}

fn idle_for(last_activity: &AtomicU64, started: Instant) -> Duration {
    let last = last_activity.load(Ordering::SeqCst);
    Duration::from_millis(elapsed_millis(started).saturating_sub(last))
}

fn elapsed_millis(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Closes both sockets so the opposite direction also stops promptly.
fn close_both(a: &TcpStream, b: &TcpStream) {
    let _ = a.shutdown(NetShutdown::Both);
    let _ = b.shutdown(NetShutdown::Both);
}
