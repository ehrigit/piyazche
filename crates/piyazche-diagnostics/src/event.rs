//! Structured events, a bounded buffer, and a sink that writes them.
//!
//! The sink owns its writer, so there is no global logger. Fields are
//! redacted when an event is emitted, which means nothing unredacted is ever
//! buffered or written. Write failures are counted instead of panicking, so a
//! closed stderr cannot change a command's exit status.

use std::collections::VecDeque;
use std::io::Write;

use piyazche_core::{LogFormat, LogLevel};

use crate::json::Json;
use crate::redact::redact_field;
use crate::time::now_rfc3339_utc;

/// A single redacted event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// RFC 3339 UTC timestamp.
    pub timestamp: String,
    pub level: LogLevel,
    /// Stable dotted event name, e.g. `config.invalid`.
    pub name: String,
    /// Redacted `(key, value)` pairs in emission order.
    pub fields: Vec<(String, String)>,
}

impl Event {
    /// Structured JSON form of the event.
    pub fn to_json(&self) -> Json {
        Json::object([
            ("ts", Json::Str(self.timestamp.clone())),
            ("level", Json::Str(self.level.as_str().to_string())),
            ("event", Json::Str(self.name.clone())),
            (
                "fields",
                Json::Object(
                    self.fields
                        .iter()
                        .map(|(k, v)| (k.clone(), Json::Str(v.clone())))
                        .collect(),
                ),
            ),
        ])
    }

    /// One-line human-readable form, without the run ID.
    pub fn to_text(&self) -> String {
        let mut line = format!(
            "{} {:<5} {}",
            self.timestamp,
            self.level.as_str().to_ascii_uppercase(),
            self.name
        );
        for (key, value) in &self.fields {
            line.push(' ');
            line.push_str(key);
            line.push('=');
            line.push_str(&text_value(value));
        }
        line
    }
}

/// Quotes a value for text output when it contains spaces, quotes, `=`, or
/// control characters, or is empty.
fn text_value(value: &str) -> String {
    let needs_quotes = value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '=' || c.is_control());
    if needs_quotes {
        let mut out = String::new();
        crate::json::write_string(&mut out, value);
        out
    } else {
        value.to_string()
    }
}

/// Fixed-capacity buffer. When full, the oldest event is dropped and the drop
/// count grows, so memory use stays bounded.
#[derive(Debug, Clone)]
pub struct EventBuffer {
    capacity: usize,
    events: VecDeque<Event>,
    dropped: u64,
}

impl EventBuffer {
    /// Creates a buffer holding at most `capacity` events (minimum 1).
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            capacity,
            events: VecDeque::with_capacity(capacity.min(1024)),
            dropped: 0,
        }
    }

    /// Appends an event, evicting the oldest one when full.
    pub fn push(&mut self, event: Event) {
        if self.events.len() == self.capacity {
            self.events.pop_front();
            self.dropped += 1;
        }
        self.events.push_back(event);
    }

    /// Retained events, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &Event> {
        self.events.iter()
    }

    /// Number of retained events.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// True when no events are retained.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Changes the capacity (minimum 1). Shrinking evicts the oldest events
    /// and counts them as dropped, so the bound holds immediately.
    pub fn set_capacity(&mut self, capacity: usize) {
        self.capacity = capacity.max(1);
        while self.events.len() > self.capacity {
            self.events.pop_front();
            self.dropped += 1;
        }
    }

    /// Number of events evicted because the buffer was full.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Configured capacity.
    pub fn capacity(&self) -> usize {
        self.capacity
    }
}

/// Emits events to a writer and retains them in a bounded buffer.
#[derive(Debug)]
pub struct EventSink<W: Write> {
    run_id: String,
    level: LogLevel,
    format: LogFormat,
    writer: W,
    buffer: EventBuffer,
    write_failures: u64,
}

impl<W: Write> EventSink<W> {
    /// Creates a sink. `run_id` should come from [`crate::new_run_id`].
    pub fn new(
        run_id: impl Into<String>,
        level: LogLevel,
        format: LogFormat,
        writer: W,
        capacity: usize,
    ) -> Self {
        Self {
            run_id: run_id.into(),
            level,
            format,
            writer,
            buffer: EventBuffer::new(capacity),
            write_failures: 0,
        }
    }

    /// Changes level and format, for example after the configuration loads.
    pub fn set_policy(&mut self, level: LogLevel, format: LogFormat) {
        self.level = level;
        self.format = format;
    }

    /// Run correlation ID.
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// Mutable access to the underlying writer, for direct user messages.
    pub fn writer(&mut self) -> &mut W {
        &mut self.writer
    }

    /// Applies the configured retention limit. Events already retained are
    /// kept, newest first, up to the new capacity.
    pub fn set_capacity(&mut self, capacity: usize) {
        self.buffer.set_capacity(capacity);
    }

    /// Buffered events.
    pub fn buffer(&self) -> &EventBuffer {
        &self.buffer
    }

    /// Number of times writing a log line failed.
    pub fn write_failures(&self) -> u64 {
        self.write_failures
    }

    /// Emits one event if `level` passes the configured threshold.
    ///
    /// Field values are redacted before they are written or buffered.
    pub fn emit(&mut self, level: LogLevel, name: &str, fields: &[(&str, &str)]) {
        if !level.is_enabled_at(self.level) {
            return;
        }
        let event = Event {
            timestamp: now_rfc3339_utc(),
            level,
            name: name.to_string(),
            fields: fields
                .iter()
                .map(|(k, v)| ((*k).to_string(), redact_field(k, v)))
                .collect(),
        };
        let line = match self.format {
            LogFormat::Text => format!("{} run_id={}", event.to_text(), self.run_id),
            LogFormat::Json => {
                let mut record = match event.to_json() {
                    Json::Object(pairs) => pairs,
                    _ => Vec::new(),
                };
                record.insert(2, ("run_id".to_string(), Json::Str(self.run_id.clone())));
                Json::Object(record).render()
            }
        };
        if writeln!(self.writer, "{line}").is_err() {
            self.write_failures += 1;
        }
        self.buffer.push(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink(level: LogLevel, format: LogFormat) -> EventSink<Vec<u8>> {
        EventSink::new("run-0123456789abcdef", level, format, Vec::new(), 4)
    }

    fn output(sink: &EventSink<Vec<u8>>) -> String {
        String::from_utf8(sink.writer.clone()).unwrap()
    }

    #[test]
    fn events_below_threshold_are_dropped_entirely() {
        let mut s = sink(LogLevel::Info, LogFormat::Text);
        s.emit(LogLevel::Debug, "x.debug", &[]);
        s.emit(LogLevel::Trace, "x.trace", &[]);
        assert!(output(&s).is_empty());
        assert!(s.buffer().is_empty());
    }

    #[test]
    fn text_lines_carry_level_name_run_id_and_fields() {
        let mut s = sink(LogLevel::Info, LogFormat::Text);
        s.emit(
            LogLevel::Warn,
            "command.not_implemented",
            &[("command", "run")],
        );
        let text = output(&s);
        assert!(text.contains(" WARN  command.not_implemented"), "{text}");
        assert!(text.contains("command=run"), "{text}");
        assert!(text.contains("run_id=run-0123456789abcdef"), "{text}");
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn json_lines_are_objects_with_stable_keys() {
        let mut s = sink(LogLevel::Info, LogFormat::Json);
        s.emit(LogLevel::Error, "config.invalid", &[("kind", "syntax")]);
        let line = output(&s);
        assert!(line.starts_with("{\"ts\":\""), "{line}");
        assert!(line.contains("\"level\":\"error\""), "{line}");
        assert!(
            line.contains("\"run_id\":\"run-0123456789abcdef\""),
            "{line}"
        );
        assert!(line.contains("\"event\":\"config.invalid\""), "{line}");
        assert!(line.contains("\"fields\":{\"kind\":\"syntax\"}"), "{line}");
    }

    #[test]
    fn secret_fields_never_reach_output_or_buffer() {
        let secret = "s3cr3t-value-xyz";
        let mut s = sink(LogLevel::Trace, LogFormat::Json);
        s.emit(
            LogLevel::Info,
            "test.secrets",
            &[
                ("password", secret),
                ("note", &format!("token={secret}")),
                ("bridge_line", &format!("webtunnel 192.0.2.1:443 {secret}")),
            ],
        );
        let text = output(&s);
        assert!(!text.contains(secret), "leaked into output: {text}");
        for event in s.buffer().iter() {
            for (_, value) in &event.fields {
                assert!(!value.contains(secret));
            }
        }
    }

    #[test]
    fn buffer_is_bounded_and_counts_drops() {
        let mut s = sink(LogLevel::Info, LogFormat::Text);
        for i in 0..10 {
            s.emit(LogLevel::Info, "tick", &[("i", &i.to_string())]);
        }
        assert_eq!(s.buffer().len(), 4);
        assert_eq!(s.buffer().dropped(), 6);
        let first = s.buffer().iter().next().unwrap();
        assert_eq!(first.fields[0].1, "6", "oldest retained event should be 6");
    }

    #[test]
    fn zero_capacity_is_raised_to_one() {
        assert_eq!(EventBuffer::new(0).capacity(), 1);
    }

    #[test]
    fn text_values_with_spaces_are_quoted() {
        let mut s = sink(LogLevel::Info, LogFormat::Text);
        s.emit(LogLevel::Info, "e", &[("msg", "two words"), ("empty", "")]);
        let text = output(&s);
        assert!(text.contains("msg=\"two words\""), "{text}");
        assert!(text.contains("empty=\"\""), "{text}");
    }

    #[test]
    fn write_failures_are_counted_not_raised() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("closed"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut s = EventSink::new(
            "run-0123456789abcdef",
            LogLevel::Info,
            LogFormat::Text,
            Broken,
            2,
        );
        s.emit(LogLevel::Info, "e", &[]);
        assert_eq!(s.write_failures(), 1);
        assert_eq!(s.buffer().len(), 1);
    }

    #[test]
    fn set_policy_changes_filtering() {
        let mut s = sink(LogLevel::Error, LogFormat::Text);
        s.emit(LogLevel::Info, "hidden", &[]);
        s.set_policy(LogLevel::Debug, LogFormat::Json);
        s.emit(LogLevel::Debug, "shown", &[]);
        assert!(output(&s).contains("\"event\":\"shown\""));
        assert!(!output(&s).contains("hidden"));
    }
}

#[cfg(test)]
mod capacity_tests {
    use super::*;

    fn event(name: &str) -> Event {
        Event {
            timestamp: "2026-12-17T00:00:00Z".into(),
            level: LogLevel::Info,
            name: name.into(),
            fields: Vec::new(),
        }
    }

    #[test]
    fn retention_never_exceeds_the_capacity_under_sustained_production() {
        let mut buffer = EventBuffer::new(8);
        for n in 0..10_000u32 {
            buffer.push(event(&format!("e{n}")));
            assert!(buffer.len() <= 8);
        }
        assert_eq!(buffer.len(), 8);
        assert_eq!(buffer.dropped(), 9_992);
        // The newest events are the ones kept.
        let names: Vec<&str> = buffer.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names.last(), Some(&"e9999"));
        assert_eq!(names.first(), Some(&"e9992"));
    }

    #[test]
    fn shrinking_keeps_the_newest_events_and_counts_the_evicted_ones() {
        let mut buffer = EventBuffer::new(10);
        for n in 0..6 {
            buffer.push(event(&format!("e{n}")));
        }
        buffer.set_capacity(2);
        assert_eq!(buffer.capacity(), 2);
        assert_eq!(buffer.len(), 2);
        assert_eq!(buffer.dropped(), 4);
        let names: Vec<&str> = buffer.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["e4", "e5"]);
    }

    #[test]
    fn growing_keeps_everything_and_zero_is_clamped_to_one() {
        let mut buffer = EventBuffer::new(1);
        buffer.push(event("a"));
        buffer.set_capacity(100);
        buffer.push(event("b"));
        assert_eq!(buffer.len(), 2);
        assert_eq!(buffer.dropped(), 0);
        buffer.set_capacity(0);
        assert_eq!(buffer.capacity(), 1);
        assert_eq!(buffer.len(), 1);
    }

    #[test]
    fn sink_capacity_change_applies_to_later_events() {
        let mut sink = EventSink::new(
            "run-0123456789abcdef",
            LogLevel::Info,
            LogFormat::Text,
            Vec::new(),
            256,
        );
        sink.set_capacity(3);
        for _ in 0..10 {
            sink.emit(LogLevel::Info, "net.listening", &[("port", "1")]);
        }
        assert_eq!(sink.buffer().len(), 3);
        assert_eq!(sink.buffer().dropped(), 7);
    }
}
