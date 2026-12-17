//! Command implementations.
//!
//! Ordering rule: configuration is loaded and validated before anything else
//! happens. No command opens a socket, spawns a process, or reads a transport
//! executable in this build.

use std::io::Write;
use std::path::Path;

use piyazche_config::{Config, ConfigError};
use piyazche_core::{
    ErrorCategory, LogFormat, LogLevel, ModuleId, ModuleKind, ModuleState, EXIT_SUCCESS,
};
use piyazche_diagnostics::{
    now_rfc3339_utc, ConfigStatus, ConfigSummary, DiagnosticReport, EventSink, Json, ModuleSummary,
    Platform, SelectionSummary,
};

use crate::args::{Command, Invocation, OutputFormat};

/// Capacity of the in-process event buffer used before configuration loads.
const DEFAULT_EVENT_CAPACITY: usize = 256;

/// Limitations that every report and status output states explicitly.
pub(crate) const LIMITATIONS: &[&str] = &[
    "Phase 1 build: configuration, CLI, and diagnostics only; no network connections are made.",
    "Path selection and health probing are not implemented yet (planned for Phase 2).",
    "WebTunnel and Snowflake transports are not implemented; enabling them is reported, never simulated.",
    "SNI, segmentation, and padding strategies are not implemented.",
    "Only Linux x86_64 is a verified target; Linux aarch64 and Termux are not verified.",
    "Diagnostics stay local; nothing is uploaded.",
];

/// Message for the command that cannot run yet.
const RUN_NOT_IMPLEMENTED: &str = "run: not implemented yet. The baseline connection engine arrives in Phase 2; no connections were made.";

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

fn enabled_modules(config: &Config) -> Vec<&'static str> {
    ModuleId::ALL
        .iter()
        .filter(|&&id| module_enabled(config, id))
        .map(|id| id.config_path())
        .collect()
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
pub(crate) fn execute<O: Write, E: Write>(invocation: &Invocation, out: &mut O, err: &mut E) -> u8 {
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
    match &loaded.result {
        Ok(config) => {
            sink.set_policy(config.logging.level, config.logging.format);
            sink.emit(
                LogLevel::Debug,
                "config.loaded",
                &[("source", &loaded.source), ("config_version", "1")],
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

    let code = match invocation.command {
        Command::ConfigValidate => config_validate(invocation, &loaded, out, &mut sink),
        Command::Status => status(invocation, &loaded, out, &mut sink),
        Command::Check => check(invocation, &loaded, out, &mut sink),
        Command::Run => run(&loaded, &mut sink),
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
            write_line(
                out,
                "runtime: not implemented yet (baseline engine is Phase 2); no connections are made",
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
                ("runtime", Json::Str("not_implemented".into())),
            ]);
            write_line(out, &json.render());
        }
    }
    EXIT_SUCCESS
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
    let blocked = enabled_modules(config);
    let (result_code, result) = if blocked.is_empty() {
        (
            EXIT_SUCCESS,
            "ok (configuration valid; no runtime checks were performed)".to_string(),
        )
    } else {
        (
            ErrorCategory::NotImplemented.exit_code(),
            format!(
                "not implemented ({} enabled module(s) cannot run in this build: {})",
                blocked.len(),
                blocked.join(", ")
            ),
        )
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
            write_line(
                out,
                "endpoint connectivity checks: not implemented yet (Phase 2)",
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
                    Json::Array(blocked.iter().map(|b| Json::Str((*b).into())).collect()),
                ),
                ("endpoint_checks", Json::Str("not_implemented".into())),
                (
                    "result",
                    Json::Str(
                        if result_code == EXIT_SUCCESS {
                            "ok"
                        } else {
                            "not_implemented"
                        }
                        .into(),
                    ),
                ),
            ]);
            write_line(out, &json.render());
        }
    }

    if result_code != EXIT_SUCCESS {
        sink.emit(
            LogLevel::Warn,
            "command.not_implemented",
            &[("command", "check"), ("modules", &blocked.join(","))],
        );
    }
    result_code
}

fn run<E: Write>(loaded: &Loaded, sink: &mut EventSink<E>) -> u8 {
    let config = match &loaded.result {
        Ok(config) => config,
        Err(error) => return reject_invalid(loaded, error, sink),
    };
    let blocked = enabled_modules(config);
    write_line(sink.writer(), RUN_NOT_IMPLEMENTED);
    if !blocked.is_empty() {
        write_line(
            sink.writer(),
            &format!(
                "run: enabled modules cannot run in this build: {}",
                blocked.join(", ")
            ),
        );
    }
    sink.emit(
        LogLevel::Warn,
        "command.not_implemented",
        &[("command", "run")],
    );
    ErrorCategory::NotImplemented.exit_code()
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
