//! The configured event-retention limit is the limit that applies.

use std::path::PathBuf;

use super::*;

fn scratch_config(contents: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "piyazche-resource-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("piyazche.toml");
    std::fs::write(&path, contents).unwrap();
    path
}

fn sink() -> EventSink<Vec<u8>> {
    EventSink::new(
        "run-0123456789abcdef",
        LogLevel::Info,
        LogFormat::Text,
        Vec::new(),
        DEFAULT_EVENT_CAPACITY,
    )
}

#[test]
fn the_configured_max_events_is_enforced_under_sustained_production() {
    let path = scratch_config(
        "config_version = 1\n[logging]\nlevel = \"debug\"\n[diagnostics]\nmax_events = 3\n",
    );
    let loaded = load(Some(&path));
    let mut sink = sink();
    apply_loaded_config(&loaded, &mut sink);

    for port in 0..50 {
        sink.emit(
            LogLevel::Info,
            "net.listening",
            &[("port", &port.to_string())],
        );
    }
    // `config.loaded` plus 50 events; only the newest three are retained.
    assert_eq!(sink.buffer().capacity(), 3, "the default must not apply");
    assert_eq!(sink.buffer().len(), 3);
    assert_eq!(sink.buffer().dropped(), 51 - 3);
    let last = sink.buffer().iter().last().unwrap();
    assert!(last.fields.iter().any(|(k, v)| k == "port" && v == "49"));
}

#[test]
fn a_rejected_configuration_keeps_the_built_in_limit_and_reports_the_failure() {
    let path = scratch_config("config_version = 1\n[diagnostics]\nmax_events = 0\n");
    let loaded = load(Some(&path));
    let mut sink = sink();
    apply_loaded_config(&loaded, &mut sink);
    assert_eq!(sink.buffer().capacity(), DEFAULT_EVENT_CAPACITY);
    assert!(sink.buffer().iter().any(|e| e.name == "config.invalid"));
}
