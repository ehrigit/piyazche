//! Semantic validation: ranges, references, and cross-field conflicts.
//!
//! Field types are checked while parsing (see `schema.rs`). This module
//! checks the rules that need the whole configuration, and it re-checks ranges
//! so programmatically built configurations are held to the same standard.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;

use piyazche_core::ModuleId;

use crate::error::{ConfigError, ConfigErrorKind};
use crate::model::{
    Config, Diagnostics, Endpoint, Health, Inbound, Outbound, PaddingConfig, Paths,
    SegmentationConfig, Selection, SelectionMode, Strategies, TransportConfig, Transports,
    WebTunnelConfig, CONFIG_VERSION,
};
use crate::section::Bounds;

/// Numeric limits shared by the parser and [`Config::validate`].
pub(crate) mod limits {
    use crate::section::Bounds;

    pub(crate) const CONNECT_TIMEOUT_MS: Bounds = Bounds::new(100, 60_000);
    pub(crate) const PROBE_INTERVAL_SECS: Bounds = Bounds::new(5, 3_600);
    pub(crate) const MAX_CONCURRENT_PROBES: Bounds = Bounds::new(1, 32);
    pub(crate) const FAILURE_THRESHOLD: Bounds = Bounds::new(1, 100);
    pub(crate) const COOLDOWN_SECS: Bounds = Bounds::new(0, 3_600);
    pub(crate) const ENDPOINT_PORT: Bounds = Bounds::new(1, 65_535);
    pub(crate) const CHUNK_BYTES: Bounds = Bounds::new(1, 16_384);
    pub(crate) const FRAGMENT_SIZE: Bounds = Bounds::new(1, 1_024);
    pub(crate) const FRAGMENT_DELAY_MS: Bounds = Bounds::new(0, 250);
    pub(crate) const PADDING_MAX_BYTES: Bounds = Bounds::new(0, 65_536);
    pub(crate) const PADDING_OVERHEAD_PERCENT: Bounds = Bounds::new(0, 100);
    pub(crate) const MAX_EVENTS: Bounds = Bounds::new(1, 10_000);
    pub(crate) const SOCKS5_PORT: Bounds = Bounds::new(1, 65_535);
    pub(crate) const SOCKS5_CONNECTIONS: Bounds = Bounds::new(1, 1_024);
    pub(crate) const SOCKS5_HANDSHAKE_MS: Bounds = Bounds::new(100, 60_000);
    pub(crate) const SOCKS5_IDLE_SECS: Bounds = Bounds::new(10, 3_600);
    pub(crate) const OUTBOUND_CONNECT_MS: Bounds = Bounds::new(100, 60_000);
    pub(crate) const MIN_DWELL_SECS: Bounds = Bounds::new(0, 3_600);
    pub(crate) const HYSTERESIS_POINTS: Bounds = Bounds::new(0, 100);
    pub(crate) const FALLBACK_ATTEMPTS: Bounds = Bounds::new(1, 8);
    pub(crate) const FALLBACK_BACKOFF_MS: Bounds = Bounds::new(0, 60_000);
    pub(crate) const ARTI_WORKER_THREADS: Bounds = Bounds::new(1, 16);

    pub(crate) const MAX_ENDPOINTS: usize = 64;
    pub(crate) const MAX_ID_LEN: usize = 64;
    pub(crate) const MAX_HOST_LEN: usize = 253;
    pub(crate) const MAX_PATH_LEN: usize = 4_096;
    pub(crate) const MAX_BRIDGES: usize = 64;
    pub(crate) const MAX_BRIDGE_LINE_LEN: usize = 8_192;
    pub(crate) const MAX_PT_TRANSPORTS: usize = 16;
}

impl Config {
    /// Checks every semantic rule of the configuration.
    ///
    /// This performs no I/O and starts nothing. Parsing calls it
    /// automatically; call it directly after building a `Config` in code.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.config_version != CONFIG_VERSION {
            return Err(ConfigError::new(
                ConfigErrorKind::UnsupportedVersion,
                format!(
                    "unsupported config_version {}; this build supports version {CONFIG_VERSION}",
                    self.config_version
                ),
            )
            .for_key("config_version"));
        }
        validate_inbound(&self.inbound)?;
        validate_outbound(&self.outbound)?;
        validate_health(&self.health)?;
        validate_paths(&self.paths)?;
        validate_endpoints(&self.endpoints)?;
        validate_transports(&self.transports)?;
        validate_strategies(&self.strategies)?;
        validate_diagnostics(&self.diagnostics)?;
        validate_selection(&self.selection, &self.endpoints, &self.transports)?;
        Ok(())
    }
}

fn conflict(key: &str, message: impl Into<String>) -> ConfigError {
    ConfigError::new(ConfigErrorKind::Conflict, message).for_key(key)
}

fn invalid(key: &str, message: impl Into<String>) -> ConfigError {
    ConfigError::new(ConfigErrorKind::InvalidValue, message).for_key(key)
}

fn check_range(key: &str, value: u32, bounds: Bounds) -> Result<(), ConfigError> {
    if bounds.contains(i64::from(value)) {
        Ok(())
    } else {
        Err(invalid(
            key,
            format!(
                "value out of range: expected an integer from {} to {}",
                bounds.min, bounds.max
            ),
        ))
    }
}

/// Accepts only loopback addresses: `127.0.0.0/8` and `::1`.
pub(crate) fn is_loopback(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback(),
    }
}

fn validate_inbound(inbound: &Inbound) -> Result<(), ConfigError> {
    let s = &inbound.socks5;
    if !is_loopback(s.listen_addr) {
        return Err(invalid(
            "inbound.socks5.listen_addr",
            "must be a loopback address (127.0.0.0/8 or ::1); public listeners are not supported",
        ));
    }
    check_range(
        "inbound.socks5.port",
        u32::from(s.port),
        limits::SOCKS5_PORT,
    )?;
    check_range(
        "inbound.socks5.max_connections",
        s.max_connections,
        limits::SOCKS5_CONNECTIONS,
    )?;
    check_range(
        "inbound.socks5.handshake_timeout_ms",
        s.handshake_timeout_ms,
        limits::SOCKS5_HANDSHAKE_MS,
    )?;
    check_range(
        "inbound.socks5.idle_timeout_secs",
        s.idle_timeout_secs,
        limits::SOCKS5_IDLE_SECS,
    )?;
    Ok(())
}

fn validate_outbound(outbound: &Outbound) -> Result<(), ConfigError> {
    check_range(
        "outbound.connect_timeout_ms",
        outbound.connect_timeout_ms,
        limits::OUTBOUND_CONNECT_MS,
    )
}

fn validate_health(health: &Health) -> Result<(), ConfigError> {
    check_range(
        "health.connect_timeout_ms",
        health.connect_timeout_ms,
        limits::CONNECT_TIMEOUT_MS,
    )?;
    check_range(
        "health.probe_interval_secs",
        health.probe_interval_secs,
        limits::PROBE_INTERVAL_SECS,
    )?;
    check_range(
        "health.max_concurrent_probes",
        health.max_concurrent_probes,
        limits::MAX_CONCURRENT_PROBES,
    )?;
    check_range(
        "health.failure_threshold",
        health.failure_threshold,
        limits::FAILURE_THRESHOLD,
    )?;
    check_range(
        "health.cooldown_secs",
        health.cooldown_secs,
        limits::COOLDOWN_SECS,
    )?;
    // A probe must finish before the next one is due.
    if u64::from(health.connect_timeout_ms) >= u64::from(health.probe_interval_secs) * 1000 {
        return Err(conflict(
            "health.connect_timeout_ms",
            "connect_timeout_ms must be shorter than probe_interval_secs",
        ));
    }
    Ok(())
}

/// Accepts absolute paths without control characters.
pub(crate) fn valid_absolute_path(key: &str, value: &str) -> Result<(), ConfigError> {
    if value.is_empty() || value.len() > limits::MAX_PATH_LEN {
        return Err(invalid(
            key,
            "path must be non-empty and at most 4096 bytes",
        ));
    }
    if value.chars().any(char::is_control) {
        return Err(invalid(key, "path must not contain control characters"));
    }
    if !Path::new(value).is_absolute() {
        return Err(invalid(key, "path must be absolute"));
    }
    Ok(())
}

fn validate_paths(paths: &Paths) -> Result<(), ConfigError> {
    match &paths.state_dir {
        None => Ok(()),
        Some(dir) => valid_absolute_path("paths.state_dir", dir),
    }
}

fn valid_endpoint_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= limits::MAX_ID_LEN
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= limits::MAX_HOST_LEN
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == ':')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains("..")
}

/// Transport names that an endpoint id may not reuse.
const RESERVED_PATH_NAMES: [&str; 3] = [
    ModuleId::WebTunnel.name(),
    ModuleId::Snowflake.name(),
    ModuleId::Arti.name(),
];

fn validate_endpoints(endpoints: &[Endpoint]) -> Result<(), ConfigError> {
    if endpoints.len() > limits::MAX_ENDPOINTS {
        return Err(conflict(
            "endpoints",
            format!("at most {} endpoints are supported", limits::MAX_ENDPOINTS),
        ));
    }
    let mut seen: Vec<&str> = Vec::with_capacity(endpoints.len());
    for (index, endpoint) in endpoints.iter().enumerate() {
        let key = format!("endpoints[{}]", index + 1);
        if !valid_endpoint_id(&endpoint.id) {
            return Err(invalid(
                &format!("{key}.id"),
                "id must be 1-64 ASCII letters, digits, `-` or `_`",
            ));
        }
        if RESERVED_PATH_NAMES.contains(&endpoint.id.as_str()) {
            return Err(conflict(
                &format!("{key}.id"),
                "id is reserved for a transport name",
            ));
        }
        if seen.contains(&endpoint.id.as_str()) {
            return Err(conflict(&format!("{key}.id"), "duplicate endpoint id"));
        }
        seen.push(&endpoint.id);
        if !valid_host(&endpoint.host) {
            return Err(invalid(
                &format!("{key}.host"),
                "host must be a host name or IP literal of at most 253 characters",
            ));
        }
        check_range(
            &format!("{key}.port"),
            u32::from(endpoint.port),
            limits::ENDPOINT_PORT,
        )?;
    }
    Ok(())
}

fn validate_transports(transports: &Transports) -> Result<(), ConfigError> {
    validate_webtunnel(&transports.webtunnel)?;
    validate_arti(transports)?;
    validate_transport("snowflake", &transports.snowflake)
}

/// Validates `[transports.arti]`. A configured state directory must be
/// absolute (Arti keeps state there, like `paths.state_dir`); the worker
/// count is bounded. Omitting `state_dir` selects Arti's own
/// OS-conventional locations, which need no validation here.
///
/// Bridge lines are secrets: they are checked for shape only (non-empty
/// single lines within a length bound) and are never echoed in errors;
/// Arti parses their grammar when the backend is built. Pluggable
/// transports must pair with at least one bridge, must set exactly one
/// of `path` (managed binary, absolute) or `proxy_addr` (unmanaged
/// loopback listener), and must not repeat a protocol name — Arti would
/// otherwise silently let the last entry win.
fn validate_arti(transports: &Transports) -> Result<(), ConfigError> {
    let arti = &transports.arti;
    if let Some(dir) = &arti.state_dir {
        valid_absolute_path("transports.arti.state_dir", dir)?;
    }
    check_range(
        "transports.arti.worker_threads",
        arti.worker_threads,
        limits::ARTI_WORKER_THREADS,
    )?;
    if arti.bridges.len() > limits::MAX_BRIDGES {
        return Err(invalid(
            "transports.arti.bridges",
            "too many bridge lines configured",
        ));
    }
    for line in &arti.bridges {
        if line.trim().is_empty()
            || line.len() > limits::MAX_BRIDGE_LINE_LEN
            || line.chars().any(char::is_control)
        {
            return Err(invalid(
                "transports.arti.bridges",
                "bridge lines must be non-empty single lines",
            ));
        }
    }
    let transports_key = "transports.arti.pt_transports";
    if !arti.pt_transports.is_empty() && arti.bridges.is_empty() {
        return Err(invalid(
            transports_key,
            "pluggable transports require at least one bridge in `bridges`",
        ));
    }
    if arti.pt_transports.len() > limits::MAX_PT_TRANSPORTS {
        return Err(invalid(
            transports_key,
            "too many pluggable transports configured",
        ));
    }
    let mut seen_protocols: Vec<&str> = Vec::new();
    for (index, transport) in arti.pt_transports.iter().enumerate() {
        let base = format!("{transports_key}[{}]", index + 1);
        let protocols_key = format!("{base}.protocols");
        if transport.protocols.is_empty() {
            return Err(invalid(&protocols_key, "at least one protocol is required"));
        }
        for protocol in &transport.protocols {
            let name_ok = !protocol.is_empty()
                && protocol
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            if !name_ok {
                return Err(invalid(
                    &protocols_key,
                    "protocol names use letters, digits, '-' and '_' only",
                ));
            }
            if seen_protocols.contains(&protocol.as_str()) {
                return Err(invalid(
                    &protocols_key,
                    "duplicate pluggable transport protocol",
                ));
            }
            seen_protocols.push(protocol.as_str());
        }
        match (&transport.path, &transport.proxy_addr) {
            (Some(path), None) => {
                valid_absolute_path(&format!("{base}.path"), path)?;
            }
            (None, Some(proxy_addr)) => {
                if !transport.arguments.is_empty() {
                    return Err(invalid(
                        &format!("{base}.arguments"),
                        "arguments require a managed transport (`path`)",
                    ));
                }
                if transport.run_on_startup {
                    return Err(invalid(
                        &format!("{base}.run_on_startup"),
                        "run_on_startup requires a managed transport (`path`)",
                    ));
                }
                validate_loopback_addr(&format!("{base}.proxy_addr"), proxy_addr)?;
            }
            (Some(_), Some(_)) => {
                return Err(invalid(
                    &base,
                    "set exactly one of `path` (managed) or `proxy_addr` (unmanaged), not both",
                ));
            }
            (None, None) => {
                return Err(invalid(
                    &base,
                    "set exactly one of `path` (managed) or `proxy_addr` (unmanaged)",
                ));
            }
        }
        for argument in &transport.arguments {
            if argument.chars().any(char::is_control) {
                return Err(invalid(
                    &format!("{base}.arguments"),
                    "arguments must not contain control characters",
                ));
            }
        }
    }
    Ok(())
}

/// An unmanaged pluggable-transport address: a loopback IP literal with a
/// real port. Arti itself only warns about non-local transports; this
/// build refuses them, because a remote plaintext SOCKS hop to a PT would
/// expose the bridge connection metadata to the local network.
fn validate_loopback_addr(key: &str, value: &str) -> Result<(), ConfigError> {
    let expected = "expected a loopback IP:port (for example 127.0.0.1:11080)";
    let addr: SocketAddr = value.parse().map_err(|_| invalid(key, expected))?;
    if !addr.ip().is_loopback() {
        return Err(invalid(key, "address must be loopback"));
    }
    if addr.port() == 0 {
        return Err(invalid(key, "port must not be 0"));
    }
    Ok(())
}

fn validate_transport(name: &str, transport: &TransportConfig) -> Result<(), ConfigError> {
    let key = format!("transports.{name}.executable");
    match &transport.executable {
        Some(exe) => valid_absolute_path(&key, exe)?,
        None if transport.enabled => {
            return Err(ConfigError::new(
                ConfigErrorKind::MissingField,
                "executable is required when enabled = true",
            )
            .for_key(key));
        }
        None => {}
    }
    Ok(())
}

/// Validates `[transports.webtunnel]`. An enabled tunnel must name a
/// `wss://` endpoint; any value that is present is checked even while
/// disabled, so a typo is never silently accepted.
fn validate_webtunnel(config: &WebTunnelConfig) -> Result<(), ConfigError> {
    if let Some(url) = &config.wss_url {
        validate_wss_url(url)?;
    } else if config.enabled {
        return Err(ConfigError::new(
            ConfigErrorKind::MissingField,
            "wss_url is required when enabled = true",
        )
        .for_key("transports.webtunnel.wss_url"));
    }
    if let Some(path) = &config.ca_file {
        valid_absolute_path("transports.webtunnel.ca_file", path)?;
    }
    Ok(())
}

/// Checks a `wss://` URL with no third-party parser: scheme, host, optional
/// port, optional path. Userinfo and fragments are rejected; a missing path
/// defaults to `/`.
fn validate_wss_url(url: &str) -> Result<(), ConfigError> {
    const KEY: &str = "transports.webtunnel.wss_url";
    let invalid = |message: &str| invalid(KEY, message);
    if url
        .chars()
        .any(|c| c.is_control() || c == ' ' || c == '#' || c == '@')
    {
        return Err(invalid(
            "must be a wss:// URL without whitespace, userinfo, or a fragment",
        ));
    }
    if !url
        .get(..6)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("wss://"))
    {
        return Err(invalid(
            "scheme must be wss://; ws:// and http(s):// are not accepted",
        ));
    }
    let rest = &url[6..];
    if rest.is_empty() {
        return Err(invalid("endpoint must contain a host"));
    }
    // Split host authority from path (and query), keeping the path optional.
    let (authority, tail) = match rest.find(['/', '?']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err(invalid("endpoint must contain a host"));
    }
    // host[:port], with IPv6 literals in brackets.
    let (host, port) = if let Some(inner) = authority.strip_prefix('[') {
        let close = inner
            .find(']')
            .ok_or_else(|| invalid("IPv6 host must be enclosed in brackets"))?;
        let host = &inner[..close];
        let after = &inner[close + 1..];
        let port = match after.strip_prefix(':') {
            Some(p) => Some(p),
            None if after.is_empty() => None,
            None => return Err(invalid("unexpected characters after an IPv6 host")),
        };
        (host, port)
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    let host_ok = host.parse::<std::net::IpAddr>().is_ok()
        || (!host.is_empty()
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'));
    if !host_ok {
        return Err(invalid(
            "host must be a host name or IP literal of ASCII letters, digits, '.' and '-'",
        ));
    }
    if let Some(port) = port {
        if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
            return Err(invalid("port must be a number between 1 and 65535"));
        }
        let value: u32 = port
            .parse()
            .map_err(|_| invalid("port must be a number between 1 and 65535"))?;
        if value == 0 || value > 65535 {
            return Err(invalid("port must be a number between 1 and 65535"));
        }
    }
    if let Some(path) = tail.strip_prefix('?') {
        if path.is_empty() {
            return Err(invalid("query must not be empty after '?'"));
        }
    } else if let Some(path) = tail.strip_prefix('/') {
        if path.chars().any(|c| c.is_control() || c == ' ') {
            return Err(invalid(
                "path must not contain whitespace or control characters",
            ));
        }
    } else if !tail.is_empty() {
        return Err(invalid("path must start with '/' or '?'"));
    }
    Ok(())
}

fn validate_strategies(strategies: &Strategies) -> Result<(), ConfigError> {
    validate_segmentation(&strategies.segmentation)?;
    validate_padding(&strategies.padding)
}

fn validate_segmentation(segmentation: &SegmentationConfig) -> Result<(), ConfigError> {
    check_range(
        "strategies.segmentation.fragment_size",
        segmentation.fragment_size,
        limits::FRAGMENT_SIZE,
    )?;
    check_range(
        "strategies.segmentation.fragment_delay_ms",
        segmentation.fragment_delay_ms,
        limits::FRAGMENT_DELAY_MS,
    )
}

fn validate_padding(padding: &PaddingConfig) -> Result<(), ConfigError> {
    check_range(
        "strategies.padding.max_padding_bytes",
        padding.max_padding_bytes,
        limits::PADDING_MAX_BYTES,
    )?;
    check_range(
        "strategies.padding.max_overhead_percent",
        padding.max_overhead_percent,
        limits::PADDING_OVERHEAD_PERCENT,
    )?;
    if padding.enabled && (padding.max_padding_bytes == 0 || padding.max_overhead_percent == 0) {
        return Err(conflict(
            "strategies.padding",
            "padding is enabled but its byte or overhead budget is zero",
        ));
    }
    Ok(())
}

fn validate_diagnostics(diagnostics: &Diagnostics) -> Result<(), ConfigError> {
    check_range(
        "diagnostics.max_events",
        diagnostics.max_events,
        limits::MAX_EVENTS,
    )
}

/// Returns whether `name` resolves to an endpoint or an enabled transport.
fn resolve_preferred(
    name: &str,
    endpoints: &[Endpoint],
    transports: &Transports,
) -> Result<(), ConfigError> {
    let key = "selection.preferred";
    if name == "direct" {
        // The direct path is always registered; preferring it is valid.
        return Ok(());
    }
    let transport = match name {
        "webtunnel" => Some(transports.webtunnel.enabled),
        "arti" => Some(transports.arti.enabled),
        "snowflake" => Some(transports.snowflake.enabled),
        _ => None,
    };
    match transport {
        Some(true) => Ok(()),
        Some(false) => Err(conflict(
            key,
            "preferred refers to a transport that is disabled",
        )),
        None if endpoints.iter().any(|e| e.id == name) => Ok(()),
        None => Err(conflict(
            key,
            "preferred does not match an endpoint id or an enabled transport",
        )),
    }
}

fn validate_selection(
    selection: &Selection,
    endpoints: &[Endpoint],
    transports: &Transports,
) -> Result<(), ConfigError> {
    match (selection.mode, selection.preferred.as_deref()) {
        (SelectionMode::Auto, Some(_)) => {
            return Err(conflict(
                "selection.preferred",
                "preferred is only valid with mode `manual` or `prefer`",
            ));
        }
        (SelectionMode::Manual | SelectionMode::Prefer, None) => {
            return Err(ConfigError::new(
                ConfigErrorKind::MissingField,
                "preferred is required with mode `manual` or `prefer`",
            )
            .for_key("selection.preferred"));
        }
        _ => {}
    }
    if let Some(name) = selection.preferred.as_deref() {
        resolve_preferred(name, endpoints, transports)?;
    }
    if selection.mode == SelectionMode::Manual && selection.fallback_enabled {
        return Err(conflict(
            "selection.fallback_enabled",
            "mode `manual` pins one path; set fallback_enabled = false",
        ));
    }
    check_range(
        "selection.min_dwell_secs",
        selection.min_dwell_secs,
        limits::MIN_DWELL_SECS,
    )?;
    check_range(
        "selection.hysteresis_points",
        selection.hysteresis_points,
        limits::HYSTERESIS_POINTS,
    )?;
    check_range(
        "selection.max_fallback_attempts",
        selection.max_fallback_attempts,
        limits::FALLBACK_ATTEMPTS,
    )?;
    check_range(
        "selection.fallback_backoff_ms",
        selection.fallback_backoff_ms,
        limits::FALLBACK_BACKOFF_MS,
    )?;
    Ok(())
}
