//! Padding strategy: not implemented.
//!
//! Padding adds bytes to a stream. In an ordinary TCP stream, those bytes
//! would be read by the application as data, which corrupts HTTP, TLS, and
//! most other protocols. Padding is only safe where the protocol has a framing
//! layer that ignores padding. Direct TCP has no such layer, so this build
//! does not pad.
//!
//! A future transport that has an explicit padding layer must declare
//! [`crate::strategy::Capability::PaddingFramingHook`] and document its framing
//! before this strategy can run there. Padding must also stay within the
//! configured byte and overhead budgets, and its overhead must be measured.
//!
//! Enabling `strategies.padding` makes the coordinator refuse the plan (or drop
//! the strategy when degradation is allowed). It never runs silently.

/// Fixed text for status and logs.
pub const NOT_IMPLEMENTED: &str = "padding is not implemented: direct TCP has no protocol framing where padding is safe, so no bytes are added";
