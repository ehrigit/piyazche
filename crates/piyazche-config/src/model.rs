//! Typed configuration model. Defaults are defined once, in [`Default`].

use std::fmt;
use std::net::IpAddr;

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
    pub inbound: Inbound,
    pub outbound: Outbound,
    pub endpoints: Vec<Endpoint>,
    pub selection: Selection,
    pub transports: Transports,
    pub strategies: Strategies,
    pub diagnostics: Diagnostics,
    /// Non-fatal notes from loading, such as deprecated keys that are accepted
    /// and ignored. Empty for built-in defaults. Never affects validity.
    pub notices: Vec<String>,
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

/// `[inbound]`: local services that accept connections from applications.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inbound {
    pub socks5: Socks5,
}

/// `[inbound.socks5]`: local SOCKS5 listener (RFC 1928, no authentication).
///
/// The listener is loopback-only. Non-loopback addresses are rejected because
/// this build offers no authentication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Socks5 {
    /// Whether `piyazche run` starts the listener.
    pub enabled: bool,
    /// Loopback IP literal: `127.0.0.0/8` or `::1`.
    pub listen_addr: IpAddr,
    /// TCP port, 1..=65535.
    pub port: u16,
    /// Maximum simultaneous client connections.
    pub max_connections: u32,
    /// Time allowed for the greeting and request, in milliseconds.
    pub handshake_timeout_ms: u32,
    /// Time a relayed connection may stay without traffic, in seconds.
    pub idle_timeout_secs: u32,
}

/// `[outbound]`: how piyazche connects to destinations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outbound {
    /// Upper bound for one outbound connect attempt, in milliseconds.
    pub connect_timeout_ms: u32,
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

/// `[selection]`. Drives the path registry, health-aware selection, and
/// bounded adaptive fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub mode: SelectionMode,
    /// Pinned or preferred path: an endpoint id, `direct`, `webtunnel`, or
    /// `snowflake`.
    pub preferred: Option<String>,
    pub fallback_enabled: bool,
    pub unsupported_combination: UnsupportedCombination,
    /// Minimum time a healthy incumbent path is kept before a voluntary
    /// switch, in seconds. Failures and cooldowns ignore it.
    pub min_dwell_secs: u32,
    /// Points by which a challenger path must beat the incumbent's health
    /// score before a switch is allowed. Equal states never switch.
    pub hysteresis_points: u32,
    /// Most extra connection attempts per connection when fallback is
    /// enabled.
    pub max_fallback_attempts: u32,
    /// Delay between fallback attempts, in milliseconds. Also the window
    /// in which a just-failed path is demoted out of auto/prefer
    /// candidates (twice this window).
    pub fallback_backoff_ms: u32,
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
    pub webtunnel: WebTunnelConfig,
    pub arti: ArtiConfig,
    pub snowflake: TransportConfig,
}

/// Default Tokio worker threads for the Arti backend. Kept deliberately
/// small: Arti runs many small tasks, and extra workers cost memory and
/// wakeups on battery-powered targets.
pub const DEFAULT_ARTI_WORKER_THREADS: u32 = 2;

/// `[transports.arti]`: the optional Arti-backed Tor client transport.
///
/// Disabled by default; enabling it never happens implicitly. It is
/// implemented only in builds compiled with the `arti-transport` feature —
/// a build without that feature refuses an enabled Arti transport instead
/// of ignoring it. Bridges and pluggable transports are configured
/// through Arti's own supported boundary (`bridges` lines and
/// `[[transports.arti.pt_transports]]` entries; see ADR 0008 §6). The
/// in-process WebTunnel bridge is a separate path and is never supplied
/// to Arti.
#[derive(Clone, PartialEq, Eq)]
pub struct ArtiConfig {
    pub enabled: bool,
    /// Absolute state directory for Arti's persistent state. When unset,
    /// Arti's own OS-conventional default directories are used. A cache
    /// directory (`<state_dir>/cache`) is derived when this is set.
    pub state_dir: Option<String>,
    /// Tokio worker threads owned by the Arti backend, 1..=16.
    pub worker_threads: u32,
    /// Arti bridge lines, verbatim (torrc `Bridge …` form). These are
    /// secrets: they are never logged, echoed in errors, or shown in
    /// status/diagnostics. Arti parses them when the backend is built.
    pub bridges: Vec<String>,
    /// Pluggable transports Arti may use for the configured bridges.
    /// Each entry is either managed (Arti spawns the binary at `path`)
    /// or unmanaged (`proxy_addr`: Arti connects to a listener the user
    /// runs themselves, loopback only).
    pub pt_transports: Vec<ArtiPtTransportConfig>,
}

impl Default for ArtiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            state_dir: None,
            worker_threads: DEFAULT_ARTI_WORKER_THREADS,
            bridges: Vec::new(),
            pt_transports: Vec::new(),
        }
    }
}

impl fmt::Debug for ArtiConfig {
    /// Redacted on purpose: bridge lines are secrets and the state
    /// directory may sit under a personal path, so neither may reach
    /// logs or diagnostics through `Debug`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArtiConfig")
            .field("enabled", &self.enabled)
            .field(
                "state_dir",
                &if self.state_dir.is_some() {
                    "<configured>"
                } else {
                    "<arti-default>"
                },
            )
            .field("worker_threads", &self.worker_threads)
            .field("bridges", &format!("<{} lines>", self.bridges.len()))
            .field("pt_transports", &self.pt_transports)
            .finish()
    }
}

/// One `[[transports.arti.pt_transports]]` entry: a pluggable transport
/// Arti can use to reach bridges. Exactly one of `path` (managed: Arti
/// launches and monitors that binary) and `proxy_addr` (unmanaged: a
/// loopback listener run by the user) must be set; validation enforces
/// the pairing.
#[derive(Clone, PartialEq, Eq)]
pub struct ArtiPtTransportConfig {
    /// Transport protocol names this entry provides (e.g. `webtunnel`).
    /// A name must match the transport a bridge line uses.
    pub protocols: Vec<String>,
    /// Absolute path to the pluggable-transport binary (managed form).
    pub path: Option<String>,
    /// Loopback `host:port` of an externally run transport (unmanaged
    /// form). Non-loopback addresses are rejected.
    pub proxy_addr: Option<String>,
    /// Command-line arguments for the managed binary. Managed form only.
    pub arguments: Vec<String>,
    /// Launch the managed binary at startup instead of on demand.
    /// Managed form only.
    pub run_on_startup: bool,
}

impl fmt::Debug for ArtiPtTransportConfig {
    /// The binary path is redacted (it is a filesystem path the user may
    /// consider private); the loopback proxy address is not a secret and
    /// is shown.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArtiPtTransportConfig")
            .field("protocols", &self.protocols)
            .field(
                "path",
                &if self.path.is_some() {
                    "<configured>"
                } else {
                    "<none>"
                },
            )
            .field("proxy_addr", &self.proxy_addr)
            .field("arguments", &self.arguments.len())
            .field("run_on_startup", &self.run_on_startup)
            .finish()
    }
}

/// `[transports.webtunnel]`. The in-process WebSocket-over-TLS bridge.
/// Disabled by default. There is no executable: this build dials the tunnel
/// itself, so a stray `executable` key is rejected as unknown rather than
/// silently ignored.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WebTunnelConfig {
    pub enabled: bool,
    /// `wss://` endpoint of the tunnel server. Required when enabled.
    pub wss_url: Option<String>,
    /// Absolute path to an extra PEM bundle of trust anchors appended to the
    /// system roots. Optional.
    pub ca_file: Option<String>,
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

/// `[strategies.segmentation]`: user-space write segmentation of the initial
/// TLS ClientHello record. The writes are application-level. The OS and the TCP
/// stack decide the wire segments, so this does not control packet boundaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentationConfig {
    pub enabled: bool,
    /// Size of each application write of the ClientHello record, in bytes.
    pub fragment_size: u32,
    /// Pause between consecutive writes, in milliseconds.
    pub fragment_delay_ms: u32,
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
            inbound: Inbound {
                socks5: Socks5 {
                    enabled: false,
                    listen_addr: IpAddr::from([127, 0, 0, 1]),
                    port: 1080,
                    max_connections: 64,
                    handshake_timeout_ms: 10_000,
                    idle_timeout_secs: 300,
                },
            },
            outbound: Outbound {
                connect_timeout_ms: 10_000,
            },
            endpoints: Vec::new(),
            selection: Selection {
                mode: SelectionMode::Auto,
                preferred: None,
                fallback_enabled: true,
                unsupported_combination: UnsupportedCombination::Reject,
                min_dwell_secs: 30,
                hysteresis_points: 10,
                max_fallback_attempts: 2,
                fallback_backoff_ms: 250,
            },
            transports: Transports::default(),
            strategies: Strategies {
                sni: ToggleConfig::default(),
                segmentation: SegmentationConfig {
                    enabled: false,
                    fragment_size: 32,
                    fragment_delay_ms: 10,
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
            notices: Vec::new(),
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

impl Default for Socks5 {
    fn default() -> Self {
        Config::default().inbound.socks5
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
