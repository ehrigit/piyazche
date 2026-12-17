//! Structured events, redaction, and sanitized diagnostic reports for piyazche.
//!
//! Design constraints, all enforced by tests:
//!
//! * Redaction happens when an event or report string is created, before it
//!   can be buffered, written, or serialized.
//! * Buffers are bounded; overflow is counted, never silently grown.
//! * Nothing is uploaded or written anywhere except the caller's writer.
//! * Run IDs are random and carry no personal information.

pub mod event;
pub mod ids;
pub mod json;
pub mod redact;
pub mod report;
pub mod time;

pub use event::{Event, EventBuffer, EventSink};
pub use ids::{is_valid_run_id, new_run_id};
pub use json::Json;
pub use redact::{redact_field, redact_text, REDACTED};
pub use report::{
    ConfigStatus, ConfigSummary, DiagnosticReport, ModuleSummary, Platform, SelectionSummary,
    REPORT_SCHEMA, REPORT_SCHEMA_VERSION,
};
pub use time::{now_rfc3339_utc, rfc3339_utc};

impl Platform {
    /// Describes the current build target. `termux_prefix` is the value of
    /// the `PREFIX` environment variable, if any.
    pub fn current(termux_prefix: Option<&str>) -> Self {
        Self {
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            family: std::env::consts::FAMILY.to_string(),
            termux: termux_prefix.is_some_and(|p| p.starts_with("/data/data/com.termux")),
        }
    }
}

#[cfg(test)]
mod platform_tests {
    use super::Platform;

    #[test]
    fn termux_is_detected_only_from_the_termux_prefix() {
        assert!(Platform::current(Some("/data/data/com.termux/files/usr")).termux);
        assert!(!Platform::current(Some("/usr")).termux);
        assert!(!Platform::current(None).termux);
        // The detected value is a boolean; the prefix itself is not stored.
        let p = Platform::current(Some("/data/data/com.termux/files/usr"));
        assert_eq!(p.os, std::env::consts::OS);
        assert_eq!(p.arch, std::env::consts::ARCH);
    }
}
