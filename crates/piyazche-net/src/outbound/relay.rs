//! Bidirectional forwarding between a client and a destination.
//!
//! Each direction runs with short socket timeouts, so every blocking call
//! notices shutdown and idle expiry within one poll interval, including a
//! write that the peer has stopped reading. Buffers are fixed-size, so memory
//! per connection does not grow with traffic.
//!
//! When a strategy is planned for the opening bytes, the uplink first runs the
//! first-flight step (see [`crate::strategy::segmentation`]) and then the
//! ordinary pump. Every byte is forwarded exactly once, in order. Byte counts
//! are the bytes the peer's socket actually accepted, including bytes accepted
//! before a failure.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Shutdown as NetShutdown, TcpStream};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use crate::event::{EndReason, Event};
use crate::shutdown::Shutdown;
use crate::strategy::segmentation::{
    apply_first_flight, write_counted, FirstFlightOutcome, SegmentationSettings,
};
use crate::strategy::StrategyId;

/// Socket timeout used to poll for shutdown and idle expiry.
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

/// Shared record of why the connection ended. The first abnormal reason wins.
///
/// Both directions can observe the same failure. When one direction closes
/// the sockets (for example at its idle deadline), the other direction's
/// write fails as a consequence. Recording the first cause keeps that
/// consequence from being reported as a separate error.
struct Cause(AtomicU8);

impl Cause {
    const NONE: u8 = 0;

    fn new() -> Self {
        Self(AtomicU8::new(Self::NONE))
    }

    fn code(reason: EndReason) -> u8 {
        match reason {
            EndReason::Completed => 1,
            EndReason::IdleTimeout => 2,
            EndReason::Shutdown => 3,
            EndReason::Error => 4,
        }
    }

    fn decode(code: u8) -> Option<EndReason> {
        match code {
            1 => Some(EndReason::Completed),
            2 => Some(EndReason::IdleTimeout),
            3 => Some(EndReason::Shutdown),
            4 => Some(EndReason::Error),
            _ => None,
        }
    }

    /// Records `reason` if no cause is recorded yet, and returns the cause
    /// that applies to the caller. A clean completion is never a cause.
    fn record(&self, reason: EndReason) -> EndReason {
        if reason == EndReason::Completed {
            return reason;
        }
        match self.0.compare_exchange(
            Self::NONE,
            Self::code(reason),
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => reason,
            Err(earlier) => Self::decode(earlier).unwrap_or(reason),
        }
    }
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
    let cause = Cause::new();
    for stream in [&client, &upstream] {
        // Failures here only mean the poll is not applied; the loops still
        // check the clock between calls, so correctness does not depend on it.
        let _ = stream.set_read_timeout(Some(POLL_INTERVAL));
        let _ = stream.set_write_timeout(Some(POLL_INTERVAL));
    }

    let client_ref = &client;
    let upstream_ref = &upstream;
    let last_ref = &last_activity;
    let cause_ref = &cause;
    let pace = Pace {
        idle,
        shutdown,
        last_activity: last_ref,
        started,
        cause: cause_ref,
    };
    let (up, first, down) = thread::scope(|scope| {
        let uplink = scope.spawn(move || uplink(client_ref, upstream_ref, pace, first_flight));
        let downlink = pump(
            &upstream,
            &client,
            idle,
            shutdown,
            &last_activity,
            started,
            &cause,
        );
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
                        end: cause_ref.record(EndReason::Error),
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

/// Shared pacing state for both directions of one relayed connection.
#[derive(Clone, Copy)]
struct Pace<'a> {
    idle: Duration,
    shutdown: &'a Shutdown,
    last_activity: &'a AtomicU64,
    started: Instant,
    cause: &'a Cause,
}

/// The client-to-destination direction: optional first-flight step, then pump.
fn uplink(
    client: &TcpStream,
    upstream: &TcpStream,
    pace: Pace<'_>,
    first_flight: Option<FirstFlightSpec>,
) -> (Pumped, Option<FirstFlightOutcome>) {
    let Pace {
        idle,
        shutdown,
        last_activity,
        started,
        cause,
    } = pace;
    let Some(spec) = first_flight else {
        return (
            pump(
                client,
                upstream,
                idle,
                shutdown,
                last_activity,
                started,
                cause,
            ),
            None,
        );
    };

    // Ask for each write to leave immediately. This is a request: the OS may
    // still coalesce writes, so no packet boundary is promised.
    let _ = upstream.set_nodelay(true);

    let mut reader: &TcpStream = client;
    let mut upstream = upstream;
    let mut writer = PolledWriter::new(&mut upstream, idle, shutdown);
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
                    end: cause.record(EndReason::Shutdown),
                    ..carried
                },
                Some(outcome),
            )
        }
        FirstFlightOutcome::Failed(kind) => {
            close_both(client, upstream);
            let end = if kind == ErrorKind::TimedOut {
                EndReason::IdleTimeout
            } else {
                EndReason::Error
            };
            (
                Pumped {
                    end: cause.record(end),
                    ..carried
                },
                Some(outcome),
            )
        }
        FirstFlightOutcome::Applied { .. } | FirstFlightOutcome::Skipped(_) => {
            touch(last_activity, started);
            let mut pumped = pump(
                client,
                upstream,
                idle,
                shutdown,
                last_activity,
                started,
                cause,
            );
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

/// A `Write` over a socket that never blocks past one poll interval.
///
/// A write that makes no progress for `idle` fails with `TimedOut`. A write
/// that is interrupted by shutdown fails with `ConnectionAborted`. Partial
/// progress resets the stall clock.
///
/// Generic over the destination so tests can substitute a deterministic
/// stalling writer for a real socket (whose buffer sizes vary by platform
/// and would otherwise decide whether a stall happens at all).
struct PolledWriter<'a, W: Write + ?Sized> {
    stream: &'a mut W,
    idle: Duration,
    shutdown: &'a Shutdown,
    stalled_since: Instant,
}

impl<'a, W: Write + ?Sized> PolledWriter<'a, W> {
    fn new(stream: &'a mut W, idle: Duration, shutdown: &'a Shutdown) -> Self {
        Self {
            stream,
            idle,
            shutdown,
            stalled_since: Instant::now(),
        }
    }
}

impl<W: Write + ?Sized> Write for PolledWriter<'_, W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        loop {
            if self.shutdown.is_requested() {
                return Err(io::Error::new(
                    ErrorKind::ConnectionAborted,
                    "shutdown requested",
                ));
            }
            match self.stream.write(buffer) {
                Ok(n) => {
                    self.stalled_since = Instant::now();
                    return Ok(n);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) =>
                {
                    if self.stalled_since.elapsed() >= self.idle {
                        return Err(io::Error::new(ErrorKind::TimedOut, "write stalled"));
                    }
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn pump(
    source: &TcpStream,
    destination: &TcpStream,
    idle: Duration,
    shutdown: &Shutdown,
    last_activity: &AtomicU64,
    started: Instant,
    cause: &Cause,
) -> Pumped {
    let mut buffer = vec![0u8; BUFFER_BYTES];
    let mut bytes = 0u64;
    let mut reader: &TcpStream = source;

    let finish = |bytes, end| Pumped { bytes, end };
    loop {
        if shutdown.is_requested() {
            close_both(source, destination);
            return finish(bytes, cause.record(EndReason::Shutdown));
        }
        match reader.read(&mut buffer) {
            Ok(0) => {
                // Clean end of this direction: pass the end-of-stream on.
                let _ = destination.shutdown(NetShutdown::Write);
                return finish(bytes, EndReason::Completed);
            }
            Ok(n) => {
                let mut destination = destination;
                let mut writer = PolledWriter::new(&mut destination, idle, shutdown);
                let (wrote, result) = write_counted(&mut writer, &buffer[..n]);
                bytes += wrote;
                match result {
                    Ok(()) => touch(last_activity, started),
                    Err(error) => {
                        close_both(source, destination);
                        return finish(bytes, cause.record(write_end(&error, shutdown)));
                    }
                }
            }
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                if idle_for(last_activity, started) >= idle {
                    close_both(source, destination);
                    return finish(bytes, cause.record(EndReason::IdleTimeout));
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => {
                close_both(source, destination);
                return finish(bytes, cause.record(EndReason::Error));
            }
        }
    }
}

/// Maps a write failure to the end reason it represents.
fn write_end(error: &io::Error, shutdown: &Shutdown) -> EndReason {
    if shutdown.is_requested() {
        EndReason::Shutdown
    } else if error.kind() == ErrorKind::TimedOut {
        EndReason::IdleTimeout
    } else {
        EndReason::Error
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc;

    /// Fills the socket until writes make no progress for a full second.
    ///
    /// A peer that never reads eventually closes its window and the send
    /// buffer fills; until then, kernel autotuning may keep accepting
    /// bytes in bursts separated by stalls. A couple of refusals in a row
    /// are therefore not proof of a full socket (autotuning defeated that
    /// assumption on a real device): only a second without a single
    /// accepted byte proves the buffers are full and the window closed.
    /// The guard keeps a pathological kernel from absorbing unbounded
    /// test data.
    fn fill_until_full(mut stream: &TcpStream) -> u64 {
        const CHUNK: usize = 16 * 1024;
        const GUARD: u64 = 512 * 1024 * 1024;
        const QUIET: Duration = Duration::from_secs(1);
        let chunk = [0x33u8; CHUNK];
        let mut accepted = 0u64;
        let mut last_progress = Instant::now();
        loop {
            assert!(
                accepted < GUARD,
                "the kernel kept accepting writes for over {GUARD} bytes; refusing to fill further"
            );
            match stream.write(&chunk) {
                Ok(0) => {
                    if last_progress.elapsed() >= QUIET {
                        break;
                    }
                }
                Ok(n) => {
                    accepted += n as u64;
                    last_progress = Instant::now();
                }
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    if last_progress.elapsed() >= QUIET {
                        break;
                    }
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => panic!("the fill write failed: {error}"),
            }
        }
        accepted
    }

    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).unwrap();
        let (server, _) = listener.accept().unwrap();
        (client, server)
    }

    #[test]
    fn the_first_abnormal_cause_wins_and_a_completion_is_never_a_cause() {
        let cause = Cause::new();
        assert_eq!(cause.record(EndReason::Completed), EndReason::Completed);
        assert_eq!(cause.record(EndReason::IdleTimeout), EndReason::IdleTimeout);
        // The consequence of the idle close is not reported as an error.
        assert_eq!(cause.record(EndReason::Error), EndReason::IdleTimeout);
        assert_eq!(cause.record(EndReason::Shutdown), EndReason::IdleTimeout);
    }

    #[test]
    fn a_stalled_write_fails_by_idle_and_counts_exactly_what_the_peer_received() {
        // The peer never reads until the end. Writes stall once the socket
        // buffers are full, and the writer fails after `idle` without progress.
        let (sender, mut peer) = pair();
        sender.set_write_timeout(Some(POLL_INTERVAL)).unwrap();
        let shutdown = Shutdown::new();
        let filled = fill_until_full(&sender);
        let payload = vec![0x33u8; 8 * 1024 * 1024];

        let mut sender = sender;
        let mut writer = PolledWriter::new(&mut sender, Duration::from_millis(300), &shutdown);
        let (accepted, result) = write_counted(&mut writer, &payload);
        let error = result.expect_err("a stalled peer must fail the write");
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert!(
            accepted < payload.len() as u64,
            "the stall must cut the write short"
        );

        sender.shutdown(NetShutdown::Both).unwrap();
        let mut received = Vec::new();
        peer.read_to_end(&mut received).unwrap();
        assert_eq!(
            accepted + filled,
            received.len() as u64,
            "the count must equal the bytes that really arrived"
        );
        assert!(
            received.iter().all(|&b| b == 0x33),
            "bytes must be unchanged"
        );
    }

    #[test]
    fn shutdown_interrupts_a_stalled_write_promptly() {
        let (sender, mut peer) = pair();
        sender.set_write_timeout(Some(POLL_INTERVAL)).unwrap();
        let shutdown = Shutdown::new();
        let filled = fill_until_full(&sender);
        let payload = vec![0u8; 8 * 1024 * 1024];
        let (ready_tx, ready_rx) = mpsc::channel::<()>();
        let stopper = shutdown.clone();
        let handle = thread::spawn(move || {
            let _ = ready_rx.recv();
            stopper.request();
        });
        let mut sender = sender;
        let mut writer = PolledWriter::new(&mut sender, Duration::from_secs(60), &shutdown);
        ready_tx.send(()).unwrap();
        let started = Instant::now();
        let (accepted, result) = write_counted(&mut writer, &payload);
        handle.join().unwrap();
        let error = result.expect_err("shutdown must end the write");
        assert_eq!(error.kind(), ErrorKind::ConnectionAborted);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(write_end(&error, &shutdown), EndReason::Shutdown);

        sender.shutdown(NetShutdown::Both).unwrap();
        let mut received = Vec::new();
        peer.read_to_end(&mut received).unwrap();
        assert_eq!(
            accepted + filled,
            received.len() as u64,
            "the count must equal the bytes that really arrived"
        );
    }
    /// A `Write` double with a fixed acceptance budget: once the budget is
    /// spent it refuses every write forever, exactly like a socket whose
    /// peer has stopped reading. It also signals the first refusal, so a
    /// test can request shutdown at the precise moment the writer is
    /// stalled — no sleeps and no kernel-buffer assumptions.
    struct StallWriter {
        budget: usize,
        accepted: Vec<u8>,
        stalled: Option<mpsc::Sender<()>>,
    }

    impl StallWriter {
        fn new(budget: usize) -> Self {
            Self {
                budget,
                accepted: Vec::new(),
                stalled: None,
            }
        }
    }

    impl Write for StallWriter {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            let room = self.budget.saturating_sub(self.accepted.len());
            if room == 0 {
                if let Some(signal) = self.stalled.take() {
                    let _ = signal.send(());
                }
                return Err(io::Error::new(ErrorKind::WouldBlock, "stalled"));
            }
            let accepted = room.min(buffer.len());
            self.accepted.extend_from_slice(&buffer[..accepted]);
            Ok(accepted)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_stalled_write_double_fails_by_idle_with_an_exact_count() {
        // The stall is guaranteed by the double, on every platform: the
        // only timing here is the writer's own idle bound, which is the
        // contract under test.
        let shutdown = Shutdown::new();
        let mut stall = StallWriter::new(1_000);
        let payload = vec![0x33u8; 8192];
        let mut writer = PolledWriter::new(&mut stall, Duration::from_millis(300), &shutdown);
        let started = Instant::now();
        let (accepted, result) = write_counted(&mut writer, &payload);
        let error = result.expect_err("a stalled writer must fail the write");
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert_eq!(accepted, 1_000, "exactly the accepted prefix is counted");
        assert_eq!(stall.accepted.len(), 1_000);
        assert!(
            stall.accepted.iter().all(|&b| b == 0x33),
            "bytes must be unchanged"
        );
        assert!(
            started.elapsed() >= Duration::from_millis(300),
            "the idle bound must elapse before the failure"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn shutdown_interrupts_a_stalled_write_double_promptly() {
        // The double reports the exact moment it stalls; the stopper
        // requests shutdown then, so no timing is guessed.
        let shutdown = Shutdown::new();
        let (stalled_tx, stalled_rx) = mpsc::channel::<()>();
        let mut stall = StallWriter::new(0);
        stall.stalled = Some(stalled_tx);
        let stopper = shutdown.clone();
        let handle = thread::spawn(move || {
            let _ = stalled_rx.recv();
            stopper.request();
        });
        let mut writer = PolledWriter::new(&mut stall, Duration::from_secs(60), &shutdown);
        let started = Instant::now();
        let (accepted, result) = write_counted(&mut writer, &[0u8; 8192]);
        handle.join().unwrap();
        let error = result.expect_err("shutdown must end the stalled write");
        assert_eq!(error.kind(), ErrorKind::ConnectionAborted);
        assert_eq!(accepted, 0);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(write_end(&error, &shutdown), EndReason::Shutdown);
    }
}
