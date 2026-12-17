//! Traffic-handling strategies: identities, capabilities, and support status.
//!
//! A strategy changes how bytes are written or shaped on a connection. It does
//! not choose where the connection goes; transports do that (and none is
//! implemented yet). Each strategy declares the capabilities it needs from the
//! path. Only the coordinator decides whether a strategy runs, so a strategy is
//! never started on its own.

use piyazche_core::ModuleId;

pub mod padding;
pub mod segmentation;
pub mod sni;

pub use segmentation::{SegmentationSettings, SkipReason};

/// Something a path must provide for a strategy to work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    /// The first bytes from the client can be read before they are forwarded.
    ClientHelloAccess,
    /// The application decides how writes are split. This is not TCP segmentation.
    StreamWriteControl,
    /// A TLS library exposes a safe hook for changing the ClientHello.
    TlsLibraryHook,
    /// The protocol has a framing layer where padding can be inserted safely.
    PaddingFramingHook,
}

impl Capability {
    /// Stable identifier for status output.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClientHelloAccess => "clienthello_access",
            Self::StreamWriteControl => "stream_write_control",
            Self::TlsLibraryHook => "tls_library_hook",
            Self::PaddingFramingHook => "padding_framing_hook",
        }
    }
}

/// Every traffic-handling strategy known to this build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StrategyId {
    Sni,
    Segmentation,
    Padding,
}

impl StrategyId {
    /// Documented execution order. A strategy earlier in this list acts on the
    /// bytes before a later one does. SNI rewriting must see the ClientHello
    /// before segmentation splits it. Padding comes last, at the framing layer.
    pub const ORDER: [StrategyId; 3] = [
        StrategyId::Sni,
        StrategyId::Segmentation,
        StrategyId::Padding,
    ];

    /// Short stable name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Sni => "sni",
            Self::Segmentation => "segmentation",
            Self::Padding => "padding",
        }
    }

    /// Dotted configuration path.
    pub const fn config_path(self) -> &'static str {
        match self {
            Self::Sni => "strategies.sni",
            Self::Segmentation => "strategies.segmentation",
            Self::Padding => "strategies.padding",
        }
    }
}

/// Whether this build can run a strategy at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    /// A runtime implementation exists and is tested.
    Implemented,
    /// No runtime implementation. The reason is fixed text that is safe to show.
    NotImplemented { reason: &'static str },
}

/// What the coordinator needs to know about one strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Descriptor {
    pub id: StrategyId,
    /// Path capabilities the strategy needs.
    pub requires: &'static [Capability],
    pub support: Support,
}

/// The strategies this build knows about, with their real support status.
///
/// Support is not stored here. It comes from `piyazche-core`'s
/// `ModuleId::is_implemented`, the single source of truth for what this build
/// runs. The fixed reason text used for an unimplemented strategy stays here.
pub fn catalog() -> [Descriptor; 3] {
    [
        Descriptor {
            id: StrategyId::Sni,
            requires: &[Capability::ClientHelloAccess, Capability::TlsLibraryHook],
            support: support_of(ModuleId::Sni, sni::NOT_IMPLEMENTED),
        },
        Descriptor {
            id: StrategyId::Segmentation,
            requires: &[
                Capability::ClientHelloAccess,
                Capability::StreamWriteControl,
            ],
            support: support_of(ModuleId::Segmentation, ""),
        },
        Descriptor {
            id: StrategyId::Padding,
            requires: &[Capability::PaddingFramingHook],
            support: support_of(ModuleId::Padding, padding::NOT_IMPLEMENTED),
        },
    ]
}

/// Maps the core implementation status of a module to a strategy support value.
fn support_of(module: ModuleId, not_implemented_reason: &'static str) -> Support {
    if module.is_implemented() {
        Support::Implemented
    } else {
        Support::NotImplemented {
            reason: not_implemented_reason,
        }
    }
}

#[cfg(test)]
mod support_truth_tests {
    use super::*;

    #[test]
    fn catalog_support_is_derived_from_the_core_implementation_status() {
        for descriptor in catalog() {
            let module = match descriptor.id {
                StrategyId::Sni => ModuleId::Sni,
                StrategyId::Segmentation => ModuleId::Segmentation,
                StrategyId::Padding => ModuleId::Padding,
            };
            let implemented = matches!(descriptor.support, Support::Implemented);
            assert_eq!(
                implemented,
                module.is_implemented(),
                "{} disagrees with piyazche-core",
                descriptor.id.name()
            );
        }
    }

    #[test]
    fn the_required_labels_hold_for_this_build() {
        // Segmentation is the only strategy this build runs. SNI and padding are
        // reported as not implemented, never as working.
        let support = |id| {
            catalog()
                .into_iter()
                .find(|d| d.id == id)
                .map(|d| d.support)
                .unwrap()
        };
        assert_eq!(support(StrategyId::Segmentation), Support::Implemented);
        assert!(matches!(
            support(StrategyId::Sni),
            Support::NotImplemented { .. }
        ));
        assert!(matches!(
            support(StrategyId::Padding),
            Support::NotImplemented { .. }
        ));
    }
}
