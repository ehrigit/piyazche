//! Local networking foundation for piyazche (Phase 2).
//!
//! The data path is:
//!
//! ```text
//! applications -> inbound::Socks5Server (SOCKS5 parsing, handshake)
//!              -> connection context (destination, per-run id)
//!              -> coordination (validates the plan, once, before any listener)
//!              -> outbound::OutboundEngine (carries the planned transport)
//!              -> direct TCP destination
//! ```
//!
//! Transport selection and traffic strategies are separate. Direct TCP is the
//! only transport. Segmentation is an application-level write split on the
//! opening bytes, not TCP packet segmentation. SNI and padding are reported as
//! not implemented. The inbound server and the outbound engine do not know each
//! other's internals, and the outbound engine takes a [`outbound::Destination`],
//! never SOCKS5 types.
//!
//! Path selection, health evaluation, and bounded fallback sit between
//! coordination and the engine: a [`selection::PathRuntime`] registers the
//! available paths, records transport and endpoint health from probes and
//! real connection outcomes, and answers every `plan` with the selected
//! path plus a fixed, human-readable reason.
//!
//! Only `std` is used. There is no `unsafe` code and no global mutable state.

pub mod coordination;
pub mod error;
pub mod event;
pub mod health;
pub mod inbound;
pub mod outbound;
pub mod paths;
pub mod selection;
pub mod shutdown;
pub mod strategy;

pub use error::NetError;
pub use event::{ConnectionSummary, EndReason, Event, HandshakeFailure, ServeSummary};
pub use paths::{PathId, PathRecord, PathRegistry, RegistryError};
pub use selection::{
    Clock, DecisionRecord, PathRuntime, PathRuntimeConfig, SelectionDecision, SelectionPolicy,
    SystemClock,
};
pub use shutdown::Shutdown;
pub use strategy::{SegmentationSettings, StrategyId};
