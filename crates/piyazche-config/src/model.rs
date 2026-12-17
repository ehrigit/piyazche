//! Typed configuration model. Defaults are defined once, in [`Default`].

use piyazche_core::{LogFormat, LogLevel};

/// The only configuration schema version this build understands.
pub const CONFIG_VERSION: u32 = 1;

/// Largest configuration file accepted, in bytes.
pub const MAX_CONFIG_BYTES: usize = 256 * 1024;

/// Full validated configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Schema version; always [`CONFIG_VERSION`] after validation.
    pub config_version: u32,
    pub logging: Logging,
    pub health: Health,
    pub paths: Paths,
    pub endpoints: Vec<Endpoint>,
    pub selection: Selection,
    pub transports: Transports,
    pub strategies: Strategies,
    pub diagnostics: Diagnostics,
}

/// `[logging]`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Logging {
    pub level: LogLevel,
    pub format: LogFormat,
}

/// `[health]`. Reserved for the Phase 2 health engine; validated now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Health {
    /// Upper bound for a single connect attempt, in milliseconds.
    pub connect_timeout_ms: u32,
    /// Interval between health probes, in seconds.
    pub probe_interval_secs: u32,
    /// Maximum probes running at once.
    pub max_concurrent_probes: u32,
    /// Consecutive failures before a path is marked unhealthy.
    pub failure_threshold: u32,
    /// Time an unhealthy path is excluded from selection, in seconds.
    pub cooldown_secs: u32,
}

/// `[paths]`. Reserved; not used by Phase 1 behaviour.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Paths {
    /// Absolute directory for client state, if set.
    pub state_dir: Option<String>,
}

/// One `[[endpoints]]` entry: a directly configured destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// Unique identifier used by `selection.preferred`.
    pub id: String,
    /// Host name or IP literal. Never printed in logs or diagnostics.
    pub host: String,
    /// TCP port, 1..=65535. Defaults to 443.
    pub port: u16,
    /// Whether the destination is expected to speak TLS.
    pub tls: bool,
}

/// `[selection]`. Reserved for the Phase 2 selector; validated now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub mode: SelectionMode,
    /// Pinned or preferred path: an endpoint id, `webtunnel`, or `snowflake`.
    pub preferred: Option<String>,
    pub fallback_enabled: bool,
    pub unsupported_combination: UnsupportedCombination,
}

/// How a path is chosen for a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionMode {
    /// Choose among eligible paths by measured health.
    Auto,
    /// Use only `preferred`; fallback must be disabled.
    Manual,
    /// Try `preferred` first, then other eligible paths.
    Prefer,
}

impl SelectionMode {
    /// Stable configuration value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Manual => "manual",
            Self::Prefer => "prefer",
        }
    }
}

/// What to do when a requested module combination cannot be honoured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsupportedCombination {
    /// Refuse to start. The default.
    Reject,
    /// Start with a reduced plan that is reported explicitly.
    Degrade,
}

impl UnsupportedCombination {
    /// Stable configuration value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reject => "reject",
            Self::Degrade => "degrade",
        }
    }
}

/// `[transports]`
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Transports {
    pub webtunnel: TransportConfig,
    pub snowflake: TransportConfig,
}

/// Settings shared by every external transport module. Disabled by default.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TransportConfig {
    pub enabled: bool,
    /// Absolute path to the transport executable. Required when enabled.
    /// It is verified only in a later phase and never downloaded.
    pub executable: Option<String>,
}

/// `[strategies]`. Every strategy is disabled by default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Strategies {
    pub sni: ToggleConfig,
    pub segmentation: SegmentationConfig,
    pub padding: PaddingConfig,
}

/// A strategy without parameters.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ToggleConfig {
    pub enabled: bool,
}

/// `[strategies.segmentation]`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentationConfig {
    pub enabled: bool,
    /// Smallest user-space write chunk, in bytes.
    pub min_chunk_bytes: u32,
    /// Largest user-space write chunk, in bytes.
    pub max_chunk_bytes: u32,
}

/// `[strategies.padding]`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaddingConfig {
    pub enabled: bool,
    /// Hard cap on padding bytes added per unit of traffic.
    pub max_padding_bytes: u32,
    /// Hard cap on padding as a percentage of payload size.
    pub max_overhead_percent: u32,
}

/// `[diagnostics]`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostics {
    /// Capacity of the in-process event buffer used for reports.
    pub max_events: u32,
    /// Upload policy. Only `never` is accepted in v1.
    pub upload: UploadPolicy,
}

/// Diagnostic upload policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadPolicy {
    Never,
}

impl UploadPolicy {
    /// Stable configuration value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Never => "never",
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            config_version: CONFIG_VERSION,
            logging: Logging {
                level: LogLevel::Info,
                format: LogFormat::Text,
            },
            health: Health {
                connect_timeout_ms: 3000,
                probe_interval_secs: 30,
                max_concurrent_probes: 8,
                failure_threshold: 3,
                cooldown_secs: 30,
            },
            paths: Paths::default(),
            endpoints: Vec::new(),
            selection: Selection {
                mode: SelectionMode::Auto,
                preferred: None,
                fallback_enabled: true,
                unsupported_combination: UnsupportedCombination::Reject,
            },
            transports: Transports::default(),
            strategies: Strategies {
                sni: ToggleConfig::default(),
                segmentation: SegmentationConfig {
                    enabled: false,
                    min_chunk_bytes: 16,
                    max_chunk_bytes: 512,
                },
                padding: PaddingConfig {
                    enabled: false,
                    max_padding_bytes: 1024,
                    max_overhead_percent: 10,
                },
            },
            diagnostics: Diagnostics {
                max_events: 256,
                upload: UploadPolicy::Never,
            },
        }
    }
}

impl Default for Endpoint {
    fn default() -> Self {
        Self {
            id: String::new(),
            host: String::new(),
            port: 443,
            tls: true,
        }
    }
}

impl Default for SegmentationConfig {
    fn default() -> Self {
        Config::default().strategies.segmentation
    }
}

impl Default for PaddingConfig {
    fn default() -> Self {
        Config::default().strategies.padding
    }
}

impl Default for Strategies {
    fn default() -> Self {
        Config::default().strategies
    }
}

impl Default for Logging {
    fn default() -> Self {
        Config::default().logging
    }
}

impl Default for Health {
    fn default() -> Self {
        Config::default().health
    }
}

impl Default for Selection {
    fn default() -> Self {
        Config::default().selection
    }
}

impl Default for Diagnostics {
    fn default() -> Self {
        Config::default().diagnostics
    }
}
