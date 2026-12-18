//! Command implementations.
//!
//! Ordering rule: configuration is loaded and validated before anything else
//! happens. No command opens a socket, spawns a process, or reads a transport
//! executable in this build.

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use piyazche_config::{Config, ConfigError};
use piyazche_core::{
    ErrorCategory, LogFormat, LogLevel, ModuleId, ModuleKind, ModuleState, EXIT_SUCCESS,
};
use piyazche_diagnostics::{
    now_rfc3339_utc, ConfigStatus, ConfigSummary, DiagnosticReport, EventSink, Json, ModuleSummary,
    Platform, SelectionSummary,
};
use piyazche_net::coordination::{
    Coordination, CoordinationSettings, ExecutionPlan, FallbackRule, Issue, IssueKind,
    SelectionMode, StrategyRequest, StrategyState, Subject, UnsupportedPolicy,
};
use piyazche_net::health::{
    self, EndpointTarget, HealthSettings, ListenerCheck, SystemProbeRunner,
};
use piyazche_net::inbound::{ServerConfig, Socks5Server};
use piyazche_net::outbound::{ConnectionObserver, OutboundEngine, RetryPolicy, WebTunnelSettings};
use piyazche_net::paths::PathId;
use piyazche_net::selection::{PathRuntime, PathRuntimeConfig, SelectionPolicy, SystemClock};
use piyazche_net::strategy::segmentation::SegmentationSettings;
use piyazche_net::{EndReason, Event, Shutdown, StrategyId};

use crate::args::{Command, Invocation, OutputFormat};

/// Capacity of the in-process event buffer used before configuration loads.
const DEFAULT_EVENT_CAPACITY: usize = 256;

/// Limitations that every report and status output states explicitly.
pub(crate) const LIMITATIONS: &[&str] = &[
    "This build: local SOCKS5 listener (CONNECT, no authentication, loopback only) with direct TCP outbound.",
    "Direct TCP is not circumvention. Path selection runs under `run` with manual, prefer, and auto policies; `status` shows a dry-run decision.",
    "WebTunnel is an in-process WebSocket-over-TLS bridge selected with selection.preferred = \"webtunnel\"; it signals the destination in the Upgrade Host header and is not the external WebTunnel executable adapter.",
    "The dedicated Snowflake transport (transports.snowflake) is not implemented; enabling it is refused, never simulated. Snowflake over Tor is available only in arti-transport builds through a user-provided snowflake-client pluggable transport under transports.arti.",
    "Tor (Arti) is optional (`--features arti-transport`) and off by default; it is never enabled implicitly, and the in-process WebTunnel bridge is not supplied to Arti as a Tor bridge. Arti bridges and pluggable transports are configured separately under transports.arti and need a user-provided PT binary or listener.",
    "SNI rewriting and padding are not implemented; segmentation is application-level write splitting, not TCP segmentation, and does not guarantee bypass.",
    "Health probes run only under `run`, bounded by health.connect_timeout_ms; `check` bind-tests the local listener only and never probes.",
    "Adaptive fallback happens only before application data flows; there is no mid-stream path migration once a relay starts.",
    "Only Linux x86_64 is a verified target; Linux aarch64 and Termux are not verified.",
    "Diagnostics stay local; nothing is uploaded.",
];

/// Shown once the listener is up: how to stop it.
const STOP_HINT: &str = "stop: close standard input (Ctrl-D in a terminal) for a graceful shutdown; Ctrl-C ends the process immediately without draining connections";

/// Result of loading configuration.
struct Loaded {
    source: String,
    result: Result<Config, ConfigError>,
}

fn source_name(path: Option<&Path>) -> String {
    match path {
        None => "defaults".to_string(),
        Some(path) => path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "<unnamed>".to_string()),
    }
}

fn load(path: Option<&Path>) -> Loaded {
    let result = match path {
        None => Ok(Config::default()),
        Some(path) => Config::load(path),
    };
    Loaded {
        source: source_name(path),
        result,
    }
}

fn config_summary(loaded: &Loaded) -> ConfigSummary {
    match &loaded.result {
        Ok(config) => ConfigSummary {
            source: loaded.source.clone(),
            status: ConfigStatus::Valid,
            config_version: Some(config.config_version),
        },
        Err(error) => ConfigSummary {
            source: loaded.source.clone(),
            status: ConfigStatus::Invalid {
                kind: error.kind().as_str().to_string(),
                key: error.key().map(str::to_string),
                line: error.line(),
                message: error.message().to_string(),
            },
            config_version: None,
        },
    }
}

fn error_json(error: &ConfigError) -> Json {
    Json::object([
        ("kind", Json::Str(error.kind().as_str().into())),
        (
            "key",
            error.key().map_or(Json::Null, |k| Json::Str(k.into())),
        ),
        (
            "line",
            error.line().map_or(Json::Null, |n| {
                Json::Int(i64::try_from(n).unwrap_or(i64::MAX))
            }),
        ),
        ("message", Json::Str(error.to_string())),
    ])
}

/// Whether the configured `enabled` flag of a module is set.
fn module_enabled(config: &Config, id: ModuleId) -> bool {
    match id {
        ModuleId::WebTunnel => config.transports.webtunnel.enabled,
        ModuleId::Arti => config.transports.arti.enabled,
        ModuleId::Snowflake => config.transports.snowflake.enabled,
        ModuleId::Sni => config.strategies.sni.enabled,
        ModuleId::Segmentation => config.strategies.segmentation.enabled,
        ModuleId::Padding => config.strategies.padding.enabled,
    }
}

/// Module listing for a loaded configuration. When the configuration is
/// invalid, `diagnostics` uses the defaults so the build can still be described.
fn module_summaries(config: &Config) -> Vec<ModuleSummary> {
    ModuleId::ALL
        .iter()
        .map(|&id| {
            let enabled = module_enabled(config, id);
            ModuleSummary {
                name: id.name().to_string(),
                kind: match id.kind() {
                    ModuleKind::Transport => "transport",
                    ModuleKind::Strategy => "strategy",
                }
                .to_string(),
                config_path: id.config_path().to_string(),
                enabled,
                state: ModuleState::for_module(id, enabled).as_str().to_string(),
            }
        })
        .collect()
}

fn selection_summary(config: &Config) -> SelectionSummary {
    SelectionSummary {
        mode: config.selection.mode.as_str().to_string(),
        preferred: config.selection.preferred.clone(),
        fallback_enabled: config.selection.fallback_enabled,
        unsupported_combination: config
            .selection
            .unsupported_combination
            .as_str()
            .to_string(),
    }
}

/// Maps validated configuration to the networking-side selection policy.
/// Endpoint ids resolve to the direct path: an endpoint is a directly
/// configured destination, reached over direct TCP.
fn selection_policy(config: &Config) -> SelectionPolicy {
    let mode = match config.selection.mode {
        piyazche_config::SelectionMode::Auto => SelectionMode::Auto,
        piyazche_config::SelectionMode::Manual => SelectionMode::Manual,
        piyazche_config::SelectionMode::Prefer => SelectionMode::Prefer,
    };
    let preferred = config.selection.preferred.as_deref().and_then(|name| {
        if name == "direct" {
            Some(PathId::Direct)
        } else if name == "webtunnel" {
            Some(PathId::WebTunnel)
        } else if name == "arti" {
            Some(PathId::Arti)
        } else if config.endpoints.iter().any(|endpoint| endpoint.id == name) {
            Some(PathId::Direct)
        } else {
            None
        }
    });
    SelectionPolicy {
        mode,
        preferred,
        min_dwell: Duration::from_secs(u64::from(config.selection.min_dwell_secs)),
        hysteresis_points: i32::try_from(config.selection.hysteresis_points).unwrap_or(i32::MAX),
        fallback: FallbackRule {
            enabled: config.selection.fallback_enabled,
            max_attempts: config.selection.max_fallback_attempts,
            backoff: Duration::from_millis(u64::from(config.selection.fallback_backoff_ms)),
        },
    }
}

/// Maps `[health]` to the health engine's settings.
fn health_settings(config: &Config) -> HealthSettings {
    HealthSettings {
        connect_timeout_ms: config.health.connect_timeout_ms,
        probe_interval_secs: config.health.probe_interval_secs,
        max_concurrent_probes: config.health.max_concurrent_probes,
        failure_threshold: config.health.failure_threshold,
        cooldown_secs: config.health.cooldown_secs,
    }
}

/// Configured endpoints as probe targets. Hosts stay inside the probe
/// runner; they never appear in diagnostics.
fn endpoint_targets(config: &Config) -> Vec<EndpointTarget> {
    config
        .endpoints
        .iter()
        .map(|endpoint| EndpointTarget {
            id: endpoint.id.clone(),
            host: endpoint.host.clone(),
            port: endpoint.port,
            tls: endpoint.tls,
        })
        .collect()
}

/// Enabled transports beyond direct TCP, for the `outbound` status
/// summaries. Arti appears only in `arti-transport` builds; in other
/// builds an enabled Arti transport is refused by the plan and shown as
/// not-implemented in the module list, never as an available outbound.
fn outbound_extra_names(config: &Config) -> Vec<&'static str> {
    let mut names = Vec::new();
    if config.transports.webtunnel.enabled {
        names.push("webtunnel");
    }
    #[cfg(feature = "arti-transport")]
    if config.transports.arti.enabled {
        names.push("Tor (Arti)");
    }
    names
}

/// Human-readable `outbound:` status line. With only direct TCP enabled
/// this keeps the long-standing exact wording.
fn outbound_line(config: &Config) -> String {
    let extra = outbound_extra_names(config);
    if extra.is_empty() {
        "outbound: direct TCP only (inbound SOCKS5 traffic is forwarded to its destination)"
            .to_string()
    } else {
        let mut names = vec!["direct TCP"];
        names.extend(extra);
        format!(
            "outbound: {} (inbound SOCKS5 traffic is forwarded to its destination)",
            names.join(" + ")
        )
    }
}

/// Machine-readable `outbound` status value (`direct_tcp` when only
/// direct TCP is enabled, matching long-standing output).
fn outbound_json_name(config: &Config) -> String {
    let mut names = vec!["direct_tcp"];
    if config.transports.webtunnel.enabled {
        names.push("webtunnel");
    }
    #[cfg(feature = "arti-transport")]
    if config.transports.arti.enabled {
        names.push("arti");
    }
    names.join("+")
}

/// A selection decision computed without sockets or probes, for `status`
/// and `check` output. Uses the same rules `run` applies at runtime.
fn dry_run_decision(config: &Config) -> String {
    match PathRuntime::new(PathRuntimeConfig {
        webtunnel_enabled: config.transports.webtunnel.enabled,
        arti_enabled: config.transports.arti.enabled,
        endpoints: endpoint_targets(config),
        policy: selection_policy(config),
        health: health_settings(config),
        segmentation: None,
        runner: None,
        clock: Arc::new(SystemClock),
    }) {
        Ok(runtime) => runtime.explain(),
        Err(_) => "path registry could not be built".to_string(),
    }
}

/// Builds the coordination plan from configuration. This is the single place
/// where enabled modules are turned into requests, so `check`, `status`, and
/// `run` always agree.
fn build_plan(config: &Config) -> Result<ExecutionPlan, Vec<Issue>> {
    let settings = coordination_settings(config)?;
    ExecutionPlan::build(&settings)
}

/// Converts validated configuration into coordination requests. Out-of-range
/// values are refused here as `InvalidParameters`, even though the config
/// loader has already checked them.
fn coordination_settings(config: &Config) -> Result<CoordinationSettings, Vec<Issue>> {
    let mut strategies = Vec::new();
    let mut invalid = Vec::new();

    if config.strategies.sni.enabled {
        strategies.push(StrategyRequest::Sni);
    }
    if config.strategies.segmentation.enabled {
        let seg = &config.strategies.segmentation;
        match SegmentationSettings::new(seg.fragment_size, seg.fragment_delay_ms) {
            Ok(settings) => strategies.push(StrategyRequest::Segmentation(settings)),
            Err(_) => invalid.push(piyazche_net::coordination::invalid_parameters(
                StrategyId::Segmentation,
            )),
        }
    }
    if config.strategies.padding.enabled {
        strategies.push(StrategyRequest::Padding);
    }
    if !invalid.is_empty() {
        return Err(invalid);
    }

    let mut transports = Vec::new();
    if config.transports.webtunnel.enabled {
        transports.push("transports.webtunnel");
    }
    if config.transports.snowflake.enabled {
        transports.push("transports.snowflake");
    }
    if config.transports.arti.enabled {
        transports.push("transports.arti");
    }

    let policy = match config.selection.unsupported_combination {
        piyazche_config::UnsupportedCombination::Reject => UnsupportedPolicy::Reject,
        piyazche_config::UnsupportedCombination::Degrade => UnsupportedPolicy::Degrade,
    };
    let mode = match config.selection.mode {
        piyazche_config::SelectionMode::Auto => SelectionMode::Auto,
        piyazche_config::SelectionMode::Manual => SelectionMode::Manual,
        piyazche_config::SelectionMode::Prefer => SelectionMode::Prefer,
    };
    Ok(CoordinationSettings {
        enabled_transports: transports,
        preferred: config.selection.preferred.clone(),
        strategies,
        policy,
        mode,
        fallback: FallbackRule {
            enabled: config.selection.fallback_enabled,
            max_attempts: config.selection.max_fallback_attempts,
            backoff: Duration::from_millis(u64::from(config.selection.fallback_backoff_ms)),
        },
    })
}

/// Human-readable lines describing the coordination result: the transport,
/// each strategy's state, and every unsupported feature. Used by `status` and
/// `check` so the two never disagree.
fn coordination_lines(plan: &Result<ExecutionPlan, Vec<Issue>>) -> Vec<String> {
    let mut lines = Vec::new();
    match plan {
        Ok(plan) => {
            lines.push(format!(
                "coordination: plan ready (transport {}, policy {}, fallback {})",
                plan.transport().name(),
                plan.policy().as_str(),
                plan.fallback().describe()
            ));
            for id in StrategyId::ORDER {
                let state = match plan.state_of(id) {
                    StrategyState::Applied => "applied".to_string(),
                    StrategyState::Dropped(issue) => format!("dropped ({})", issue.reason),
                    StrategyState::NotRequested => "disabled".to_string(),
                };
                lines.push(format!("strategy {}: {state}", id.name()));
            }
        }
        Err(issues) => {
            lines.push("coordination: refused (nothing will start)".to_string());
            for issue in issues {
                lines.push(format!("  refused: {}", issue_text(issue)));
            }
        }
    }
    lines
}

/// Text describing one planning problem, for output.
fn issue_text(issue: &Issue) -> String {
    let subject = match issue.subject {
        Subject::Transport(path) => path.to_string(),
        Subject::Strategy(id) => id.config_path().to_string(),
        Subject::Path(path) => path.to_string(),
    };
    format!("{subject} [{}]: {}", issue.kind.as_str(), issue.reason)
}

fn platform() -> Platform {
    let prefix = std::env::var("PREFIX").ok();
    Platform::current(prefix.as_deref())
}

fn write_line<W: Write>(w: &mut W, line: &str) {
    // A closed stdout must not change the exit status of a command.
    let _ = writeln!(w, "{line}");
}

/// Runs one invocation and returns its exit code.
pub(crate) fn execute<I: Read + Send + 'static, O: Write, E: Write>(
    invocation: &Invocation,
    input: I,
    out: &mut O,
    err: &mut E,
) -> u8 {
    let mut sink = EventSink::new(
        piyazche_diagnostics::new_run_id(),
        LogLevel::Info,
        LogFormat::Text,
        err,
        DEFAULT_EVENT_CAPACITY,
    );
    sink.emit(
        LogLevel::Debug,
        "command.started",
        &[("command", invocation.command.name())],
    );

    let loaded = load(invocation.config.as_deref());
    apply_loaded_config(&loaded, &mut sink);

    let code = match invocation.command {
        Command::ConfigValidate => config_validate(invocation, &loaded, out, &mut sink),
        Command::Status => status(invocation, &loaded, out, &mut sink),
        Command::Check => check(invocation, &loaded, out, &mut sink),
        Command::Run => run(&loaded, input, out, &mut sink),
        Command::Diagnostics => diagnostics(invocation, &loaded, out, &mut sink),
    };

    sink.emit(
        LogLevel::Debug,
        "command.finished",
        &[
            ("command", invocation.command.name()),
            ("exit_code", &code.to_string()),
        ],
    );
    code
}

/// Applies a loaded configuration to the event sink: level, format, and the
/// retention limit. Also reports a failed load. Used by every command, so the
/// limit a user sets is the limit that applies.
fn apply_loaded_config<E: Write>(loaded: &Loaded, sink: &mut EventSink<E>) {
    match &loaded.result {
        Ok(config) => {
            sink.set_policy(config.logging.level, config.logging.format);
            // The configured retention limit, not the built-in default.
            sink.set_capacity(usize::try_from(config.diagnostics.max_events).unwrap_or(usize::MAX));
            sink.emit(
                LogLevel::Debug,
                "config.loaded",
                &[
                    ("source", &loaded.source),
                    ("config_version", &config.config_version.to_string()),
                ],
            );
        }
        Err(error) => {
            let line = error.line().map(|n| n.to_string());
            let mut fields: Vec<(&str, &str)> =
                vec![("source", &loaded.source), ("kind", error.kind().as_str())];
            if let Some(key) = error.key() {
                fields.push(("config_key", key));
            }
            if let Some(line) = line.as_deref() {
                fields.push(("line", line));
            }
            sink.emit(LogLevel::Error, "config.invalid", &fields);
        }
    }
}

fn config_error_code(error: &ConfigError) -> u8 {
    debug_assert_eq!(error.category(), ErrorCategory::Config);
    error.category().exit_code()
}

fn config_validate<O: Write, E: Write>(
    invocation: &Invocation,
    loaded: &Loaded,
    out: &mut O,
    sink: &mut EventSink<E>,
) -> u8 {
    match (&loaded.result, invocation.format) {
        (Ok(config), OutputFormat::Text) => {
            write_line(
                out,
                &format!(
                    "configuration valid: {} (config_version {})",
                    loaded.source, config.config_version
                ),
            );
            EXIT_SUCCESS
        }
        (Ok(config), OutputFormat::Json) => {
            write_line(
                out,
                &Json::object([
                    ("status", Json::Str("valid".into())),
                    ("source", Json::Str(loaded.source.clone())),
                    (
                        "config_version",
                        Json::Int(i64::from(config.config_version)),
                    ),
                ])
                .render(),
            );
            EXIT_SUCCESS
        }
        (Err(error), format) => {
            match format {
                OutputFormat::Text => {
                    write_line(
                        sink.writer(),
                        &format!("configuration invalid ({}): {error}", loaded.source),
                    );
                }
                OutputFormat::Json => write_line(
                    out,
                    &Json::object([
                        ("status", Json::Str("invalid".into())),
                        ("source", Json::Str(loaded.source.clone())),
                        ("error", error_json(error)),
                    ])
                    .render(),
                ),
            }
            config_error_code(error)
        }
    }
}

/// Reports an invalid configuration on stderr for commands with no JSON form.
fn reject_invalid<E: Write>(loaded: &Loaded, error: &ConfigError, sink: &mut EventSink<E>) -> u8 {
    write_line(
        sink.writer(),
        &format!(
            "piyazche: invalid configuration ({}): {error}",
            loaded.source
        ),
    );
    config_error_code(error)
}

fn status<O: Write, E: Write>(
    invocation: &Invocation,
    loaded: &Loaded,
    out: &mut O,
    sink: &mut EventSink<E>,
) -> u8 {
    let config = match &loaded.result {
        Ok(config) => config,
        Err(error) => return reject_invalid(loaded, error, sink),
    };
    let platform = platform();
    let modules = module_summaries(config);
    let selection = selection_summary(config);

    match invocation.format {
        OutputFormat::Text => {
            write_line(out, &format!("piyazche {}", env!("CARGO_PKG_VERSION")));
            write_line(
                out,
                &format!(
                    "config: valid ({}, config_version {})",
                    loaded.source, config.config_version
                ),
            );
            write_line(out, &format!("platform: {}/{}", platform.os, platform.arch));
            write_line(
                out,
                &format!(
                    "selection: mode={} fallback={} unsupported_combination={}",
                    selection.mode,
                    if selection.fallback_enabled {
                        "enabled"
                    } else {
                        "disabled"
                    },
                    selection.unsupported_combination
                ),
            );
            write_line(
                out,
                &format!("selection decision: {}", dry_run_decision(config)),
            );
            write_line(
                out,
                &format!("endpoints configured: {}", config.endpoints.len()),
            );
            write_line(out, "modules:");
            for module in &modules {
                write_line(
                    out,
                    &format!(
                        "  {} ({}): {}",
                        module.config_path, module.kind, module.state
                    ),
                );
            }
            let plan = build_plan(config);
            for line in coordination_lines(&plan) {
                write_line(out, &line);
            }
            write_line(out, &inbound_summary_text(config));
            write_line(out, &outbound_line(config));
            write_line(
                out,
                "active connections: not applicable (status does not run the listener; `run` reports peak_active when it stops)",
            );
            write_line(
                out,
                "runtime: `run` starts the listener only when inbound.socks5.enabled = true; status binds nothing",
            );
        }
        OutputFormat::Json => {
            let json = Json::object([
                (
                    "piyazche_version",
                    Json::Str(env!("CARGO_PKG_VERSION").into()),
                ),
                ("config_status", Json::Str("valid".into())),
                ("source", Json::Str(loaded.source.clone())),
                (
                    "platform",
                    Json::Str(format!("{}/{}", platform.os, platform.arch)),
                ),
                (
                    "selection",
                    Json::object([
                        ("mode", Json::Str(selection.mode)),
                        ("fallback_enabled", Json::Bool(selection.fallback_enabled)),
                        (
                            "unsupported_combination",
                            Json::Str(selection.unsupported_combination),
                        ),
                        ("decision", Json::Str(dry_run_decision(config))),
                    ]),
                ),
                (
                    "endpoints_configured",
                    Json::Int(i64::try_from(config.endpoints.len()).unwrap_or(i64::MAX)),
                ),
                (
                    "modules",
                    Json::Array(modules.iter().map(module_json).collect()),
                ),
                ("inbound_socks5", socks5_json(config)),
                ("outbound", Json::Str(outbound_json_name(config))),
                ("coordination", coordination_json(&build_plan(config))),
            ]);
            write_line(out, &json.render());
        }
    }
    EXIT_SUCCESS
}

/// JSON for the coordination result. Mirrors [`coordination_lines`].
fn coordination_json(plan: &Result<ExecutionPlan, Vec<Issue>>) -> Json {
    match plan {
        Ok(plan) => Json::object([
            ("status", Json::Str("ready".into())),
            ("transport", Json::Str(plan.transport().name().into())),
            ("policy", Json::Str(plan.policy().as_str().into())),
            ("fallback", Json::Str(plan.fallback().describe())),
            (
                "applied",
                Json::Array(
                    plan.applied()
                        .iter()
                        .map(|id| Json::Str(id.name().into()))
                        .collect(),
                ),
            ),
            (
                "dropped",
                Json::Array(
                    plan.dropped()
                        .iter()
                        .map(|i| Json::Str(issue_text(i)))
                        .collect(),
                ),
            ),
        ]),
        Err(issues) => Json::object([
            ("status", Json::Str("refused".into())),
            (
                "issues",
                Json::Array(issues.iter().map(|i| Json::Str(issue_text(i))).collect()),
            ),
        ]),
    }
}

fn module_json(module: &ModuleSummary) -> Json {
    Json::object([
        ("name", Json::Str(module.name.clone())),
        ("kind", Json::Str(module.kind.clone())),
        ("config_path", Json::Str(module.config_path.clone())),
        ("enabled", Json::Bool(module.enabled)),
        ("state", Json::Str(module.state.clone())),
    ])
}

fn socks5_json(config: &Config) -> Json {
    let s = &config.inbound.socks5;
    Json::object([
        ("enabled", Json::Bool(s.enabled)),
        ("listen_addr", Json::Str(s.listen_addr.to_string())),
        ("port", Json::Int(i64::from(s.port))),
    ])
}

fn inbound_summary_text(config: &Config) -> String {
    let s = &config.inbound.socks5;
    if s.enabled {
        format!(
            "inbound.socks5: enabled on {} (max_connections {})",
            SocketAddr::new(s.listen_addr, s.port),
            s.max_connections
        )
    } else {
        "inbound.socks5: disabled (no listener; `run` will not start one)".to_string()
    }
}

fn check<O: Write, E: Write>(
    invocation: &Invocation,
    loaded: &Loaded,
    out: &mut O,
    sink: &mut EventSink<E>,
) -> u8 {
    let config = match &loaded.result {
        Ok(config) => config,
        Err(error) => return reject_invalid(loaded, error, sink),
    };
    let platform = platform();
    let plan = build_plan(config);
    let blocked: Vec<String> = match &plan {
        Ok(_) => Vec::new(),
        Err(issues) => issues.iter().map(issue_text).collect(),
    };
    let socks5 = &config.inbound.socks5;

    // Only the listener bind is tested, and only when it is enabled and nothing
    // blocks `run`. Nothing is started and no external host is contacted.
    let listener = if socks5.enabled && plan.is_ok() {
        Some(health::check_listener(SocketAddr::new(
            socks5.listen_addr,
            socks5.port,
        )))
    } else {
        None
    };

    // A degraded plan is still a success, but the result says what was dropped.
    let dropped_note = match &plan {
        Ok(plan) => match dropped_strategy_count(plan) {
            0 => String::new(),
            n => format!("; {n} strategy(ies) dropped under the degrade policy"),
        },
        Err(_) => String::new(),
    };
    let (exit, result_key, result) = if let Err(issues) = &plan {
        let category = refusal_category(issues);
        let key = match category {
            ErrorCategory::Config => "invalid_configuration",
            _ => "not_implemented",
        };
        let detail = match category {
            ErrorCategory::Config => format!(
                "invalid configuration; the coordinator refused the plan: {}",
                blocked.join(", ")
            ),
            _ => format!(
                "not implemented ({} enabled module(s) cannot run in this build: {})",
                blocked.len(),
                blocked.join(", ")
            ),
        };
        (category.exit_code(), key, detail)
    } else {
        match &listener {
            Some(ListenerCheck::BindFailed { addr, kind }) => (
                ErrorCategory::Unavailable.exit_code(),
                "unavailable",
                format!("listener cannot bind {addr}: {kind}"),
            ),
            Some(ListenerCheck::Available { addr }) => (
                EXIT_SUCCESS,
                "ok",
                format!(
                    "ok (configuration valid; listener {addr} can bind; no connections were made{dropped_note})"
                ),
            ),
            None => (
                EXIT_SUCCESS,
                "ok",
                format!("ok (configuration valid; no runtime checks were performed{dropped_note})"),
            ),
        }
    };

    let listener_text = match &listener {
        Some(ListenerCheck::Available { addr }) => format!("bind ok ({addr})"),
        Some(ListenerCheck::BindFailed { addr, kind }) => format!("bind failed ({addr}: {kind})"),
        None if socks5.enabled => "not checked (blocked by an enabled module)".to_string(),
        None => "not checked (disabled)".to_string(),
    };

    match invocation.format {
        OutputFormat::Text => {
            write_line(out, &format!("configuration: ok ({})", loaded.source));
            write_line(out, &format!("platform: {}/{}", platform.os, platform.arch));
            for module in module_summaries(config) {
                write_line(
                    out,
                    &format!("module {}: {}", module.config_path, module.state),
                );
            }
            for line in coordination_lines(&plan) {
                write_line(out, &line);
            }
            write_line(out, &format!("inbound.socks5 listener: {listener_text}"));
            write_line(
                out,
                "endpoint connectivity checks: not run by check; health probes run under `run`, and this command makes no external requests",
            );
            write_line(out, &format!("result: {result}"));
        }
        OutputFormat::Json => {
            let json = Json::object([
                ("config_status", Json::Str("valid".into())),
                (
                    "platform",
                    Json::Str(format!("{}/{}", platform.os, platform.arch)),
                ),
                (
                    "enabled_unimplemented_modules",
                    Json::Array(blocked.iter().map(|b| Json::Str(b.clone())).collect()),
                ),
                ("coordination", coordination_json(&plan)),
                ("inbound_socks5_listener", Json::Str(listener_text)),
                ("endpoint_checks", Json::Str("not_implemented".into())),
                ("result", Json::Str(result_key.into())),
            ]);
            write_line(out, &json.render());
        }
    }

    if result_key == "not_implemented" {
        sink.emit(
            LogLevel::Warn,
            "command.not_implemented",
            &[("command", "check"), ("modules", &blocked.join(","))],
        );
    }
    exit
}

/// `run`: start the SOCKS5 listener if enabled, otherwise explain why nothing starts.
fn run<I: Read + Send + 'static, O: Write, E: Write>(
    loaded: &Loaded,
    input: I,
    out: &mut O,
    sink: &mut EventSink<E>,
) -> u8 {
    let config = match &loaded.result {
        Ok(config) => config,
        Err(error) => return reject_invalid(loaded, error, sink),
    };

    // The plan is built before anything starts. A refused plan binds nothing.
    let plan = match build_plan(config) {
        Ok(plan) => plan,
        Err(issues) => {
            emit_plan_issues(&issues, sink);
            for issue in &issues {
                write_line(
                    sink.writer(),
                    &format!("run: refused: {}", issue_text(issue)),
                );
            }
            write_line(
                sink.writer(),
                "run: nothing was started (coordination refused the plan)",
            );
            return refusal_category(&issues).exit_code();
        }
    };

    if !config.inbound.socks5.enabled {
        write_line(
            sink.writer(),
            "run: no inbound service is enabled (set inbound.socks5.enabled = true to start the local SOCKS5 listener); nothing was started",
        );
        sink.emit(LogLevel::Info, "run.no_inbound_service", &[]);
        return ErrorCategory::Unavailable.exit_code();
    }

    emit_plan(&plan, sink);
    serve_socks5(config, &plan, input, out, sink)
}

/// Emits the plan decision: one `coordination.plan.created` event, and one
/// strategy event per requested strategy. Nothing here names a destination.
fn emit_plan<E: Write>(plan: &ExecutionPlan, sink: &mut EventSink<E>) {
    sink.emit(
        LogLevel::Info,
        "coordination.plan.created",
        &[
            ("transport", plan.transport().name()),
            ("policy", plan.policy().as_str()),
            ("applied", &plan.applied().len().to_string()),
            ("dropped", &dropped_strategy_count(plan).to_string()),
            ("fallback", &plan.fallback().describe()),
        ],
    );
    for &id in plan.requested() {
        match plan.state_of(id) {
            StrategyState::Applied => sink.emit(
                LogLevel::Info,
                "strategy.enabled",
                &[("strategy", id.name())],
            ),
            StrategyState::Dropped(issue) => {
                sink.emit(
                    LogLevel::Warn,
                    "strategy.unsupported",
                    &[("strategy", id.name()), ("reason", issue.reason)],
                );
                // Only a strategy that was dropped because of a conflict gets a
                // conflict event. A conflict that is listed for context against
                // an unsupported strategy is not a cause of anything.
                if issue.kind == IssueKind::Conflict {
                    sink.emit(
                        LogLevel::Warn,
                        "coordination.conflict.detected",
                        &[("reason", issue.reason)],
                    );
                }
            }
            StrategyState::NotRequested => {}
        }
    }
}

/// Number of distinct strategies that were dropped. A conflict and an
/// unsupported drop can name the same strategy, so issues are not counted.
fn dropped_strategy_count(plan: &ExecutionPlan) -> usize {
    let mut ids: Vec<StrategyId> = plan
        .dropped()
        .iter()
        .filter_map(|issue| match issue.subject {
            Subject::Strategy(id) => Some(id),
            Subject::Transport(_) | Subject::Path(_) => None,
        })
        .collect();
    ids.sort();
    ids.dedup();
    ids.len()
}

/// The exit category for a refused plan. Invalid parameters are a configuration
/// problem. Anything else is a feature this build cannot run.
/// Maps validated `[transports.arti]` pluggable-transport entries onto
/// net-crate settings. Configuration validation has already enforced the
/// managed/unmanaged pairing and the loopback rule, so failures here are
/// unreachable in practice; they are still funnelled into a sanitized
/// configuration error by the caller — never a panic, never an echoed
/// configured value.
#[cfg(feature = "arti-transport")]
fn map_arti_pt_transports(
    transports: &[piyazche_config::ArtiPtTransportConfig],
) -> Result<Vec<piyazche_net::outbound::ArtiPtTransport>, ()> {
    let mut mapped = Vec::with_capacity(transports.len());
    for transport in transports {
        let protocols = transport.protocols.clone();
        let mapped_transport = match (&transport.path, &transport.proxy_addr) {
            (Some(path), None) => piyazche_net::outbound::ArtiPtTransport::managed(
                protocols,
                std::path::PathBuf::from(path),
                transport.arguments.clone(),
                transport.run_on_startup,
            ),
            (None, Some(proxy_addr)) => {
                let addr: SocketAddr = proxy_addr.parse().map_err(|_| ())?;
                if !addr.ip().is_loopback() {
                    return Err(());
                }
                piyazche_net::outbound::ArtiPtTransport::unmanaged(protocols, addr)
            }
            (Some(_), Some(_)) | (None, None) => return Err(()),
        };
        mapped.push(mapped_transport);
    }
    Ok(mapped)
}

fn refusal_category(issues: &[Issue]) -> ErrorCategory {
    if issues
        .iter()
        .any(|issue| issue.kind == IssueKind::InvalidParameters)
    {
        ErrorCategory::Config
    } else {
        ErrorCategory::NotImplemented
    }
}

/// Emits the events for a refused plan.
fn emit_plan_issues<E: Write>(issues: &[Issue], sink: &mut EventSink<E>) {
    for issue in issues {
        match issue.kind {
            IssueKind::Conflict => sink.emit(
                LogLevel::Warn,
                "coordination.conflict.detected",
                &[("reason", issue.reason)],
            ),
            IssueKind::Unsupported | IssueKind::InvalidParameters => {
                let strategy = match issue.subject {
                    Subject::Strategy(id) => id.name(),
                    Subject::Transport(_) => "transport",
                    Subject::Path(path) => path,
                };
                sink.emit(
                    LogLevel::Warn,
                    "strategy.unsupported",
                    &[("strategy", strategy), ("reason", issue.reason)],
                );
            }
        }
    }
}

/// Binds the listener, reports the bound address, and serves until shutdown.
fn serve_socks5<I: Read + Send + 'static, O: Write, E: Write>(
    config: &Config,
    plan: &ExecutionPlan,
    input: I,
    out: &mut O,
    sink: &mut EventSink<E>,
) -> u8 {
    let s = &config.inbound.socks5;
    let server_config = ServerConfig {
        listen: SocketAddr::new(s.listen_addr, s.port),
        max_connections: usize::try_from(s.max_connections).unwrap_or(usize::MAX),
        handshake_timeout: Duration::from_millis(u64::from(s.handshake_timeout_ms)),
        idle_timeout: Duration::from_secs(u64::from(s.idle_timeout_secs)),
    };
    // Trust material loads here, before the listener binds: a tunnel that
    // cannot verify its server never starts. Configuration validation has
    // already required `wss_url` whenever the transport is enabled.
    let policy = selection_policy(config);
    let webtunnel_settings = if config.transports.webtunnel.enabled {
        let Some(url) = config.transports.webtunnel.wss_url.as_deref() else {
            sink.emit(LogLevel::Error, "config.webtunnel_incomplete", &[]);
            write_line(
                sink.writer(),
                "piyazche: webtunnel is enabled but wss_url is missing",
            );
            return ErrorCategory::Config.exit_code();
        };
        match WebTunnelSettings::new(url, config.transports.webtunnel.ca_file.as_deref()) {
            Ok(settings) => Some(settings),
            Err(error) => {
                sink.emit(LogLevel::Error, "config.webtunnel_unusable", &[]);
                write_line(
                    sink.writer(),
                    &format!("piyazche: webtunnel configuration cannot be used: {error}"),
                );
                return ErrorCategory::Config.exit_code();
            }
        }
    } else {
        None
    };

    // Arti client construction happens here, before the listener binds:
    // an unusable state directory fails fast, like webtunnel trust
    // material. Construction touches no Tor network traffic (bootstrap
    // is on demand inside connect attempts), and no state path or Arti
    // detail is printed beyond the sanitized backend error. In builds
    // without the feature an enabled Arti transport was already refused
    // by the plan before this point, so nothing is built here.
    #[cfg(feature = "arti-transport")]
    let arti_backend: Option<Arc<piyazche_net::outbound::ArtiBackend>> =
        if config.transports.arti.enabled {
            let arti_config = &config.transports.arti;
            let pt_transports = match map_arti_pt_transports(&arti_config.pt_transports) {
                Ok(transports) => transports,
                Err(()) => {
                    sink.emit(LogLevel::Error, "config.arti_unusable", &[]);
                    write_line(
                        sink.writer(),
                        "piyazche: arti pluggable transport configuration cannot be used",
                    );
                    return ErrorCategory::Config.exit_code();
                }
            };
            let settings = piyazche_net::outbound::ArtiSettings::new(
                arti_config.state_dir.as_ref().map(std::path::PathBuf::from),
                usize::try_from(arti_config.worker_threads).unwrap_or(1),
            )
            .with_bridge_config(arti_config.bridges.clone(), pt_transports);
            let backend = match piyazche_net::outbound::ArtiBackend::new(settings) {
                Ok(backend) => Arc::new(backend),
                Err(error) => {
                    sink.emit(LogLevel::Error, "config.arti_unusable", &[]);
                    write_line(
                        sink.writer(),
                        &format!("piyazche: arti backend cannot be created: {error}"),
                    );
                    return error.category().exit_code();
                }
            };
            if let Err(error) = backend.init() {
                sink.emit(LogLevel::Error, "config.arti_unusable", &[]);
                write_line(
                    sink.writer(),
                    &format!("piyazche: arti client cannot be initialized: {error}"),
                );
                return error.category().exit_code();
            }
            Some(backend)
        } else {
            None
        };

    // The path runtime owns the registry, health engine, and selector for
    // the whole run. The engine consults it per attempt and reports every
    // dial outcome back to it.
    let health = health_settings(config);
    let runner = SystemProbeRunner::new(
        webtunnel_settings.clone(),
        endpoint_targets(config),
        config.transports.webtunnel.ca_file.clone(),
        health.probe_timeout(),
    );
    let runtime = match PathRuntime::new(PathRuntimeConfig {
        webtunnel_enabled: config.transports.webtunnel.enabled,
        arti_enabled: config.transports.arti.enabled,
        endpoints: endpoint_targets(config),
        policy: policy.clone(),
        health,
        segmentation: plan.segmentation(),
        runner: Some(Arc::new(runner)),
        clock: Arc::new(SystemClock),
    }) {
        Ok(runtime) => Arc::new(runtime),
        Err(error) => {
            sink.emit(LogLevel::Error, "paths.registry_failed", &[]);
            write_line(
                sink.writer(),
                &format!("piyazche: path registry cannot be built: {error}"),
            );
            return ErrorCategory::Internal.exit_code();
        }
    };
    let mut engine = OutboundEngine::new(
        Arc::clone(&runtime) as Arc<dyn Coordination>,
        Duration::from_millis(u64::from(config.outbound.connect_timeout_ms)),
    )
    .with_observer(Arc::clone(&runtime) as Arc<dyn ConnectionObserver>);
    if let Some(settings) = webtunnel_settings {
        engine = engine.with_webtunnel(settings);
    }
    #[cfg(feature = "arti-transport")]
    if let Some(backend) = &arti_backend {
        engine = engine.with_arti(Arc::clone(backend));
    }
    if policy.fallback.enabled {
        engine = engine.with_retry(RetryPolicy {
            max_attempts: policy.fallback.max_attempts,
            backoff: policy.fallback.backoff,
        });
    }

    let server = match Socks5Server::bind(server_config, engine) {
        Ok(server) => server,
        Err(error) => {
            let category = error.category();
            sink.emit(
                LogLevel::Error,
                "net.listener_failed",
                &[("category", category.as_str())],
            );
            write_line(
                sink.writer(),
                &format!("piyazche: cannot start SOCKS5 listener: {error}"),
            );
            return category.exit_code();
        }
    };
    let bound = match server.local_addr() {
        Ok(addr) => addr,
        Err(error) => {
            write_line(
                sink.writer(),
                &format!("piyazche: cannot read listener address: {error}"),
            );
            return ErrorCategory::Unavailable.exit_code();
        }
    };

    // Reported only now that the port is held.
    write_line(out, &format!("socks5 listening on {bound}"));
    sink.emit(
        LogLevel::Info,
        "net.listening",
        &[("port", &bound.port().to_string())],
    );
    write_line(sink.writer(), STOP_HINT);

    let shutdown = Shutdown::new();
    if watch_input(input, shutdown.clone()).is_err() {
        sink.emit(LogLevel::Error, "net.shutdown_watch_failed", &[]);
        write_line(
            sink.writer(),
            "piyazche: cannot watch standard input for shutdown; stopping",
        );
        return ErrorCategory::Internal.exit_code();
    }

    let summary = server.serve(&shutdown, |event| record(event, sink));
    // Every selection decision made during the run, drained from the
    // bounded log into diagnostics. Reasons are fixed text; nothing here
    // can carry a destination, URL, or payload.
    for decision in runtime.take_decisions() {
        let switched = if decision.switched { "true" } else { "false" };
        sink.emit(
            LogLevel::Info,
            "path.selected",
            &[
                ("connection", &decision.connection.to_string()),
                ("path", decision.path.as_str()),
                ("reason", decision.reason),
                ("switched", switched),
            ],
        );
    }
    write_line(
        out,
        &format!(
            "segmentation: {} connection(s), {} application write(s); no packet counts are estimated",
            summary.segmented_connections, summary.segmented_writes
        ),
    );
    EXIT_SUCCESS
}

/// Requests shutdown when the input reaches end-of-file.
///
/// The watcher thread may outlive the listener if the listener stops for another
/// reason. It is blocked on input, and the process ends without it.
fn watch_input<I: Read + Send + 'static>(mut input: I, shutdown: Shutdown) -> std::io::Result<()> {
    thread::Builder::new()
        .name("stdin-watch".into())
        .spawn(move || {
            let mut buffer = [0u8; 256];
            loop {
                match input.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            shutdown.request();
        })
        .map(|_| ())
}

/// Writes one networking event to the log. Addresses, hosts, and payloads never
/// reach the log: connections are identified only by a per-run number.
fn record<E: Write>(event: Event, sink: &mut EventSink<E>) {
    match event {
        Event::AcceptFailed { kind } => sink.emit(
            LogLevel::Warn,
            "net.accept_failed",
            &[("kind", &kind_name(kind))],
        ),
        Event::ConnectionOpened { id } => sink.emit(
            LogLevel::Debug,
            "net.connection.opened",
            &[("id", &id.to_string())],
        ),
        Event::ConnectionRejected { id } => sink.emit(
            LogLevel::Warn,
            "net.connection.rejected",
            &[("id", &id.to_string()), ("reason", "connection_limit")],
        ),
        Event::HandshakeFailed { id, reason } => sink.emit(
            LogLevel::Info,
            "net.handshake.failed",
            &[("id", &id.to_string()), ("reason", reason.as_str())],
        ),
        Event::ConnectionStarted { id, transport } => sink.emit(
            LogLevel::Info,
            "net.connection.started",
            &[("id", &id.to_string()), ("transport", transport)],
        ),
        Event::StrategyApplied {
            id,
            strategy,
            writes,
        } => sink.emit(
            LogLevel::Info,
            "strategy.applied",
            &[
                ("id", &id.to_string()),
                ("strategy", strategy.name()),
                ("writes", &writes.to_string()),
            ],
        ),
        Event::StrategySkipped {
            id,
            strategy,
            reason,
        } => sink.emit(
            LogLevel::Info,
            "strategy.skipped",
            &[
                ("id", &id.to_string()),
                ("strategy", strategy.name()),
                ("reason", reason.as_str()),
            ],
        ),
        Event::HandlerPanicked { id } => sink.emit(
            LogLevel::Error,
            "net.connection.failed",
            &[("id", &id.to_string()), ("reason", "internal_error")],
        ),
        Event::ConnectFailed { id, reason } => sink.emit(
            LogLevel::Info,
            "net.connect.failed",
            &[("id", &id.to_string()), ("reason", reason.as_str())],
        ),
        Event::ConnectionClosed { id, summary } => sink.emit(
            LogLevel::Info,
            if summary.end == EndReason::Error {
                "net.connection.failed"
            } else {
                "net.connection.completed"
            },
            &[
                ("id", &id.to_string()),
                ("bytes_up", &summary.bytes_up.to_string()),
                ("bytes_down", &summary.bytes_down.to_string()),
                ("duration_ms", &summary.duration.as_millis().to_string()),
                ("end", summary.end.as_str()),
            ],
        ),
        Event::Stopped { summary } => sink.emit(
            LogLevel::Info,
            "net.stopped",
            &[
                ("accepted", &summary.accepted.to_string()),
                ("rejected", &summary.rejected.to_string()),
                ("completed", &summary.completed.to_string()),
                ("failed", &summary.failed.to_string()),
                ("peak_active", &summary.peak_active.to_string()),
                (
                    "segmented_connections",
                    &summary.segmented_connections.to_string(),
                ),
                ("segmented_writes", &summary.segmented_writes.to_string()),
            ],
        ),
    }
}

/// Stable, lowercase name for an I/O error kind, for logs.
fn kind_name(kind: std::io::ErrorKind) -> String {
    format!("{kind:?}").to_ascii_lowercase()
}

fn diagnostics<O: Write, E: Write>(
    invocation: &Invocation,
    loaded: &Loaded,
    out: &mut O,
    sink: &mut EventSink<E>,
) -> u8 {
    let (modules, selection, endpoints, exit) = match &loaded.result {
        Ok(config) => (
            module_summaries(config),
            Some(selection_summary(config)),
            Some(config.endpoints.len()),
            EXIT_SUCCESS,
        ),
        Err(error) => (
            module_summaries(&Config::default()),
            None,
            None,
            config_error_code(error),
        ),
    };

    let report = DiagnosticReport {
        run_id: sink.run_id().to_string(),
        generated_at: now_rfc3339_utc(),
        piyazche_version: env!("CARGO_PKG_VERSION").to_string(),
        platform: platform(),
        config: config_summary(loaded),
        modules,
        selection,
        endpoints_configured: endpoints,
        limitations: LIMITATIONS.iter().map(|s| (*s).to_string()).collect(),
        events: sink.buffer().iter().cloned().collect(),
        events_dropped: sink.buffer().dropped(),
    };

    match invocation.format {
        OutputFormat::Text => write_line(out, report.to_text().trim_end_matches('\n')),
        OutputFormat::Json => write_line(out, &report.to_json()),
    }
    exit
}

#[cfg(test)]
mod privacy_tests;

#[cfg(test)]
mod resource_tests;
