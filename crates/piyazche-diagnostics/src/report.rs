//! The diagnostic report schema.
//!
//! A report is built from typed summaries supplied by the CLI, so this crate
//! never depends on configuration parsing. Every string leaving the report
//! passes through [`redact_text`]. The report carries no endpoint hosts, no
//! payload data, and no absolute file paths.

use crate::event::Event;
use crate::json::Json;
use crate::redact::redact_text;

/// Schema name written into every JSON report.
pub const REPORT_SCHEMA: &str = "piyazche.diagnostics";

/// Version of the report schema. Increase it on any incompatible change.
pub const REPORT_SCHEMA_VERSION: u32 = 1;

/// Compile-target facts. Detection is informational and claims no support.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Platform {
    pub os: String,
    pub arch: String,
    pub family: String,
    /// True when the Termux prefix environment variable is present.
    pub termux: bool,
}

/// Outcome of loading configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigStatus {
    Valid,
    Invalid {
        kind: String,
        key: Option<String>,
        line: Option<usize>,
        message: String,
    },
}

/// Configuration source and outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigSummary {
    /// `"defaults"` or a file name without its directory.
    pub source: String,
    pub status: ConfigStatus,
    /// Schema version, when a configuration was loaded.
    pub config_version: Option<u32>,
}

/// State of one module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSummary {
    pub name: String,
    pub kind: String,
    pub config_path: String,
    pub enabled: bool,
    pub state: String,
}

/// Selection settings. Never includes endpoint hosts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionSummary {
    pub mode: String,
    pub preferred: Option<String>,
    pub fallback_enabled: bool,
    pub unsupported_combination: String,
}

/// A complete, sanitized diagnostic report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticReport {
    pub run_id: String,
    pub generated_at: String,
    pub piyazche_version: String,
    pub platform: Platform,
    pub config: ConfigSummary,
    pub modules: Vec<ModuleSummary>,
    pub selection: Option<SelectionSummary>,
    /// Number of configured endpoints. Hosts are never reported.
    pub endpoints_configured: Option<usize>,
    /// Known limitations of this build, stated plainly.
    pub limitations: Vec<String>,
    pub events: Vec<Event>,
    pub events_dropped: u64,
}

impl DiagnosticReport {
    /// Serializes the report as one JSON object.
    pub fn to_json(&self) -> String {
        let root = Json::object([
            ("schema", Json::Str(REPORT_SCHEMA.into())),
            (
                "schema_version",
                Json::Int(i64::from(REPORT_SCHEMA_VERSION)),
            ),
            ("run_id", text(&self.run_id)),
            ("generated_at", text(&self.generated_at)),
            ("piyazche_version", text(&self.piyazche_version)),
            (
                "platform",
                Json::object([
                    ("os", text(&self.platform.os)),
                    ("arch", text(&self.platform.arch)),
                    ("family", text(&self.platform.family)),
                    ("termux", Json::Bool(self.platform.termux)),
                ]),
            ),
            ("config", config_json(&self.config)),
            (
                "modules",
                Json::Array(self.modules.iter().map(module_json).collect()),
            ),
            (
                "selection",
                match &self.selection {
                    None => Json::Null,
                    Some(s) => Json::object([
                        ("mode", text(&s.mode)),
                        ("preferred", opt_text(s.preferred.as_deref())),
                        ("fallback_enabled", Json::Bool(s.fallback_enabled)),
                        ("unsupported_combination", text(&s.unsupported_combination)),
                    ]),
                },
            ),
            (
                "endpoints_configured",
                match self.endpoints_configured {
                    None => Json::Null,
                    Some(n) => Json::Int(i64::try_from(n).unwrap_or(i64::MAX)),
                },
            ),
            (
                "limitations",
                Json::Array(self.limitations.iter().map(|l| text(l)).collect()),
            ),
            (
                "events",
                Json::object([
                    (
                        "dropped",
                        Json::Int(i64::try_from(self.events_dropped).unwrap_or(i64::MAX)),
                    ),
                    (
                        "items",
                        Json::Array(self.events.iter().map(Event::to_json).collect()),
                    ),
                ]),
            ),
        ]);
        root.render()
    }

    /// Human-readable multi-line summary.
    pub fn to_text(&self) -> String {
        let mut lines = vec![
            format!("piyazche {} diagnostic report", self.piyazche_version),
            format!("run_id: {}", redact_text(&self.run_id)),
            format!("generated_at: {}", self.generated_at),
            format!(
                "platform: {}/{} ({}){}",
                self.platform.os,
                self.platform.arch,
                self.platform.family,
                if self.platform.termux { ", termux" } else { "" }
            ),
        ];
        match &self.config.status {
            ConfigStatus::Valid => lines.push(format!(
                "config: valid ({}, config_version {})",
                redact_text(&self.config.source),
                self.config.config_version.unwrap_or_default()
            )),
            ConfigStatus::Invalid { kind, message, .. } => lines.push(format!(
                "config: invalid ({}, {kind}): {}",
                redact_text(&self.config.source),
                redact_text(message)
            )),
        }
        if let Some(selection) = &self.selection {
            lines.push(format!(
                "selection: mode={} fallback={} unsupported_combination={} (validated only; no fallback runs in this build)",
                selection.mode,
                if selection.fallback_enabled {
                    "enabled"
                } else {
                    "disabled"
                },
                selection.unsupported_combination
            ));
        }
        if let Some(count) = self.endpoints_configured {
            lines.push(format!("endpoints configured: {count}"));
        }
        lines.push("modules:".to_string());
        for module in &self.modules {
            lines.push(format!(
                "  {} ({}): {}",
                module.config_path, module.kind, module.state
            ));
        }
        lines.push("limitations:".to_string());
        for limitation in &self.limitations {
            lines.push(format!("  - {limitation}"));
        }
        lines.push(format!(
            "events: {} retained, {} dropped",
            self.events.len(),
            self.events_dropped
        ));
        for event in &self.events {
            lines.push(format!("  {}", redact_text(&event.to_text())));
        }
        lines.join("\n") + "\n"
    }
}

fn text(value: &str) -> Json {
    Json::Str(redact_text(value))
}

fn opt_text(value: Option<&str>) -> Json {
    value.map_or(Json::Null, text)
}

fn config_json(config: &ConfigSummary) -> Json {
    let (status, error) = match &config.status {
        ConfigStatus::Valid => ("valid", Json::Null),
        ConfigStatus::Invalid {
            kind,
            key,
            line,
            message,
        } => (
            "invalid",
            Json::object([
                ("kind", text(kind)),
                ("key", opt_text(key.as_deref())),
                (
                    "line",
                    line.map_or(Json::Null, |n| {
                        Json::Int(i64::try_from(n).unwrap_or(i64::MAX))
                    }),
                ),
                ("message", text(message)),
            ]),
        ),
    };
    Json::object([
        ("source", text(&config.source)),
        ("status", Json::Str(status.into())),
        (
            "config_version",
            config
                .config_version
                .map_or(Json::Null, |v| Json::Int(i64::from(v))),
        ),
        ("error", error),
    ])
}

fn module_json(module: &ModuleSummary) -> Json {
    Json::object([
        ("name", text(&module.name)),
        ("kind", text(&module.kind)),
        ("config_path", text(&module.config_path)),
        ("enabled", Json::Bool(module.enabled)),
        ("state", text(&module.state)),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use piyazche_core::LogLevel;

    fn sample() -> DiagnosticReport {
        DiagnosticReport {
            run_id: "run-0123456789abcdef".into(),
            generated_at: "2026-12-17T00:00:00Z".into(),
            piyazche_version: "0.1.0".into(),
            platform: Platform {
                os: "linux".into(),
                arch: "x86_64".into(),
                family: "unix".into(),
                termux: false,
            },
            config: ConfigSummary {
                source: "defaults".into(),
                status: ConfigStatus::Valid,
                config_version: Some(1),
            },
            modules: vec![ModuleSummary {
                name: "webtunnel".into(),
                kind: "transport".into(),
                config_path: "transports.webtunnel".into(),
                enabled: false,
                state: "disabled".into(),
            }],
            selection: Some(SelectionSummary {
                mode: "auto".into(),
                preferred: None,
                fallback_enabled: true,
                unsupported_combination: "reject".into(),
            }),
            endpoints_configured: Some(2),
            limitations: vec!["no network activity".into()],
            events: vec![Event {
                timestamp: "2026-12-17T00:00:00Z".into(),
                level: LogLevel::Warn,
                name: "command.not_implemented".into(),
                fields: vec![("password".into(), "[REDACTED]".into())],
            }],
            events_dropped: 0,
        }
    }

    #[test]
    fn json_report_has_schema_header_and_all_sections() {
        let json = sample().to_json();
        assert!(json.starts_with(
            "{\"schema\":\"piyazche.diagnostics\",\"schema_version\":1,\"run_id\":\"run-0123456789abcdef\""
        ));
        for key in [
            "\"platform\":",
            "\"config\":",
            "\"modules\":",
            "\"selection\":",
            "\"endpoints_configured\":2",
            "\"limitations\":",
            "\"events\":",
        ] {
            assert!(json.contains(key), "missing {key}: {json}");
        }
    }

    #[test]
    fn json_report_redacts_strings_defensively() {
        let mut report = sample();
        report.limitations = vec!["leaked token=abc123 here".into()];
        report.config.status = ConfigStatus::Invalid {
            kind: "syntax".into(),
            key: Some("x".into()),
            line: Some(3),
            message: "https://user:pw@example.org failed".into(),
        };
        let json = report.to_json();
        assert!(!json.contains("abc123"), "{json}");
        assert!(!json.contains(":pw@"), "{json}");
        assert!(json.contains("\"status\":\"invalid\""));
        assert!(json.contains("\"line\":3"));
    }

    #[test]
    fn invalid_config_serializes_null_selection_when_absent() {
        let mut report = sample();
        report.selection = None;
        report.endpoints_configured = None;
        let json = report.to_json();
        assert!(json.contains("\"selection\":null"));
        assert!(json.contains("\"endpoints_configured\":null"));
    }

    #[test]
    fn text_report_lists_modules_and_limitations() {
        let text = sample().to_text();
        assert!(
            text.contains("transports.webtunnel (transport): disabled"),
            "{text}"
        );
        assert!(text.contains("- no network activity"), "{text}");
        assert!(
            text.contains("config: valid (defaults, config_version 1)"),
            "{text}"
        );
    }
}
