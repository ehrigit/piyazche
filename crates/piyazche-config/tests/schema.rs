//! Integration tests for configuration parsing and validation.
//!
//! Each rule has a test that checks both the error kind and the key it names,
//! so a change in wording cannot silently hide a change in behaviour.

use std::path::PathBuf;

use piyazche_config::{
    Config, ConfigErrorKind, SelectionMode, UnsupportedCombination, UploadPolicy,
};
use piyazche_core::{LogFormat, LogLevel};

const EXAMPLE: &str = include_str!("../../../config/example.toml");

fn expect_error(text: &str) -> piyazche_config::ConfigError {
    match Config::parse_str(text) {
        Ok(_) => panic!("expected an error for:\n{text}"),
        Err(error) => error,
    }
}

fn assert_error(text: &str, kind: ConfigErrorKind, key: &str) {
    let error = expect_error(text);
    assert_eq!(error.kind(), kind, "wrong kind for {key}: {error}");
    assert_eq!(error.key(), Some(key), "wrong key: {error}");
}

fn with_version(body: &str) -> String {
    format!("config_version = 1\n{body}")
}

#[test]
fn built_in_defaults_are_valid_and_disable_every_module() {
    let config = Config::default();
    config.validate().expect("defaults must validate");
    assert_eq!(config.config_version, 1);
    assert!(!config.transports.webtunnel.enabled);
    assert!(!config.transports.snowflake.enabled);
    assert!(!config.strategies.sni.enabled);
    assert!(!config.strategies.segmentation.enabled);
    assert!(!config.strategies.padding.enabled);
    assert_eq!(config.logging.level, LogLevel::Info);
    assert_eq!(config.logging.format, LogFormat::Text);
    assert_eq!(config.selection.mode, SelectionMode::Auto);
    assert_eq!(
        config.selection.unsupported_combination,
        UnsupportedCombination::Reject
    );
    assert_eq!(config.diagnostics.upload, UploadPolicy::Never);
}

#[test]
fn minimal_document_with_only_a_version_uses_defaults() {
    let config = Config::parse_str("config_version = 1\n").unwrap();
    assert_eq!(config, Config::default());
}

#[test]
fn example_configuration_validates_and_matches_documented_defaults() {
    let config = Config::parse_str(EXAMPLE).expect("config/example.toml must validate");
    assert_eq!(config.endpoints.len(), 1);
    assert_eq!(config.endpoints[0].id, "example-direct");
    assert_eq!(config.endpoints[0].port, 443);
    assert!(config.endpoints[0].tls);
    assert!(!config.transports.webtunnel.enabled);
    assert!(!config.transports.snowflake.enabled);
    assert!(!config.strategies.sni.enabled);
    assert!(!config.strategies.segmentation.enabled);
    assert!(!config.strategies.padding.enabled);
    assert_eq!(config.strategies.padding.max_overhead_percent, 10);
}

#[test]
fn example_configuration_contains_no_secret_looking_values() {
    for needle in [
        "password =",
        "token =",
        "-----BEGIN",
        "webtunnel 1",
        "cert=",
    ] {
        assert!(
            !EXAMPLE.contains(needle),
            "example config must not contain `{needle}`"
        );
    }
}

#[test]
fn version_is_required_and_must_be_supported() {
    assert_error(
        "[logging]\nlevel = \"info\"\n",
        ConfigErrorKind::MissingField,
        "config_version",
    );
    assert_error(
        "config_version = 2\n",
        ConfigErrorKind::UnsupportedVersion,
        "config_version",
    );
    assert_error(
        "config_version = 0\n",
        ConfigErrorKind::UnsupportedVersion,
        "config_version",
    );
    assert_error(
        "config_version = \"1\"\n",
        ConfigErrorKind::InvalidValue,
        "config_version",
    );
    assert_error(
        "config_version = 1\n[x]\n",
        ConfigErrorKind::UnknownField,
        "x",
    );
}

#[test]
fn future_schema_reports_version_before_unknown_fields() {
    let text = "config_version = 2\n[brand_new_section]\nfeature = true\n";
    assert_error(text, ConfigErrorKind::UnsupportedVersion, "config_version");
}

#[test]
fn unknown_top_level_and_nested_fields_are_rejected_with_location() {
    let error = expect_error(&with_version("mystery = 1\n"));
    assert_eq!(error.kind(), ConfigErrorKind::UnknownField);
    assert_eq!(error.key(), Some("mystery"));
    assert_eq!(error.line(), Some(2));

    assert_error(
        &with_version("[health]\nconnect_timeout = 3\n"),
        ConfigErrorKind::UnknownField,
        "health.connect_timeout",
    );
    assert_error(
        &with_version("[[endpoints]]\nid = \"a\"\nhost = \"192.0.2.1\"\nprotocol = \"x\"\n"),
        ConfigErrorKind::UnknownField,
        "endpoints[1].protocol",
    );
    assert_error(
        &with_version("[transports.webtunnel]\nenabled = false\nbridge = \"x\"\n"),
        ConfigErrorKind::UnknownField,
        "transports.webtunnel.bridge",
    );
}

#[test]
fn unknown_section_is_rejected() {
    assert_error(
        &with_version("[strategies.tls_fragment]\nenabled = false\n"),
        ConfigErrorKind::UnknownField,
        "strategies.tls_fragment",
    );
}

#[test]
fn enumerated_values_are_checked_and_listed() {
    let error = expect_error(&with_version("[logging]\nlevel = \"loud\"\n"));
    assert_eq!(error.kind(), ConfigErrorKind::InvalidValue);
    assert_eq!(error.key(), Some("logging.level"));
    assert!(error.message().contains("error, warn, info, debug, trace"));

    assert_error(
        &with_version("[logging]\nformat = \"yaml\"\n"),
        ConfigErrorKind::InvalidValue,
        "logging.format",
    );
    assert_error(
        &with_version("[selection]\nmode = \"random\"\n"),
        ConfigErrorKind::InvalidValue,
        "selection.mode",
    );
    assert_error(
        &with_version("[selection]\nunsupported_combination = \"ignore\"\n"),
        ConfigErrorKind::InvalidValue,
        "selection.unsupported_combination",
    );
}

#[test]
fn diagnostics_upload_only_accepts_never() {
    assert_error(
        &with_version("[diagnostics]\nupload = \"cloud\"\n"),
        ConfigErrorKind::InvalidValue,
        "diagnostics.upload",
    );
    let ok = Config::parse_str(&with_version("[diagnostics]\nupload = \"never\"\n")).unwrap();
    assert_eq!(ok.diagnostics.upload, UploadPolicy::Never);
}

#[test]
fn integer_ranges_are_enforced_at_both_ends() {
    assert_error(
        &with_version("[health]\nconnect_timeout_ms = 99\n"),
        ConfigErrorKind::InvalidValue,
        "health.connect_timeout_ms",
    );
    assert_error(
        &with_version("[health]\nconnect_timeout_ms = 60001\n"),
        ConfigErrorKind::InvalidValue,
        "health.connect_timeout_ms",
    );
    assert_error(
        &with_version("[health]\nmax_concurrent_probes = 0\n"),
        ConfigErrorKind::InvalidValue,
        "health.max_concurrent_probes",
    );
    assert_error(
        &with_version("[health]\ncooldown_secs = -1\n"),
        ConfigErrorKind::InvalidValue,
        "health.cooldown_secs",
    );
    assert_error(
        &with_version("[diagnostics]\nmax_events = 10001\n"),
        ConfigErrorKind::InvalidValue,
        "diagnostics.max_events",
    );
    // Boundary values are accepted.
    let ok = Config::parse_str(&with_version(
        "[health]\nconnect_timeout_ms = 100\nprobe_interval_secs = 5\nmax_concurrent_probes = 32\ncooldown_secs = 0\n[diagnostics]\nmax_events = 10000\n",
    ))
    .unwrap();
    assert_eq!(ok.health.connect_timeout_ms, 100);
    assert_eq!(ok.diagnostics.max_events, 10_000);
}

#[test]
fn wrong_value_types_are_rejected() {
    assert_error(
        &with_version("[health]\nconnect_timeout_ms = \"3000\"\n"),
        ConfigErrorKind::InvalidValue,
        "health.connect_timeout_ms",
    );
    assert_error(
        &with_version("[transports.webtunnel]\nenabled = \"yes\"\n"),
        ConfigErrorKind::InvalidValue,
        "transports.webtunnel.enabled",
    );
    assert_error(
        &with_version("health = 3\n"),
        ConfigErrorKind::InvalidValue,
        "health",
    );
    let error = expect_error(&with_version("logging = [\"info\"]\n"));
    assert_eq!(error.kind(), ConfigErrorKind::Syntax);
    assert!(error.message().contains("arrays are not supported"));
}

#[test]
fn health_probe_timeout_must_be_shorter_than_probe_interval() {
    assert_error(
        &with_version("[health]\nconnect_timeout_ms = 5000\nprobe_interval_secs = 5\n"),
        ConfigErrorKind::Conflict,
        "health.connect_timeout_ms",
    );
}

#[test]
fn endpoints_are_validated_and_ids_must_be_unique() {
    let base = "[[endpoints]]\nid = \"a\"\nhost = \"192.0.2.1\"\nport = 443\n";
    assert_error(
        &with_version(&format!(
            "{base}[[endpoints]]\nid = \"a\"\nhost = \"192.0.2.2\"\n"
        )),
        ConfigErrorKind::Conflict,
        "endpoints[2].id",
    );
    assert_error(
        &with_version("[[endpoints]]\nid = \"webtunnel\"\nhost = \"192.0.2.1\"\n"),
        ConfigErrorKind::Conflict,
        "endpoints[1].id",
    );
    assert_error(
        &with_version("[[endpoints]]\nid = \"has space\"\nhost = \"192.0.2.1\"\n"),
        ConfigErrorKind::InvalidValue,
        "endpoints[1].id",
    );
    assert_error(
        &with_version("[[endpoints]]\nid = \"a\"\nhost = \"bad host/path\"\n"),
        ConfigErrorKind::InvalidValue,
        "endpoints[1].host",
    );
    assert_error(
        &with_version("[[endpoints]]\nid = \"a\"\nhost = \"192.0.2.1\"\nport = 0\n"),
        ConfigErrorKind::InvalidValue,
        "endpoints[1].port",
    );
    assert_error(
        &with_version("[[endpoints]]\nid = \"a\"\nhost = \"192.0.2.1\"\nport = 70000\n"),
        ConfigErrorKind::InvalidValue,
        "endpoints[1].port",
    );
    assert_error(
        &with_version("[[endpoints]]\nid = \"a\"\n"),
        ConfigErrorKind::MissingField,
        "endpoints[1].host",
    );
    assert_error(
        &with_version("[[endpoints]]\nhost = \"192.0.2.1\"\n"),
        ConfigErrorKind::MissingField,
        "endpoints[1].id",
    );
    assert_error(
        &with_version("[[endpoints]]\nid = \"a\"\nhost = \"192.0.2.1\"\nport = 443\n[[endpoints]]\nid = \"b\"\nhost = \"192.0.2.2\"\n[endpoints]\n"),
        ConfigErrorKind::Syntax,
        "endpoints",
    );
}

#[test]
fn endpoint_port_defaults_to_443() {
    let config = Config::parse_str(&with_version(
        "[[endpoints]]\nid = \"a\"\nhost = \"192.0.2.1\"\n",
    ))
    .unwrap();
    assert_eq!(config.endpoints[0].port, 443);
}

#[test]
fn endpoint_tls_defaults_to_true_and_can_be_disabled() {
    let config = Config::parse_str(&with_version(
        "[[endpoints]]\nid = \"plain\"\nhost = \"192.0.2.9\"\nport = 80\ntls = false\n[[endpoints]]\nid = \"secure\"\nhost = \"192.0.2.8\"\nport = 443\n",
    ))
    .unwrap();
    assert!(!config.endpoints[0].tls);
    assert!(config.endpoints[1].tls);
}

#[test]
fn enabled_transport_requires_an_absolute_executable() {
    assert_error(
        &with_version("[transports.webtunnel]\nenabled = true\n"),
        ConfigErrorKind::MissingField,
        "transports.webtunnel.executable",
    );
    assert_error(
        &with_version(
            "[transports.snowflake]\nenabled = true\nexecutable = \"snowflake-client\"\n",
        ),
        ConfigErrorKind::InvalidValue,
        "transports.snowflake.executable",
    );
    assert_error(
        &with_version("[transports.snowflake]\nexecutable = \"/opt/x\\u0007\"\n"),
        ConfigErrorKind::InvalidValue,
        "transports.snowflake.executable",
    );
}

#[test]
fn valid_enabled_transport_validates_but_is_not_started_by_parsing() {
    let config = Config::parse_str(&with_version(
        "[transports.webtunnel]\nenabled = true\nexecutable = \"/opt/webtunnel/client\"\n",
    ))
    .expect("an enabled transport with an executable is a valid configuration");
    assert!(config.transports.webtunnel.enabled);
    assert_eq!(
        config.transports.webtunnel.executable.as_deref(),
        Some("/opt/webtunnel/client")
    );
}

#[test]
fn selection_references_and_modes_are_checked() {
    let endpoint = "[[endpoints]]\nid = \"a\"\nhost = \"192.0.2.1\"\n";

    assert_error(
        &with_version(&format!(
            "{endpoint}[selection]\nmode = \"auto\"\npreferred = \"a\"\n"
        )),
        ConfigErrorKind::Conflict,
        "selection.preferred",
    );
    assert_error(
        &with_version(&format!(
            "{endpoint}[selection]\nmode = \"manual\"\nfallback_enabled = false\n"
        )),
        ConfigErrorKind::MissingField,
        "selection.preferred",
    );
    assert_error(
        &with_version(&format!(
            "{endpoint}[selection]\nmode = \"manual\"\npreferred = \"a\"\nfallback_enabled = true\n"
        )),
        ConfigErrorKind::Conflict,
        "selection.fallback_enabled",
    );
    assert_error(
        &with_version(&format!(
            "{endpoint}[selection]\nmode = \"prefer\"\npreferred = \"nope\"\n"
        )),
        ConfigErrorKind::Conflict,
        "selection.preferred",
    );
    assert_error(
        &with_version(&format!(
            "{endpoint}[selection]\nmode = \"prefer\"\npreferred = \"snowflake\"\n"
        )),
        ConfigErrorKind::Conflict,
        "selection.preferred",
    );

    let ok = Config::parse_str(&with_version(&format!(
        "{endpoint}[selection]\nmode = \"manual\"\npreferred = \"a\"\nfallback_enabled = false\n"
    )))
    .unwrap();
    assert_eq!(ok.selection.mode, SelectionMode::Manual);
    assert_eq!(ok.selection.preferred.as_deref(), Some("a"));
}

#[test]
fn preferred_transport_must_be_enabled() {
    let ok = Config::parse_str(&with_version(
        "[transports.webtunnel]\nenabled = true\nexecutable = \"/opt/w\"\n[selection]\nmode = \"prefer\"\npreferred = \"webtunnel\"\n",
    ));
    assert!(ok.is_ok(), "{ok:?}");
}

#[test]
fn strategy_parameters_are_checked_even_when_disabled() {
    assert_error(
        &with_version("[strategies.segmentation]\nmin_chunk_bytes = 600\nmax_chunk_bytes = 100\n"),
        ConfigErrorKind::Conflict,
        "strategies.segmentation.min_chunk_bytes",
    );
    assert_error(
        &with_version("[strategies.segmentation]\nmax_chunk_bytes = 0\n"),
        ConfigErrorKind::InvalidValue,
        "strategies.segmentation.max_chunk_bytes",
    );
    assert_error(
        &with_version("[strategies.padding]\nmax_overhead_percent = 101\n"),
        ConfigErrorKind::InvalidValue,
        "strategies.padding.max_overhead_percent",
    );
    assert_error(
        &with_version("[strategies.padding]\nenabled = true\nmax_padding_bytes = 0\n"),
        ConfigErrorKind::Conflict,
        "strategies.padding",
    );
}

#[test]
fn strategies_can_be_enabled_independently_and_validate() {
    let config = Config::parse_str(&with_version(
        "[strategies.sni]\nenabled = true\n[strategies.segmentation]\nenabled = true\n[strategies.padding]\nenabled = false\n",
    ))
    .unwrap();
    assert!(config.strategies.sni.enabled);
    assert!(config.strategies.segmentation.enabled);
    assert!(!config.strategies.padding.enabled);
}

#[test]
fn state_dir_must_be_absolute_when_set() {
    assert_error(
        &with_version("[paths]\nstate_dir = \"state\"\n"),
        ConfigErrorKind::InvalidValue,
        "paths.state_dir",
    );
    let ok = Config::parse_str(&with_version(
        "[paths]\nstate_dir = \"/var/lib/piyazche\"\n",
    ))
    .unwrap();
    assert_eq!(ok.paths.state_dir.as_deref(), Some("/var/lib/piyazche"));
}

#[test]
fn error_messages_do_not_echo_setting_values() {
    let secret = "hunter2-do-not-print";
    let texts = [
        format!("config_version = 1\n[logging]\nlevel = \"{secret}\"\n"),
        format!("config_version = 1\n[[endpoints]]\nid = \"a\"\nhost = \"{secret} x\"\n"),
        format!("config_version = 1\n[health]\nconnect_timeout_ms = \"{secret}\"\n"),
        format!("config_version = 1\n[transports.webtunnel]\nexecutable = \"{secret}\"\n"),
        format!("config_version = 1\n[logging]\nformat = \"{secret}\"\n"),
    ];
    for text in texts {
        if let Err(error) = Config::parse_str(&text) {
            assert!(!error.to_string().contains(secret), "leaked value: {error}");
        }
    }
}

#[test]
fn syntax_errors_carry_line_numbers() {
    let error = expect_error("config_version = 1\n\n[logging\nlevel = \"info\"\n");
    assert_eq!(error.kind(), ConfigErrorKind::Syntax);
    assert_eq!(error.line(), Some(3));
}

#[test]
fn load_reads_a_file_and_reports_missing_files_without_paths() {
    let dir = scratch_dir("load");
    let good = dir.join("good.toml");
    std::fs::write(&good, EXAMPLE).unwrap();
    assert!(Config::load(&good).is_ok());

    let missing = dir.join("missing-file-name.toml");
    let error = Config::load(&missing).unwrap_err();
    assert_eq!(error.kind(), ConfigErrorKind::Io);
    assert!(!error.to_string().contains("missing-file-name"));
    assert!(!error.to_string().contains(dir.to_string_lossy().as_ref()));
}

#[test]
fn load_rejects_oversized_and_non_utf8_files() {
    let dir = scratch_dir("limits");
    let big = dir.join("big.toml");
    let filler = "# ".to_string() + &"x".repeat(piyazche_config::MAX_CONFIG_BYTES);
    std::fs::write(&big, filler).unwrap();
    assert_eq!(
        Config::load(&big).unwrap_err().kind(),
        ConfigErrorKind::TooLarge
    );

    let bad = dir.join("bad.toml");
    std::fs::write(&bad, [0xff, 0xfe, b'a', b'=', b'1']).unwrap();
    assert_eq!(
        Config::load(&bad).unwrap_err().kind(),
        ConfigErrorKind::Syntax
    );
}

#[test]
fn programmatic_configs_are_held_to_the_same_rules() {
    let mut config = Config::default();
    config.health.connect_timeout_ms = 1;
    assert_eq!(
        config.validate().unwrap_err().kind(),
        ConfigErrorKind::InvalidValue
    );

    let config = Config {
        config_version: 9,
        ..Config::default()
    };
    assert_eq!(
        config.validate().unwrap_err().kind(),
        ConfigErrorKind::UnsupportedVersion
    );
}

fn scratch_dir(name: &str) -> PathBuf {
    let unique = format!(
        "piyazche-config-{name}-{}-{:?}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let dir = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
