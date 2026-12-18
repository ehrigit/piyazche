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
    assert!(!config.inbound.socks5.enabled);
    assert_eq!(config.inbound.socks5.listen_addr.to_string(), "127.0.0.1");
    assert_eq!(config.inbound.socks5.port, 1080);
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
    // A string array parses, but `logging` must be a table.
    assert_error(
        &with_version("logging = [\"info\"]\n"),
        ConfigErrorKind::InvalidValue,
        "logging",
    );
    // Arrays of non-strings are still rejected by the parser.
    let error = expect_error(&with_version("logging = [1, 2]\n"));
    assert_eq!(error.kind(), ConfigErrorKind::Syntax);
    assert!(error.message().contains("hold strings only"));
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
fn enabled_transports_require_their_required_fields() {
    // WebTunnel is dialled in process: it needs a wss_url, never an
    // executable (an `executable` key here is unknown, tested below).
    assert_error(
        &with_version("[transports.webtunnel]\nenabled = true\n"),
        ConfigErrorKind::MissingField,
        "transports.webtunnel.wss_url",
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
        "[transports.webtunnel]\nenabled = true\nwss_url = \"wss://tunnel.example.com/secret\"\n",
    ))
    .expect("an enabled transport with a wss_url is a valid configuration");
    assert!(config.transports.webtunnel.enabled);
    assert_eq!(
        config.transports.webtunnel.wss_url.as_deref(),
        Some("wss://tunnel.example.com/secret")
    );
    assert!(config.transports.webtunnel.ca_file.is_none());
}

#[test]
fn webtunnel_rejects_an_executable_key() {
    // The in-process transport has no executable; silently accepting the
    // old key would pretend an external adapter still exists.
    assert_error(
        &with_version(
            "[transports.webtunnel]\nenabled = true\nwss_url = \"wss://a.example/\"\nexecutable = \"/opt/w\"\n",
        ),
        ConfigErrorKind::UnknownField,
        "transports.webtunnel.executable",
    );
}

#[test]
fn wss_urls_are_validated_even_while_disabled() {
    for bad in [
        "ws://tunnel.example.com/",
        "http://tunnel.example.com/",
        "wss://",
        "wss://user@tunnel.example.com/",
        "wss://tunnel.example.com/#frag",
        "wss://tunnel.example.com:0/",
        "wss://tunnel.example.com:port/",
        "wss://host with space/",
    ] {
        assert_error(
            &with_version(&format!("[transports.webtunnel]\nwss_url = \"{bad}\"\n")),
            ConfigErrorKind::InvalidValue,
            "transports.webtunnel.wss_url",
        );
    }
}

#[test]
fn wss_urls_accept_the_documented_forms() {
    for good in [
        "wss://tunnel.example.com/secret",
        "wss://tunnel.example.com:8443/path?x=1",
        "wss://192.0.2.1/",
        "wss://[2001:db8::1]:9443/x",
        "wss://tunnel.example.com",
    ] {
        Config::parse_str(&with_version(&format!(
            "[transports.webtunnel]\nenabled = true\nwss_url = \"{good}\"\n"
        )))
        .unwrap_or_else(|error| panic!("{good} must be valid: {error}"));
    }
}

#[test]
fn ca_file_must_be_an_absolute_path() {
    assert_error(
        &with_version("[transports.webtunnel]\nca_file = \"relative.pem\"\n"),
        ConfigErrorKind::InvalidValue,
        "transports.webtunnel.ca_file",
    );
    Config::parse_str(&with_version(
        "[transports.webtunnel]\nca_file = \"/etc/ssl/extra.pem\"\n",
    ))
    .expect("an absolute ca_file is valid");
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
fn phase9_selection_bounds_are_validated() {
    // Every new bound refuses out-of-range values with its own key.
    for (body, key) in [
        (
            "[selection]\nmin_dwell_secs = 3601\n",
            "selection.min_dwell_secs",
        ),
        (
            "[selection]\nhysteresis_points = 101\n",
            "selection.hysteresis_points",
        ),
        (
            "[selection]\nmax_fallback_attempts = 0\n",
            "selection.max_fallback_attempts",
        ),
        (
            "[selection]\nmax_fallback_attempts = 9\n",
            "selection.max_fallback_attempts",
        ),
        (
            "[selection]\nfallback_backoff_ms = 60001\n",
            "selection.fallback_backoff_ms",
        ),
    ] {
        assert_error(&with_version(body), ConfigErrorKind::InvalidValue, key);
    }

    // In-range values parse and the defaults match the documented ones.
    let config = Config::parse_str(&with_version(
        "[selection]\nmin_dwell_secs = 5\nhysteresis_points = 0\nmax_fallback_attempts = 4\nfallback_backoff_ms = 100\n",
    ))
    .unwrap();
    assert_eq!(config.selection.min_dwell_secs, 5);
    assert_eq!(config.selection.hysteresis_points, 0);
    assert_eq!(config.selection.max_fallback_attempts, 4);
    assert_eq!(config.selection.fallback_backoff_ms, 100);

    let defaults = Config::parse_str(&with_version("")).unwrap();
    assert_eq!(defaults.selection.min_dwell_secs, 30);
    assert_eq!(defaults.selection.hysteresis_points, 10);
    assert_eq!(defaults.selection.max_fallback_attempts, 2);
    assert_eq!(defaults.selection.fallback_backoff_ms, 250);
}

#[test]
fn direct_is_a_valid_preferred_path() {
    // Phase 9: the direct path is always registered, so `preferred =
    // "direct"` resolves without an endpoint entry.
    let config = Config::parse_str(&with_version(
        "[selection]\nmode = \"manual\"\npreferred = \"direct\"\nfallback_enabled = false\n",
    ))
    .unwrap();
    assert_eq!(config.selection.preferred.as_deref(), Some("direct"));
    let config = Config::parse_str(&with_version(
        "[selection]\nmode = \"prefer\"\npreferred = \"direct\"\nfallback_enabled = true\n",
    ))
    .unwrap();
    assert_eq!(config.selection.preferred.as_deref(), Some("direct"));
}

#[test]
fn preferred_transport_must_be_enabled() {
    let ok = Config::parse_str(&with_version(
        "[transports.webtunnel]\nenabled = true\nwss_url = \"wss://tunnel.example.com/\"\n[selection]\nmode = \"prefer\"\npreferred = \"webtunnel\"\n",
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
        format!("config_version = 1\n[transports.webtunnel]\nwss_url = \"http://{secret}\"\n"),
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

// ---- inbound.socks5 and outbound (Phase 2) ----

#[test]
fn socks5_listener_is_disabled_and_loopback_by_default() {
    let config = Config::parse_str("config_version = 1\n").unwrap();
    assert!(!config.inbound.socks5.enabled);
    assert_eq!(config.inbound.socks5.listen_addr.to_string(), "127.0.0.1");
    assert_eq!(config.inbound.socks5.port, 1080);
    assert_eq!(config.inbound.socks5.max_connections, 64);
    assert_eq!(config.outbound.connect_timeout_ms, 10_000);
}

#[test]
fn valid_socks5_section_is_parsed_in_full() {
    let config = Config::parse_str(&with_version(
        "[inbound.socks5]\nenabled = true\nlisten_addr = \"::1\"\nport = 9050\nmax_connections = 8\nhandshake_timeout_ms = 2000\nidle_timeout_secs = 60\n[outbound]\nconnect_timeout_ms = 1500\n",
    ))
    .unwrap();
    let s = &config.inbound.socks5;
    assert!(s.enabled);
    assert_eq!(s.listen_addr.to_string(), "::1");
    assert_eq!(s.port, 9050);
    assert_eq!(s.max_connections, 8);
    assert_eq!(s.handshake_timeout_ms, 2000);
    assert_eq!(s.idle_timeout_secs, 60);
    assert_eq!(config.outbound.connect_timeout_ms, 1500);
}

#[test]
fn loopback_addresses_are_accepted_in_both_families() {
    for addr in ["127.0.0.1", "127.8.9.10", "::1"] {
        let text = with_version(&format!("[inbound.socks5]\nlisten_addr = \"{addr}\"\n"));
        Config::parse_str(&text).unwrap_or_else(|e| panic!("{addr} rejected: {e}"));
    }
}

#[test]
fn public_and_unspecified_listen_addresses_are_refused() {
    for addr in [
        "0.0.0.0",
        "192.168.1.10",
        "10.0.0.1",
        "::",
        "2001:db8::1",
        "8.8.8.8",
    ] {
        let text = with_version(&format!(
            "[inbound.socks5]\nenabled = true\nlisten_addr = \"{addr}\"\n"
        ));
        assert_error(
            &text,
            ConfigErrorKind::InvalidValue,
            "inbound.socks5.listen_addr",
        );
    }
}

#[test]
fn listen_address_must_be_an_ip_literal_and_is_not_echoed() {
    for value in [
        "localhost",
        "example.com",
        "127.0.0.1:1080",
        "not an address",
    ] {
        let text = with_version(&format!("[inbound.socks5]\nlisten_addr = \"{value}\"\n"));
        let error = expect_error(&text);
        assert_eq!(error.kind(), ConfigErrorKind::InvalidValue, "{value}");
        assert_eq!(error.key(), Some("inbound.socks5.listen_addr"));
        assert!(!error.to_string().contains(value), "value echoed: {error}");
    }
}

#[test]
fn socks5_port_must_be_a_valid_tcp_port() {
    assert_error(
        &with_version("[inbound.socks5]\nport = 0\n"),
        ConfigErrorKind::InvalidValue,
        "inbound.socks5.port",
    );
    assert_error(
        &with_version("[inbound.socks5]\nport = 65536\n"),
        ConfigErrorKind::InvalidValue,
        "inbound.socks5.port",
    );
    assert_error(
        &with_version("[inbound.socks5]\nport = -1\n"),
        ConfigErrorKind::InvalidValue,
        "inbound.socks5.port",
    );
    Config::parse_str(&with_version("[inbound.socks5]\nport = 65535\n")).unwrap();
    Config::parse_str(&with_version("[inbound.socks5]\nport = 1\n")).unwrap();
}

#[test]
fn socks5_numeric_limits_are_enforced() {
    let cases = [
        ("max_connections = 0", "inbound.socks5.max_connections"),
        ("max_connections = 1025", "inbound.socks5.max_connections"),
        (
            "handshake_timeout_ms = 99",
            "inbound.socks5.handshake_timeout_ms",
        ),
        (
            "handshake_timeout_ms = 60001",
            "inbound.socks5.handshake_timeout_ms",
        ),
        ("idle_timeout_secs = 9", "inbound.socks5.idle_timeout_secs"),
        (
            "idle_timeout_secs = 3601",
            "inbound.socks5.idle_timeout_secs",
        ),
    ];
    for (line, key) in cases {
        assert_error(
            &with_version(&format!("[inbound.socks5]\n{line}\n")),
            ConfigErrorKind::InvalidValue,
            key,
        );
    }
}

#[test]
fn outbound_connect_timeout_is_bounded() {
    assert_error(
        &with_version("[outbound]\nconnect_timeout_ms = 50\n"),
        ConfigErrorKind::InvalidValue,
        "outbound.connect_timeout_ms",
    );
    assert_error(
        &with_version("[outbound]\nconnect_timeout_ms = 60001\n"),
        ConfigErrorKind::InvalidValue,
        "outbound.connect_timeout_ms",
    );
}

#[test]
fn unknown_inbound_and_outbound_fields_are_rejected() {
    assert_error(
        &with_version("[inbound.socks5]\nlisten_port = 1080\n"),
        ConfigErrorKind::UnknownField,
        "inbound.socks5.listen_port",
    );
    assert_error(
        &with_version("[inbound.http]\nenabled = true\n"),
        ConfigErrorKind::UnknownField,
        "inbound.http",
    );
    assert_error(
        &with_version("[inbound]\nsocks4 = true\n"),
        ConfigErrorKind::UnknownField,
        "inbound.socks4",
    );
    assert_error(
        &with_version("[outbound]\nretries = 3\n"),
        ConfigErrorKind::UnknownField,
        "outbound.retries",
    );
}

#[test]
fn wrong_types_for_socks5_settings_are_rejected() {
    assert_error(
        &with_version("[inbound.socks5]\nenabled = \"yes\"\n"),
        ConfigErrorKind::InvalidValue,
        "inbound.socks5.enabled",
    );
    assert_error(
        &with_version("[inbound.socks5]\nport = \"1080\"\n"),
        ConfigErrorKind::InvalidValue,
        "inbound.socks5.port",
    );
}

#[test]
fn phase_one_configuration_files_still_load_unchanged() {
    // A file written for Phase 1 must produce the same model in Phase 2,
    // with the new section taking its defaults.
    let phase_one = r#"config_version = 1

[logging]
level = "debug"
format = "json"

[transports.webtunnel]
enabled = false

[[endpoints]]
id = "primary"
host = "relay.example.net"
port = 443

[selection]
mode = "auto"
"#;
    let config = Config::parse_str(phase_one).expect("Phase 1 file must still validate");
    assert_eq!(config.logging.level, LogLevel::Debug);
    assert_eq!(config.endpoints.len(), 1);
    assert!(!config.inbound.socks5.enabled);
    assert_eq!(config.inbound.socks5.port, 1080);
}

#[test]
fn programmatic_socks5_config_is_held_to_the_same_loopback_rule() {
    let mut config = Config::default();
    config.inbound.socks5.listen_addr = "0.0.0.0".parse().unwrap();
    let error = config
        .validate()
        .expect_err("public listener must be refused");
    assert_eq!(error.key(), Some("inbound.socks5.listen_addr"));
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

#[test]
fn phase4_limits_accept_exactly_their_documented_bounds() {
    for line in [
        "[inbound.socks5]\nmax_connections = 1\n",
        "[inbound.socks5]\nmax_connections = 1024\n",
        "[inbound.socks5]\nhandshake_timeout_ms = 100\n",
        "[inbound.socks5]\nhandshake_timeout_ms = 60000\n",
        "[inbound.socks5]\nidle_timeout_secs = 10\n",
        "[inbound.socks5]\nidle_timeout_secs = 3600\n",
        "[outbound]\nconnect_timeout_ms = 100\n",
        "[outbound]\nconnect_timeout_ms = 60000\n",
        "[diagnostics]\nmax_events = 1\n",
        "[diagnostics]\nmax_events = 10000\n",
    ] {
        Config::parse_str(&with_version(line))
            .unwrap_or_else(|e| panic!("boundary {line:?} must be accepted: {e:?}"));
    }
}

#[test]
fn max_events_zero_is_rejected_and_the_default_is_conservative() {
    assert_error(
        &with_version("[diagnostics]\nmax_events = 0\n"),
        ConfigErrorKind::InvalidValue,
        "diagnostics.max_events",
    );
    let defaults = Config::parse_str("config_version = 1\n").unwrap();
    assert_eq!(defaults.diagnostics.max_events, 256);
    assert_eq!(defaults.inbound.socks5.max_connections, 64);
    assert_eq!(defaults.inbound.socks5.handshake_timeout_ms, 10_000);
    assert_eq!(defaults.inbound.socks5.idle_timeout_secs, 300);
    assert_eq!(defaults.outbound.connect_timeout_ms, 10_000);
}

#[test]
fn a_version_1_file_without_phase4_keys_keeps_its_phase3_meaning() {
    // Phase 3 strategy and selection keys parse unchanged alongside the defaults.
    let text = "config_version = 1\n[strategies.segmentation]\nenabled = false\nfragment_size = 32\n[selection]\nunsupported_combination = \"reject\"\n";
    let config = Config::parse_str(text).expect("version 1 file must still load");
    assert_eq!(config.config_version, 1);
    assert_eq!(config.inbound.socks5.max_connections, 64);
    assert_eq!(config.diagnostics.max_events, 256);
}

#[test]
fn arti_defaults_are_disabled_and_use_arti_owned_locations() {
    let config =
        Config::parse_str(&with_version("[transports.arti]\nenabled = true\n")).expect("valid");
    assert!(config.transports.arti.enabled);
    // No state_dir: Arti resolves its own OS-conventional locations.
    assert!(config.transports.arti.state_dir.is_none());
    assert_eq!(
        config.transports.arti.worker_threads,
        piyazche_config::DEFAULT_ARTI_WORKER_THREADS
    );
    assert!(!Config::default().transports.arti.enabled);
}

#[test]
fn arti_rejects_unknown_keys() {
    assert_error(
        &with_version("[transports.arti]\nproxy_endpoint = \"127.0.0.1:9150\"\n"),
        ConfigErrorKind::UnknownField,
        "transports.arti.proxy_endpoint",
    );
    // `bridges` is a known key now, but a plain string is not an array of lines.
    assert_error(
        &with_version("[transports.arti]\nbridges = \"Bridge 192.0.2.1:443\"\n"),
        ConfigErrorKind::InvalidValue,
        "transports.arti.bridges",
    );
}

#[test]
fn arti_state_dir_must_be_absolute_and_is_never_echoed() {
    let planted = "planted-secret-relative-state";
    let error = expect_error(&with_version(&format!(
        "[transports.arti]\nstate_dir = \"{planted}\"\n"
    )));
    assert_eq!(error.kind(), ConfigErrorKind::InvalidValue);
    assert_eq!(error.key(), Some("transports.arti.state_dir"));
    assert!(
        !error.to_string().contains(planted),
        "config error echoed the configured path: {error}"
    );
    Config::parse_str(&with_version(
        "[transports.arti]\nstate_dir = \"/var/lib/piyazche/arti\"\n",
    ))
    .expect("an absolute state_dir is valid");
}

#[test]
fn arti_worker_threads_are_bounded() {
    for bad in [0, 17] {
        assert_error(
            &with_version(&format!("[transports.arti]\nworker_threads = {bad}\n")),
            ConfigErrorKind::InvalidValue,
            "transports.arti.worker_threads",
        );
    }
    for good in [1, 16] {
        Config::parse_str(&with_version(&format!(
            "[transports.arti]\nworker_threads = {good}\n"
        )))
        .unwrap_or_else(|error| panic!("{good} must be valid: {error}"));
    }
}

/// A fictitious WebTunnel bridge line used across the Arti bridge tests.
/// 192.0.2.0/24 is TEST-NET-1 (documentation range): it must never be a
/// real, routable bridge.
const ARTIFACT_BRIDGE_LINE: &str = "Bridge webtunnel 192.0.2.55:443 \
    0123456789ABCDEF0123456789ABCDEF01234567 \
    url=https://example.invalid/tunnel ver=1.0.0";

fn arti_with_bridge_and_pt(pt_table: &str) -> String {
    format!("[transports.arti]\nenabled = true\nbridges = [\"{ARTIFACT_BRIDGE_LINE}\"]\n{pt_table}")
}

#[test]
fn arti_managed_pt_transport_with_bridge_parses_and_stays_secret() {
    let config = Config::parse_str(&with_version(&arti_with_bridge_and_pt(
        "[[transports.arti.pt_transports]]\n\
         protocols = [\"webtunnel\"]\n\
         path = \"/usr/local/bin/lyrebird\"\n\
         arguments = [\"-transport\", \"webtunnel\"]\n\
         run_on_startup = true\n",
    )))
    .expect("managed PT transport with a bridge is valid");
    let arti = &config.transports.arti;
    assert_eq!(arti.bridges.len(), 1);
    assert_eq!(arti.pt_transports.len(), 1);
    let transport = &arti.pt_transports[0];
    assert_eq!(transport.protocols, ["webtunnel"]);
    assert_eq!(transport.path.as_deref(), Some("/usr/local/bin/lyrebird"));
    assert!(transport.proxy_addr.is_none());
    assert_eq!(transport.arguments, ["-transport", "webtunnel"]);
    assert!(transport.run_on_startup);
    // Neither the bridge line nor the binary path may reach `Debug`.
    let debug = format!("{config:?}");
    assert!(
        !debug.contains("example.invalid") && !debug.contains("lyrebird"),
        "Debug output leaked bridge or path material: {debug}"
    );
}

#[test]
fn arti_unmanaged_pt_transport_parses() {
    let config = Config::parse_str(&with_version(&arti_with_bridge_and_pt(
        "[[transports.arti.pt_transports]]\n\
         protocols = [\"webtunnel\"]\n\
         proxy_addr = \"127.0.0.1:11080\"\n",
    )))
    .expect("unmanaged loopback PT transport with a bridge is valid");
    let transport = &config.transports.arti.pt_transports[0];
    assert!(transport.path.is_none());
    assert_eq!(transport.proxy_addr.as_deref(), Some("127.0.0.1:11080"));
    assert!(transport.arguments.is_empty());
    assert!(!transport.run_on_startup);
}

#[test]
fn arti_pt_transports_require_a_bridge() {
    assert_error(
        &with_version(
            "[[transports.arti.pt_transports]]\n\
             protocols = [\"webtunnel\"]\n\
             path = \"/usr/local/bin/lyrebird\"\n",
        ),
        ConfigErrorKind::InvalidValue,
        "transports.arti.pt_transports",
    );
}

#[test]
fn arti_pt_transport_needs_exactly_one_of_path_or_proxy_addr() {
    assert_error(
        &with_version(&arti_with_bridge_and_pt(
            "[[transports.arti.pt_transports]]\n\
             protocols = [\"webtunnel\"]\n\
             path = \"/usr/local/bin/lyrebird\"\n\
             proxy_addr = \"127.0.0.1:11080\"\n",
        )),
        ConfigErrorKind::InvalidValue,
        "transports.arti.pt_transports[1]",
    );
    assert_error(
        &with_version(&arti_with_bridge_and_pt(
            "[[transports.arti.pt_transports]]\nprotocols = [\"webtunnel\"]\n",
        )),
        ConfigErrorKind::InvalidValue,
        "transports.arti.pt_transports[1]",
    );
}

#[test]
fn arti_pt_managed_path_must_be_absolute_and_is_never_echoed() {
    let planted = "planted-secret-relative-pt";
    let error = expect_error(&with_version(&arti_with_bridge_and_pt(&format!(
        "[[transports.arti.pt_transports]]\n\
         protocols = [\"webtunnel\"]\n\
         path = \"{planted}\"\n"
    ))));
    assert_eq!(error.kind(), ConfigErrorKind::InvalidValue);
    assert_eq!(error.key(), Some("transports.arti.pt_transports[1].path"));
    assert!(
        !error.to_string().contains(planted),
        "config error echoed the configured path: {error}"
    );
}

#[test]
fn arti_pt_proxy_addr_must_be_a_loopback_ip_with_a_port() {
    for bad in [
        "192.0.2.9:11080",
        "localhost:11080",
        "127.0.0.1:0",
        "127.0.0.1",
    ] {
        assert_error(
            &with_version(&arti_with_bridge_and_pt(&format!(
                "[[transports.arti.pt_transports]]\n\
                 protocols = [\"webtunnel\"]\n\
                 proxy_addr = \"{bad}\"\n"
            ))),
            ConfigErrorKind::InvalidValue,
            "transports.arti.pt_transports[1].proxy_addr",
        );
    }
}

#[test]
fn arti_pt_protocols_are_required_and_unique() {
    // Missing protocols entirely.
    assert_error(
        &with_version(&arti_with_bridge_and_pt(
            "[[transports.arti.pt_transports]]\npath = \"/usr/local/bin/lyrebird\"\n",
        )),
        ConfigErrorKind::InvalidValue,
        "transports.arti.pt_transports[1].protocols",
    );
    // The same protocol claimed by two transports (Arti would silently
    // let the last one win; the schema refuses instead).
    assert_error(
        &with_version(&arti_with_bridge_and_pt(
            "[[transports.arti.pt_transports]]\n\
             protocols = [\"webtunnel\"]\n\
             path = \"/usr/local/bin/lyrebird\"\n\
             [[transports.arti.pt_transports]]\n\
             protocols = [\"webtunnel\"]\n\
             proxy_addr = \"127.0.0.1:11080\"\n",
        )),
        ConfigErrorKind::InvalidValue,
        "transports.arti.pt_transports[2].protocols",
    );
    // Characters outside the protocol-name set.
    assert_error(
        &with_version(&arti_with_bridge_and_pt(
            "[[transports.arti.pt_transports]]\n\
             protocols = [\"web tunnel\"]\n\
             path = \"/usr/local/bin/lyrebird\"\n",
        )),
        ConfigErrorKind::InvalidValue,
        "transports.arti.pt_transports[1].protocols",
    );
}

#[test]
fn arti_pt_managed_only_keys_require_a_path() {
    assert_error(
        &with_version(&arti_with_bridge_and_pt(
            "[[transports.arti.pt_transports]]\n\
             protocols = [\"webtunnel\"]\n\
             proxy_addr = \"127.0.0.1:11080\"\n\
             arguments = [\"-transport\", \"webtunnel\"]\n",
        )),
        ConfigErrorKind::InvalidValue,
        "transports.arti.pt_transports[1].arguments",
    );
    assert_error(
        &with_version(&arti_with_bridge_and_pt(
            "[[transports.arti.pt_transports]]\n\
             protocols = [\"webtunnel\"]\n\
             proxy_addr = \"127.0.0.1:11080\"\n\
             run_on_startup = true\n",
        )),
        ConfigErrorKind::InvalidValue,
        "transports.arti.pt_transports[1].run_on_startup",
    );
}

#[test]
fn arti_bridge_lines_must_be_nonempty_single_lines_and_are_never_echoed() {
    assert_error(
        &with_version("[transports.arti]\nbridges = [\"\"]\n"),
        ConfigErrorKind::InvalidValue,
        "transports.arti.bridges",
    );
    // A tab inside the line (via the TOML `\t` escape) is a control
    // character: rejected without echoing any of the line.
    let planted = "planted-bridge-secret";
    let error = expect_error(&with_version(&format!(
        "[transports.arti]\nbridges = [\"Bridge\\t192.0.2.1:443 {planted}\"]\n"
    )));
    assert_eq!(error.kind(), ConfigErrorKind::InvalidValue);
    assert_eq!(error.key(), Some("transports.arti.bridges"));
    assert!(
        !error.to_string().contains(planted),
        "config error echoed the bridge line: {error}"
    );
}

#[test]
fn arti_name_is_reserved_against_endpoint_ids() {
    assert_error(
        &with_version("[[endpoints]]\nid = \"arti\"\nhost = \"192.0.2.1\"\n"),
        ConfigErrorKind::Conflict,
        "endpoints[1].id",
    );
}

#[test]
fn arti_preferred_requires_the_transport_enabled() {
    assert_error(
        &with_version("[selection]\nmode = \"manual\"\npreferred = \"arti\"\n"),
        ConfigErrorKind::Conflict,
        "selection.preferred",
    );
    Config::parse_str(&with_version(
        "[transports.arti]\nenabled = true\n[selection]\nmode = \"manual\"\npreferred = \"arti\"\nfallback_enabled = false\n",
    ))
    .expect("an enabled Arti transport may be preferred");
}
