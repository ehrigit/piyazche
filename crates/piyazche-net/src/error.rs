//! Typed errors for the networking crate.
//!
//! Messages never include destinations, client addresses, or OS error text.
//! Only the error kind is kept, so logs and CLI output stay sanitized.

use std::fmt;
use std::io;
use std::net::SocketAddr;

use piyazche_core::ErrorCategory;

/// Errors raised while setting up or running the local listener.
#[derive(Debug)]
pub enum NetError {
    /// The server settings are unusable. The message is a fixed phrase.
    InvalidConfig(&'static str),
    /// The listener could not bind to its address.
    Bind {
        addr: SocketAddr,
        kind: io::ErrorKind,
    },
    /// A listener property could not be read after binding.
    Setup(io::ErrorKind),
}

impl NetError {
    /// Exit-code category for the CLI.
    pub fn category(&self) -> ErrorCategory {
        match self {
            Self::InvalidConfig(_) => ErrorCategory::Config,
            Self::Bind { .. } | Self::Setup(_) => ErrorCategory::Unavailable,
        }
    }
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(reason) => write!(f, "invalid listener settings: {reason}"),
            Self::Bind { addr, kind } => write!(f, "cannot bind {addr}: {kind}"),
            Self::Setup(kind) => write!(f, "listener setup failed: {kind}"),
        }
    }
}

impl std::error::Error for NetError {}
