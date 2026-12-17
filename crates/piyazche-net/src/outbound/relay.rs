//! Bidirectional forwarding between a client and a destination.
//!
//! Each direction runs on a scoped thread with short read timeouts, so every
//! blocking call notices shutdown and idle expiry within one poll interval.
//! Buffers are fixed-size; memory per connection does not grow with traffic.

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown as NetShutdown, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::event::EndReason;
use crate::shutdown::Shutdown;

/// Read timeout used to poll for shutdown and idle expiry.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Size of each direction's transfer buffer.
const BUFFER_BYTES: usize = 16 * 1024;

/// Totals for one relayed connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayOutcome {
    pub bytes_up: u64,
    pub bytes_down: u64,
    pub end: EndReason,
}

struct Pumped {
    bytes: u64,
    end: EndReason,
}

/// Forwards bytes both ways until both directions finish, one side fails,
/// the connection is idle for `idle`, or shutdown is requested.
///
/// A finished direction half-closes the write side of its peer, so the
/// other direction can still complete. Both sockets are closed before this
/// returns, and the function does not return until both threads have ended.
pub fn relay(
    client: TcpStream,
    upstream: TcpStream,
    idle: Duration,
    shutdown: &Shutdown,
) -> RelayOutcome {
    let started = Instant::now();
    let last_activity = AtomicU64::new(0);
    for stream in [&client, &upstream] {
        // Failures here only mean the timeout is not applied; the pump loop
        // still polls, so correctness does not depend on these calls.
        let _ = stream.set_read_timeout(Some(POLL_INTERVAL));
        let _ = stream.set_write_timeout(Some(idle));
    }

    let (up, down) = thread::scope(|scope| {
        let uplink =
            scope.spawn(|| pump(&client, &upstream, idle, shutdown, &last_activity, started));
        let downlink = pump(&upstream, &client, idle, shutdown, &last_activity, started);
        let uplink = uplink.join().unwrap_or(Pumped {
            bytes: 0,
            end: EndReason::Error,
        });
        (uplink, downlink)
    });

    RelayOutcome {
        bytes_up: up.bytes,
        bytes_down: down.bytes,
        end: most_severe(up.end, down.end),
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
