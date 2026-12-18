//! Shared, dependency-free domain types for piyazche.
//!
//! This crate defines the vocabulary used across the workspace: error
//! categories and their exit codes, log levels and formats, and the identity
//! and runtime state of traffic modules. It deliberately contains no I/O.

/// Exit code for a successful command.
pub const EXIT_SUCCESS: u8 = 0;

/// Coarse error categories. Exit codes are part of the CLI contract and must
/// stay stable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCategory {
    /// Internal failure; indicates a bug or an unexpected environment problem.
    Internal,
    /// Invalid command-line usage.
    Usage,
    /// Configuration is missing, unreadable, malformed, or invalid.
    Config,
    /// The requested behaviour is reserved for a later phase.
    NotImplemented,
    /// The requested behaviour is implemented but cannot run on this platform
    /// or with the current configuration.
    Unavailable,
}

impl ErrorCategory {
    /// Process exit code for this category.
    pub const fn exit_code(self) -> u8 {
        match self {
            Self::Internal => 1,
            Self::Usage => 2,
            Self::Config => 3,
            Self::NotImplemented => 4,
            Self::Unavailable => 5,
        }
    }

    /// Stable machine-readable name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::Usage => "usage",
            Self::Config => "config",
            Self::NotImplemented => "not_implemented",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Log severity. Ordered from most to least severe via [`LogLevel::rank`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl LogLevel {
    /// Parses a configuration value such as `"info"`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "error" => Some(Self::Error),
            "warn" => Some(Self::Warn),
            "info" => Some(Self::Info),
            "debug" => Some(Self::Debug),
            "trace" => Some(Self::Trace),
            _ => None,
        }
    }

    /// Stable lowercase name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }

    /// Numeric severity: lower is more severe.
    pub const fn rank(self) -> u8 {
        match self {
            Self::Error => 0,
            Self::Warn => 1,
            Self::Info => 2,
            Self::Debug => 3,
            Self::Trace => 4,
        }
    }

    /// Returns true when an event at `self` should be emitted under the
    /// configured `threshold`.
    pub const fn is_enabled_at(self, threshold: LogLevel) -> bool {
        self.rank() <= threshold.rank()
    }
}

/// Output encoding for log records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Text,
    Json,
}

impl LogFormat {
    /// Parses a configuration value such as `"json"`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "text" => Some(Self::Text),
            "json" => Some(Self::Json),
            _ => None,
        }
    }

    /// Stable lowercase name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Json => "json",
        }
    }
}

/// Whether a module is a transport (how bytes reach the destination) or a
/// traffic-handling strategy (how bytes are shaped on the way there).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleKind {
    Transport,
    Strategy,
}

/// Every independently toggleable module reserved by the configuration schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ModuleId {
    WebTunnel,
    /// Arti-backed Tor streams. Implemented only in builds with the
    /// `arti-transport` feature (see [`ModuleId::is_implemented`]).
    Arti,
    Snowflake,
    Sni,
    Segmentation,
    Padding,
}

impl ModuleId {
    /// All modules, in the order they are reported.
    pub const ALL: [ModuleId; 6] = [
        ModuleId::WebTunnel,
        ModuleId::Arti,
        ModuleId::Snowflake,
        ModuleId::Sni,
        ModuleId::Segmentation,
        ModuleId::Padding,
    ];

    /// Short stable name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::WebTunnel => "webtunnel",
            Self::Arti => "arti",
            Self::Snowflake => "snowflake",
            Self::Sni => "sni",
            Self::Segmentation => "segmentation",
            Self::Padding => "padding",
        }
    }

    /// Dotted configuration path of the module's section.
    pub const fn config_path(self) -> &'static str {
        match self {
            Self::WebTunnel => "transports.webtunnel",
            Self::Arti => "transports.arti",
            Self::Snowflake => "transports.snowflake",
            Self::Sni => "strategies.sni",
            Self::Segmentation => "strategies.segmentation",
            Self::Padding => "strategies.padding",
        }
    }

    /// Module kind.
    pub const fn kind(self) -> ModuleKind {
        match self {
            Self::WebTunnel | Self::Arti | Self::Snowflake => ModuleKind::Transport,
            Self::Sni | Self::Segmentation | Self::Padding => ModuleKind::Strategy,
        }
    }

    /// Whether this build contains a runtime implementation of the module.
    ///
    /// This build implements the webtunnel transport (the in-process
    /// WebSocket-over-TLS bridge) and the segmentation strategy
    /// (application-level write splitting). The Arti transport is
    /// implemented only when the `arti-transport` feature is compiled in;
    /// this crate mirrors that feature so the answer stays truthful per
    /// build. Everything else is reported as not implemented. A module
    /// must never be reported as working unless this returns true and its
    /// tests pass.
    pub const fn is_implemented(self) -> bool {
        match self {
            Self::WebTunnel | Self::Segmentation => true,
            Self::Arti => cfg!(feature = "arti-transport"),
            Self::Snowflake | Self::Sni | Self::Padding => false,
        }
    }
}

/// Runtime state of a module as reported to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleState {
    /// Disabled in configuration; it will never be started.
    Disabled,
    /// Enabled in configuration, and this build runs it.
    EnabledImplemented,
    /// Enabled in configuration, but this build cannot run it.
    EnabledNotImplemented,
}

impl ModuleState {
    /// Derives the state from the configured `enabled` flag.
    ///
    /// An enabled module is reported as implemented only when
    /// [`ModuleId::is_implemented`] says so. The state describes configuration
    /// and build support, not whether a plan accepted the module.
    pub const fn for_module(id: ModuleId, enabled: bool) -> Self {
        match (enabled, id.is_implemented()) {
            (false, _) => Self::Disabled,
            (true, true) => Self::EnabledImplemented,
            (true, false) => Self::EnabledNotImplemented,
        }
    }

    /// Stable machine-readable name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::EnabledImplemented => "enabled-implemented",
            Self::EnabledNotImplemented => "enabled-not-implemented",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_are_stable_and_distinct() {
        let codes = [
            ErrorCategory::Internal.exit_code(),
            ErrorCategory::Usage.exit_code(),
            ErrorCategory::Config.exit_code(),
            ErrorCategory::NotImplemented.exit_code(),
            ErrorCategory::Unavailable.exit_code(),
        ];
        assert_eq!(codes, [1, 2, 3, 4, 5]);
        assert_ne!(EXIT_SUCCESS, codes[0]);
    }

    #[test]
    fn log_level_parses_only_known_values() {
        assert_eq!(LogLevel::parse("debug"), Some(LogLevel::Debug));
        assert_eq!(LogLevel::parse("DEBUG"), None);
        assert_eq!(LogLevel::parse("verbose"), None);
        assert!(LogLevel::Warn.is_enabled_at(LogLevel::Info));
        assert!(!LogLevel::Debug.is_enabled_at(LogLevel::Info));
    }

    #[test]
    fn log_format_parses_only_known_values() {
        assert_eq!(LogFormat::parse("text"), Some(LogFormat::Text));
        assert_eq!(LogFormat::parse("json"), Some(LogFormat::Json));
        assert_eq!(LogFormat::parse("xml"), None);
    }

    #[test]
    fn module_names_and_paths_are_unique() {
        let mut names: Vec<&str> = ModuleId::ALL.iter().map(|m| m.name()).collect();
        let mut paths: Vec<&str> = ModuleId::ALL.iter().map(|m| m.config_path()).collect();
        names.sort_unstable();
        paths.sort_unstable();
        names.dedup();
        paths.dedup();
        assert_eq!(names.len(), ModuleId::ALL.len());
        assert_eq!(paths.len(), ModuleId::ALL.len());
    }

    #[test]
    fn implemented_modules_report_enabled_states_and_the_rest_do_not() {
        for id in ModuleId::ALL {
            assert_eq!(ModuleState::for_module(id, false), ModuleState::Disabled);
            // Arti is implemented only under the mirrored feature, exactly
            // as `is_implemented` reports it.
            let implemented = matches!(id, ModuleId::WebTunnel | ModuleId::Segmentation)
                || (id == ModuleId::Arti && cfg!(feature = "arti-transport"));
            let expected = if implemented {
                ModuleState::EnabledImplemented
            } else {
                ModuleState::EnabledNotImplemented
            };
            assert_eq!(ModuleState::for_module(id, true), expected, "{}", id.name());
            assert_eq!(id.is_implemented(), implemented, "{}", id.name());
        }
    }

    #[test]
    fn transports_and_strategies_are_classified() {
        assert_eq!(ModuleId::WebTunnel.kind(), ModuleKind::Transport);
        assert_eq!(ModuleId::Arti.kind(), ModuleKind::Transport);
        assert_eq!(ModuleId::Snowflake.kind(), ModuleKind::Transport);
        assert_eq!(ModuleId::Sni.kind(), ModuleKind::Strategy);
        assert_eq!(ModuleId::Segmentation.kind(), ModuleKind::Strategy);
        assert_eq!(ModuleId::Padding.kind(), ModuleKind::Strategy);
    }
}
