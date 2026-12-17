//! Listener and accept loop.
//!
//! Connections are served on scoped threads, so `serve` returns only after
//! every connection thread has finished. The accept loop owns all logging
//! through events, and it never blocks indefinitely: it polls for shutdown.

use std::io;
use std::net::{SocketAddr, TcpListener};
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use super::handler::{self, Context};
use crate::error::NetError;
use crate::event::{EndReason, Event, HandshakeFailure, ServeSummary};
use crate::outbound::OutboundEngine;
use crate::shutdown::Shutdown;

/// Pause between `accept` polls when no client is waiting.
const ACCEPT_POLL: Duration = Duration::from_millis(20);
/// Pause after an `accept` error, to avoid spinning when descriptors run out.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// Settings for the SOCKS5 listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// Address to bind. Must be loopback.
    pub listen: SocketAddr,
    /// Maximum simultaneous connections. At least 1.
    pub max_connections: usize,
    /// Time allowed for the greeting and the request.
    pub handshake_timeout: Duration,
    /// Time a relayed connection may stay idle.
    pub idle_timeout: Duration,
}

impl ServerConfig {
    fn validate(&self) -> Result<(), NetError> {
        if !self.listen.ip().is_loopback() {
            return Err(NetError::InvalidConfig(
                "listen address must be loopback; public listeners are not supported",
            ));
        }
        if self.max_connections == 0 {
            return Err(NetError::InvalidConfig(
                "max_connections must be at least 1",
            ));
        }
        if self.handshake_timeout.is_zero() || self.idle_timeout.is_zero() {
            return Err(NetError::InvalidConfig("timeouts must be non-zero"));
        }
        Ok(())
    }
}

/// A bound SOCKS5 listener, ready to serve.
pub struct Socks5Server {
    listener: TcpListener,
    config: ServerConfig,
    engine: OutboundEngine,
}

impl Socks5Server {
    /// Validates the settings and binds the listener.
    ///
    /// Binding happens here, so a successful return means the port is held.
    pub fn bind(config: ServerConfig, engine: OutboundEngine) -> Result<Self, NetError> {
        config.validate()?;
        let listener = TcpListener::bind(config.listen).map_err(|error| NetError::Bind {
            addr: config.listen,
            kind: error.kind(),
        })?;
        Ok(Self {
            listener,
            config,
            engine,
        })
    }

    /// The address actually bound. This differs from the request when port 0
    /// was requested.
    pub fn local_addr(&self) -> Result<SocketAddr, NetError> {
        self.listener
            .local_addr()
            .map_err(|error| NetError::Setup(error.kind()))
    }

    /// Serves clients until `shutdown` is requested, then waits for every
    /// connection to finish. Events are delivered to `on_event` from this
    /// thread only. The returned summary is computed from the same events.
    pub fn serve(self, shutdown: &Shutdown, mut on_event: impl FnMut(Event)) -> ServeSummary {
        let mut ledger = Ledger::default();

        if let Err(error) = self.listener.set_nonblocking(true) {
            ledger.deliver(&mut on_event, Event::AcceptFailed { kind: error.kind() });
            return ledger.finish(&mut on_event);
        }

        let (sender, receiver) = mpsc::channel::<Event>();
        let active = AtomicUsize::new(0);
        let context = Context {
            engine: Arc::new(self.engine),
            handshake_timeout: self.config.handshake_timeout,
            idle_timeout: self.config.idle_timeout,
            shutdown: shutdown.clone(),
        };
        let context = &context;
        let listener = &self.listener;
        let max_connections = self.config.max_connections;
        let mut next_id: u64 = 0;

        thread::scope(|scope| loop {
            for event in receiver.try_iter() {
                ledger.deliver(&mut on_event, event);
            }
            if shutdown.is_requested() {
                break;
            }
            match listener.accept() {
                Ok((stream, _peer)) => {
                    next_id += 1;
                    let id = next_id;
                    // Only this loop increments `active`, and handlers only
                    // decrement it, so this check cannot race with another
                    // increment.
                    if active.load(Ordering::SeqCst) >= max_connections {
                        ledger.deliver(&mut on_event, Event::ConnectionRejected { id });
                        drop(stream);
                        continue;
                    }
                    let now_active = active.fetch_add(1, Ordering::SeqCst) + 1;
                    ledger.note_peak(now_active);
                    ledger.deliver(&mut on_event, Event::ConnectionOpened { id });

                    // The slot is taken before anything else can fail, so
                    // every later exit path releases it through the guard.
                    let guard = ActiveGuard(&active);
                    if stream.set_nonblocking(false).is_err() {
                        drop(stream);
                        drop(guard);
                        ledger.deliver(
                            &mut on_event,
                            Event::HandshakeFailed {
                                id,
                                reason: HandshakeFailure::IoError,
                            },
                        );
                        continue;
                    }

                    let sender = sender.clone();
                    scope.spawn(move || {
                        let _guard = guard;
                        // A panic in one connection must not end the listener.
                        // `thread::scope` would re-raise it, so it is caught
                        // here and reported as a failed connection.
                        let report = sender.clone();
                        let handled = panic::catch_unwind(AssertUnwindSafe(move || {
                            handler::handle(stream, id, context, &sender);
                        }));
                        if handled.is_err() {
                            let _ = report.send(Event::HandlerPanicked { id });
                        }
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(ACCEPT_POLL);
                }
                Err(error) => {
                    ledger.deliver(&mut on_event, Event::AcceptFailed { kind: error.kind() });
                    thread::sleep(ACCEPT_BACKOFF);
                }
            }
        });

        // Every connection thread has finished, so no more events can arrive.
        drop(sender);
        for event in receiver.try_iter() {
            ledger.deliver(&mut on_event, event);
        }
        ledger.finish(&mut on_event)
    }
}

/// Totals kept from the event stream. Counting here, and not in the handlers,
/// means the summary and the emitted events always agree.
#[derive(Default)]
struct Ledger {
    summary: ServeSummary,
}

impl Ledger {
    fn deliver(&mut self, on_event: &mut impl FnMut(Event), event: Event) {
        self.count(&event);
        on_event(event);
    }

    fn count(&mut self, event: &Event) {
        let s = &mut self.summary;
        match event {
            Event::ConnectionOpened { .. } => s.accepted += 1,
            Event::ConnectionRejected { .. } => s.rejected += 1,
            // Shutdown is an operator stop, not a failure, so a handshake cut
            // short by shutdown counts with the clean ends below.
            Event::HandshakeFailed {
                reason: HandshakeFailure::Shutdown,
                ..
            } => s.completed += 1,
            Event::HandshakeFailed { .. }
            | Event::ConnectFailed { .. }
            | Event::HandlerPanicked { .. } => s.failed += 1,
            Event::ConnectionClosed { summary, .. } => {
                // A socket error ends a relay as a failure. Every other end,
                // including idle timeout and shutdown, is a clean completion.
                if summary.end == EndReason::Error {
                    s.failed += 1;
                } else {
                    s.completed += 1;
                }
            }
            Event::StrategyApplied { writes, .. } => {
                s.segmented_connections += 1;
                s.segmented_writes += u64::from(*writes);
            }
            Event::AcceptFailed { .. }
            | Event::ConnectionStarted { .. }
            | Event::StrategySkipped { .. }
            | Event::Stopped { .. } => {}
        }
    }

    fn note_peak(&mut self, active: usize) {
        let active = u64::try_from(active).unwrap_or(u64::MAX);
        self.summary.peak_active = self.summary.peak_active.max(active);
    }

    fn finish(self, on_event: &mut impl FnMut(Event)) -> ServeSummary {
        let summary = self.summary;
        on_event(Event::Stopped { summary });
        summary
    }
}

/// Decrements the active-connection count when a handler finishes, even if
/// the handler panics.
struct ActiveGuard<'a>(&'a AtomicUsize);

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
