//! Maps the parsed document onto the typed [`Config`] model.
//!
//! Order matters: `config_version` is checked first, so a file written for a
//! newer schema reports an unsupported version rather than a pile of unknown
//! fields. Every section is finished, which rejects leftover keys.

use std::net::IpAddr;

use piyazche_core::{LogFormat, LogLevel};

use crate::error::{ConfigError, ConfigErrorKind};
use crate::model::{
    ArtiConfig, ArtiPtTransportConfig, Config, Diagnostics, Endpoint, Health, Inbound, Logging,
    Outbound, PaddingConfig, Paths, SegmentationConfig, Selection, SelectionMode, Socks5,
    Strategies, ToggleConfig, TransportConfig, Transports, UnsupportedCombination, UploadPolicy,
    WebTunnelConfig, CONFIG_VERSION,
};
use crate::section::Section;
use crate::toml_subset::{Item, Table, Value};
use crate::validate::limits;

/// Port used when an endpoint omits `port` (HTTPS).
const DEFAULT_ENDPOINT_PORT: u16 = 443;

pub(crate) fn from_table(table: Table) -> Result<Config, ConfigError> {
    let mut root = Section::root(table);
    check_version(&mut root)?;
    let defaults = Config::default();

    let logging = logging(&mut root, &defaults)?;
    let health = health(&mut root, &defaults)?;
    let paths = paths(&mut root)?;
    let inbound = inbound(&mut root, &defaults)?;
    let outbound = outbound(&mut root, &defaults)?;
    let endpoints = endpoints(&mut root)?;
    let selection = selection(&mut root, &defaults)?;
    let transports = transports(&mut root)?;
    let (strategies, notices) = strategies(&mut root, &defaults)?;
    let diagnostics = diagnostics(&mut root, &defaults)?;

    root.finish()?;

    let config = Config {
        config_version: CONFIG_VERSION,
        logging,
        health,
        paths,
        inbound,
        outbound,
        endpoints,
        selection,
        transports,
        strategies,
        diagnostics,
        notices,
    };
    config.validate()?;
    Ok(config)
}

fn check_version(root: &mut Section) -> Result<(), ConfigError> {
    match root.take_item("config_version") {
        None => Err(ConfigError::new(
            ConfigErrorKind::MissingField,
            "config_version is required; add `config_version = 1` at the top of the file",
        )
        .for_key("config_version")),
        Some(Item::Value {
            value: Value::Int(version),
            line,
        }) => {
            if version == i64::from(CONFIG_VERSION) {
                Ok(())
            } else {
                Err(ConfigError::new(
                    ConfigErrorKind::UnsupportedVersion,
                    format!(
                        "unsupported config_version {version}; this build supports version {CONFIG_VERSION}"
                    ),
                )
                .for_key("config_version")
                .at_line(line))
            }
        }
        Some(Item::Value { line, .. }) => Err(ConfigError::new(
            ConfigErrorKind::InvalidValue,
            "invalid value: expected an integer",
        )
        .for_key("config_version")
        .at_line(line)),
        Some(_) => Err(ConfigError::new(
            ConfigErrorKind::InvalidValue,
            "invalid value: config_version must be a plain integer",
        )
        .for_key("config_version")),
    }
}

fn logging(root: &mut Section, defaults: &Config) -> Result<Logging, ConfigError> {
    let mut s = root
        .section("logging")?
        .unwrap_or_else(|| Section::empty("logging"));
    let level = s
        .choice(
            "level",
            &[
                ("error", LogLevel::Error),
                ("warn", LogLevel::Warn),
                ("info", LogLevel::Info),
                ("debug", LogLevel::Debug),
                ("trace", LogLevel::Trace),
            ],
        )?
        .unwrap_or(defaults.logging.level);
    let format = s
        .choice(
            "format",
            &[("text", LogFormat::Text), ("json", LogFormat::Json)],
        )?
        .unwrap_or(defaults.logging.format);
    s.finish()?;
    Ok(Logging { level, format })
}

fn health(root: &mut Section, defaults: &Config) -> Result<Health, ConfigError> {
    let d = &defaults.health;
    let mut s = root
        .section("health")?
        .unwrap_or_else(|| Section::empty("health"));
    let health = Health {
        connect_timeout_ms: s
            .ranged("connect_timeout_ms", limits::CONNECT_TIMEOUT_MS)?
            .unwrap_or(d.connect_timeout_ms),
        probe_interval_secs: s
            .ranged("probe_interval_secs", limits::PROBE_INTERVAL_SECS)?
            .unwrap_or(d.probe_interval_secs),
        max_concurrent_probes: s
            .ranged("max_concurrent_probes", limits::MAX_CONCURRENT_PROBES)?
            .unwrap_or(d.max_concurrent_probes),
        failure_threshold: s
            .ranged("failure_threshold", limits::FAILURE_THRESHOLD)?
            .unwrap_or(d.failure_threshold),
        cooldown_secs: s
            .ranged("cooldown_secs", limits::COOLDOWN_SECS)?
            .unwrap_or(d.cooldown_secs),
    };
    s.finish()?;
    Ok(health)
}

fn paths(root: &mut Section) -> Result<Paths, ConfigError> {
    let mut s = root
        .section("paths")?
        .unwrap_or_else(|| Section::empty("paths"));
    let state_dir = s.text("state_dir")?;
    s.finish()?;
    Ok(Paths { state_dir })
}

fn inbound(root: &mut Section, defaults: &Config) -> Result<Inbound, ConfigError> {
    let mut inb = root
        .section("inbound")?
        .unwrap_or_else(|| Section::empty("inbound"));
    let socks5 = {
        let d = &defaults.inbound.socks5;
        let mut s = inb
            .section("socks5")?
            .unwrap_or_else(|| Section::empty("inbound.socks5"));
        let enabled = s.flag("enabled")?.unwrap_or(d.enabled);
        let listen_addr = match s.text("listen_addr")? {
            None => d.listen_addr,
            // The rejected text is never echoed: only the key is named.
            Some(text) => text.parse::<IpAddr>().map_err(|_| {
                ConfigError::new(
                    ConfigErrorKind::InvalidValue,
                    "invalid value: expected an IP address literal",
                )
                .for_key("inbound.socks5.listen_addr")
            })?,
        };
        let value = Socks5 {
            enabled,
            listen_addr,
            port: s.ranged("port", limits::SOCKS5_PORT)?.unwrap_or(d.port),
            max_connections: s
                .ranged("max_connections", limits::SOCKS5_CONNECTIONS)?
                .unwrap_or(d.max_connections),
            handshake_timeout_ms: s
                .ranged("handshake_timeout_ms", limits::SOCKS5_HANDSHAKE_MS)?
                .unwrap_or(d.handshake_timeout_ms),
            idle_timeout_secs: s
                .ranged("idle_timeout_secs", limits::SOCKS5_IDLE_SECS)?
                .unwrap_or(d.idle_timeout_secs),
        };
        s.finish()?;
        value
    };
    inb.finish()?;
    Ok(Inbound { socks5 })
}

fn outbound(root: &mut Section, defaults: &Config) -> Result<Outbound, ConfigError> {
    let d = &defaults.outbound;
    let mut s = root
        .section("outbound")?
        .unwrap_or_else(|| Section::empty("outbound"));
    let connect_timeout_ms = s
        .ranged("connect_timeout_ms", limits::OUTBOUND_CONNECT_MS)?
        .unwrap_or(d.connect_timeout_ms);
    s.finish()?;
    Ok(Outbound { connect_timeout_ms })
}

fn endpoints(root: &mut Section) -> Result<Vec<Endpoint>, ConfigError> {
    let mut out = Vec::new();
    for mut s in root.array("endpoints")? {
        let endpoint = Endpoint {
            id: s.required_text("id")?,
            host: s.required_text("host")?,
            port: s
                .ranged("port", limits::ENDPOINT_PORT)?
                .unwrap_or(DEFAULT_ENDPOINT_PORT),
            tls: s.flag("tls")?.unwrap_or(true),
        };
        s.finish()?;
        out.push(endpoint);
    }
    Ok(out)
}

fn selection(root: &mut Section, defaults: &Config) -> Result<Selection, ConfigError> {
    let d = &defaults.selection;
    let mut s = root
        .section("selection")?
        .unwrap_or_else(|| Section::empty("selection"));
    let mode = s
        .choice(
            "mode",
            &[
                ("auto", SelectionMode::Auto),
                ("manual", SelectionMode::Manual),
                ("prefer", SelectionMode::Prefer),
            ],
        )?
        .unwrap_or(d.mode);
    let preferred = s.text("preferred")?;
    let fallback_enabled = s.flag("fallback_enabled")?.unwrap_or(d.fallback_enabled);
    let unsupported_combination = s
        .choice(
            "unsupported_combination",
            &[
                ("reject", UnsupportedCombination::Reject),
                ("degrade", UnsupportedCombination::Degrade),
            ],
        )?
        .unwrap_or(d.unsupported_combination);
    let min_dwell_secs = s
        .ranged("min_dwell_secs", limits::MIN_DWELL_SECS)?
        .unwrap_or(d.min_dwell_secs);
    let hysteresis_points = s
        .ranged("hysteresis_points", limits::HYSTERESIS_POINTS)?
        .unwrap_or(d.hysteresis_points);
    let max_fallback_attempts = s
        .ranged("max_fallback_attempts", limits::FALLBACK_ATTEMPTS)?
        .unwrap_or(d.max_fallback_attempts);
    let fallback_backoff_ms = s
        .ranged("fallback_backoff_ms", limits::FALLBACK_BACKOFF_MS)?
        .unwrap_or(d.fallback_backoff_ms);
    s.finish()?;
    Ok(Selection {
        mode,
        preferred,
        fallback_enabled,
        unsupported_combination,
        min_dwell_secs,
        hysteresis_points,
        max_fallback_attempts,
        fallback_backoff_ms,
    })
}

fn transports(root: &mut Section) -> Result<Transports, ConfigError> {
    let mut s = root
        .section("transports")?
        .unwrap_or_else(|| Section::empty("transports"));
    let webtunnel = webtunnel(&mut s)?;
    let arti = arti(&mut s)?;
    let snowflake = transport(&mut s, "snowflake")?;
    s.finish()?;
    Ok(Transports {
        webtunnel,
        arti,
        snowflake,
    })
}

/// `[transports.arti]`: the optional Arti Tor transport. Bridges are an
/// array of strings under `bridges`; pluggable transports are
/// `[[transports.arti.pt_transports]]` tables, mirroring Arti's own
/// managed/unmanaged transport configuration (ADR 0008 §6). Semantic
/// pairing rules (exactly one of `path`/`proxy_addr`, loopback-only
/// unmanaged listeners, no transports without bridges) live in
/// `validate_arti`.
fn arti(parent: &mut Section) -> Result<ArtiConfig, ConfigError> {
    let defaults = ArtiConfig::default();
    let mut s = parent
        .section("arti")?
        .unwrap_or_else(|| Section::empty("transports.arti"));
    let enabled = s.flag("enabled")?.unwrap_or(defaults.enabled);
    let state_dir = s.text("state_dir")?;
    let worker_threads = s
        .ranged("worker_threads", limits::ARTI_WORKER_THREADS)?
        .unwrap_or(defaults.worker_threads);
    let bridges = s.text_list("bridges")?.unwrap_or_default();
    let mut pt_transports = Vec::new();
    for mut t in s.array("pt_transports")? {
        let transport = ArtiPtTransportConfig {
            protocols: t.text_list("protocols")?.unwrap_or_default(),
            path: t.text("path")?,
            proxy_addr: t.text("proxy_addr")?,
            arguments: t.text_list("arguments")?.unwrap_or_default(),
            run_on_startup: t.flag("run_on_startup")?.unwrap_or(false),
        };
        t.finish()?;
        pt_transports.push(transport);
    }
    s.finish()?;
    Ok(ArtiConfig {
        enabled,
        state_dir,
        worker_threads,
        bridges,
        pt_transports,
    })
}

/// `[transports.webtunnel]`: the in-process bridge. No `executable` key
/// exists here; an unknown key is rejected by [`Section::finish`].
fn webtunnel(parent: &mut Section) -> Result<WebTunnelConfig, ConfigError> {
    let mut s = parent
        .section("webtunnel")?
        .unwrap_or_else(|| Section::empty("transports.webtunnel"));
    let enabled = s.flag("enabled")?.unwrap_or(false);
    let wss_url = s.text("wss_url")?;
    let ca_file = s.text("ca_file")?;
    s.finish()?;
    Ok(WebTunnelConfig {
        enabled,
        wss_url,
        ca_file,
    })
}

fn transport(parent: &mut Section, name: &str) -> Result<TransportConfig, ConfigError> {
    let mut s = parent
        .section(name)?
        .unwrap_or_else(|| Section::empty(&format!("transports.{name}")));
    let enabled = s.flag("enabled")?.unwrap_or(false);
    let executable = s.text("executable")?;
    s.finish()?;
    Ok(TransportConfig {
        enabled,
        executable,
    })
}

fn strategies(
    root: &mut Section,
    defaults: &Config,
) -> Result<(Strategies, Vec<String>), ConfigError> {
    let d = &defaults.strategies;
    let mut s = root
        .section("strategies")?
        .unwrap_or_else(|| Section::empty("strategies"));
    let mut notices = Vec::new();

    let sni = {
        let mut sni = s
            .section("sni")?
            .unwrap_or_else(|| Section::empty("strategies.sni"));
        let enabled = sni.flag("enabled")?.unwrap_or(false);
        sni.finish()?;
        ToggleConfig { enabled }
    };

    let segmentation = {
        let sd = &d.segmentation;
        let mut seg = s
            .section("segmentation")?
            .unwrap_or_else(|| Section::empty("strategies.segmentation"));
        let value = SegmentationConfig {
            enabled: seg.flag("enabled")?.unwrap_or(sd.enabled),
            fragment_size: seg
                .ranged("fragment_size", limits::FRAGMENT_SIZE)?
                .unwrap_or(sd.fragment_size),
            fragment_delay_ms: seg
                .ranged("fragment_delay_ms", limits::FRAGMENT_DELAY_MS)?
                .unwrap_or(sd.fragment_delay_ms),
        };
        // Phase 2 keys. They are still range-checked and ordered, so an older
        // file that was valid stays valid. They no longer change behaviour, and
        // the loader says so instead of ignoring them silently.
        let min: Option<u32> = seg.ranged("min_chunk_bytes", limits::CHUNK_BYTES)?;
        let max: Option<u32> = seg.ranged("max_chunk_bytes", limits::CHUNK_BYTES)?;
        if let (Some(min), Some(max)) = (min, max) {
            if min > max {
                return Err(ConfigError::new(
                    ConfigErrorKind::Conflict,
                    "min_chunk_bytes must not exceed max_chunk_bytes",
                )
                .for_key("strategies.segmentation.min_chunk_bytes"));
            }
        }
        for (key, present) in [
            ("min_chunk_bytes", min.is_some()),
            ("max_chunk_bytes", max.is_some()),
        ] {
            if present {
                notices.push(format!(
                    "strategies.segmentation.{key} is accepted but ignored in this build; use fragment_size and fragment_delay_ms"
                ));
            }
        }
        seg.finish()?;
        value
    };

    let padding = {
        let pd = &d.padding;
        let mut pad = s
            .section("padding")?
            .unwrap_or_else(|| Section::empty("strategies.padding"));
        let value = PaddingConfig {
            enabled: pad.flag("enabled")?.unwrap_or(pd.enabled),
            max_padding_bytes: pad
                .ranged("max_padding_bytes", limits::PADDING_MAX_BYTES)?
                .unwrap_or(pd.max_padding_bytes),
            max_overhead_percent: pad
                .ranged("max_overhead_percent", limits::PADDING_OVERHEAD_PERCENT)?
                .unwrap_or(pd.max_overhead_percent),
        };
        pad.finish()?;
        value
    };

    s.finish()?;
    Ok((
        Strategies {
            sni,
            segmentation,
            padding,
        },
        notices,
    ))
}

fn diagnostics(root: &mut Section, defaults: &Config) -> Result<Diagnostics, ConfigError> {
    let d = &defaults.diagnostics;
    let mut s = root
        .section("diagnostics")?
        .unwrap_or_else(|| Section::empty("diagnostics"));
    let max_events = s
        .ranged("max_events", limits::MAX_EVENTS)?
        .unwrap_or(d.max_events);
    let upload = s
        .choice("upload", &[("never", UploadPolicy::Never)])?
        .unwrap_or(d.upload);
    s.finish()?;
    Ok(Diagnostics { max_events, upload })
}
