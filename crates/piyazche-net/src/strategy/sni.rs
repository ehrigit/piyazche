//! SNI strategy: not implemented.
//!
//! Changing the server name in a TLS ClientHello needs three things this build
//! does not have:
//!
//! 1. A TLS library hook that exposes the ClientHello for safe modification.
//!    Patching bytes of an established TLS implementation is brittle, and
//!    GOALS §5.1 forbids it.
//! 2. Knowledge of the ClientHello's extension ordering, session resumption,
//!    and Encrypted ClientHello. A changed name can change what the server
//!    selects, and the certificate check then fails or is weakened.
//! 3. A clear statement of whose identity the connection now claims. Changing
//!    the name never proves who the peer is, and certificate verification must
//!    still check the intended host.
//!
//! Detecting or parsing an SNI value does not change it. This module therefore
//! has no parser and performs no rewriting. Enabling `strategies.sni` makes the
//! coordinator refuse the plan (or drop the strategy when degradation is
//! allowed). It never runs silently.

/// Fixed text for status and logs.
pub const NOT_IMPLEMENTED: &str = "SNI rewriting is not implemented: it needs a TLS library hook that exposes the ClientHello safely, which this build does not have; no bytes are changed";
