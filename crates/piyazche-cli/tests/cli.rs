//! End-to-end tests that run the real `piyazche` binary.
//!
//! These cover exit codes, stdout/stderr separation, validation before any
//! side effect, and redaction in every output channel.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const EXAMPLE: &str = include_str!("../../../config/example.toml");

/// Exit codes from `piyazche_core::ErrorCategory`.
const OK: i32 = 0;
const USAGE: i32 = 2;
const CONFIG: i32 = 3;
const NOT_IMPLEMENTED: i32 = 4;
const UNAVAILABLE: i32 = 5;

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "piyazche-cli-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        Self { dir }
    }

    fn file(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.dir.join(name);
        std::fs::write(&path, contents).expect("write config");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn piyazche(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_piyazche"))
        .args(args)
        .env_remove("PREFIX")
        .output()
        .expect("run piyazche")
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("process exited normally")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("utf-8 test path")
}

fn with_version(body: &str) -> String {
    format!("config_version = 1\n{body}")
}

#[test]
fn help_lists_every_command_and_states_the_run_exit_codes() {
    let output = piyazche(&["--help"]);
    assert_eq!(code(&output), OK);
    let text = stdout(&output);
    for needle in [
        "config validate",
        "status",
        "check",
        "run",
        "diagnostics",
        "inbound.socks5",
        "EXIT CODES",
    ] {
        assert!(text.contains(needle), "help is missing `{needle}`:\n{text}");
    }
}

#[test]
fn version_prints_the_package_version_exactly() {
    let output = piyazche(&["--version"]);
    assert_eq!(code(&output), OK);
    assert_eq!(
        stdout(&output),
        format!("piyazche {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert!(stderr(&output).is_empty());
}

#[test]
fn usage_errors_exit_with_usage_code_and_print_nothing_to_stdout() {
    for args in [
        vec![],
        vec!["frobnicate"],
        vec!["status", "--bogus"],
        vec!["config"],
    ] {
        let output = piyazche(&args);
        assert_eq!(code(&output), USAGE, "args {args:?}");
        assert!(stdout(&output).is_empty(), "args {args:?}");
        assert!(stderr(&output).contains("piyazche:"), "args {args:?}");
    }
}

#[test]
fn format_is_refused_for_run_because_it_has_no_structured_output() {
    let output = piyazche(&["run", "--format", "json"]);
    assert_eq!(code(&output), USAGE);
}

#[test]
fn config_validate_accepts_the_example_file() {
    let scratch = Scratch::new("example");
    let path = scratch.file("example.toml", EXAMPLE);
    let output = piyazche(&["config", "validate", "--config", path_str(&path)]);
    assert_eq!(code(&output), OK, "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "configuration valid: example.toml (config_version 1)\n"
    );
    assert!(stderr(&output).is_empty(), "default logging must be quiet");
}

#[test]
fn config_validate_json_reports_status_as_json() {
    let scratch = Scratch::new("json-valid");
    let path = scratch.file("ok.toml", &with_version(""));
    let output = piyazche(&[
        "config",
        "validate",
        "--config",
        path_str(&path),
        "--format",
        "json",
    ]);
    assert_eq!(code(&output), OK);
    assert_eq!(
        stdout(&output),
        "{\"status\":\"valid\",\"source\":\"ok.toml\",\"config_version\":1}\n"
    );
}

#[test]
fn invalid_configuration_exits_3_with_message_on_stderr_only() {
    let scratch = Scratch::new("invalid");
    let path = scratch.file("bad.toml", &with_version("surprise = true\n"));
    let output = piyazche(&["config", "validate", "--config", path_str(&path)]);
    assert_eq!(code(&output), CONFIG);
    assert!(stdout(&output).is_empty());
    let err = stderr(&output);
    assert!(err.contains("unknown field"), "{err}");
    assert!(err.contains("surprise"), "{err}");
    assert!(err.contains("line 2"), "{err}");
}

#[test]
fn invalid_configuration_json_is_machine_readable_on_stdout() {
    let scratch = Scratch::new("invalid-json");
    let path = scratch.file("bad.toml", "config_version = 7\n");
    let output = piyazche(&[
        "config",
        "validate",
        "--config",
        path_str(&path),
        "--format",
        "json",
    ]);
    assert_eq!(code(&output), CONFIG);
    let text = stdout(&output);
    assert!(text.contains("\"status\":\"invalid\""), "{text}");
    assert!(text.contains("\"kind\":\"unsupported_version\""), "{text}");
    assert!(text.contains("\"key\":\"config_version\""), "{text}");
}

#[test]
fn unsupported_schema_version_is_rejected_before_anything_runs() {
    let scratch = Scratch::new("version");
    let path = scratch.file("v2.toml", "config_version = 2\n");
    for command in [
        vec!["config", "validate"],
        vec!["status"],
        vec!["check"],
        vec!["run"],
    ] {
        let mut args = command.clone();
        args.push("--config");
        args.push(path_str(&path));
        let output = piyazche(&args);
        assert_eq!(code(&output), CONFIG, "command {command:?}");
        assert!(
            stderr(&output).contains("unsupported config_version 2"),
            "{command:?}"
        );
    }
}

#[test]
fn run_without_an_enabled_inbound_service_starts_nothing_and_exits_5() {
    let scratch = Scratch::new("run");
    let path = scratch.file("example.toml", &with_version(""));
    let output = piyazche(&["run", "--config", path_str(&path)]);
    assert_eq!(code(&output), UNAVAILABLE);
    assert!(stdout(&output).is_empty(), "{}", stdout(&output));
    assert!(
        stderr(&output).contains("no inbound service is enabled"),
        "{}",
        stderr(&output)
    );
    assert!(!stderr(&output).contains("listening"));
}

#[test]
fn run_still_validates_first_and_reports_configuration_errors() {
    let scratch = Scratch::new("run-invalid");
    let path = scratch.file(
        "bad.toml",
        &with_version("[health]\nconnect_timeout_ms = 1\n"),
    );
    let output = piyazche(&["run", "--config", path_str(&path)]);
    assert_eq!(code(&output), CONFIG);
    assert!(!stderr(&output).contains("not implemented"));
}

#[test]
fn status_defaults_show_every_module_disabled() {
    let output = piyazche(&["status"]);
    assert_eq!(code(&output), OK, "stderr: {}", stderr(&output));
    let text = stdout(&output);
    for line in [
        "transports.webtunnel (transport): disabled",
        "transports.snowflake (transport): disabled",
        "strategies.sni (strategy): disabled",
        "strategies.segmentation (strategy): disabled",
        "strategies.padding (strategy): disabled",
        "inbound.socks5: disabled",
        "outbound: direct TCP only",
    ] {
        assert!(text.contains(line), "missing `{line}` in:\n{text}");
    }
}

#[test]
fn status_json_lists_modules_with_stable_keys() {
    let output = piyazche(&["status", "--format", "json"]);
    assert_eq!(code(&output), OK);
    let text = stdout(&output);
    assert!(
        text.starts_with('{') && text.trim_end().ends_with('}'),
        "{text}"
    );
    assert!(
        text.contains("\"config_path\":\"transports.webtunnel\""),
        "{text}"
    );
    assert!(text.contains("\"state\":\"disabled\""), "{text}");
    assert!(
        text.contains(
            "\"inbound_socks5\":{\"enabled\":false,\"listen_addr\":\"127.0.0.1\",\"port\":1080}"
        ),
        "{text}"
    );
    assert!(text.contains("\"outbound\":\"direct_tcp\""), "{text}");
}

#[test]
fn enabled_webtunnel_is_reported_as_implemented() {
    // The in-process webtunnel bridge exists in this build; status must say
    // so instead of "enabled-not-implemented" (snowflake still says that).
    let scratch = Scratch::new("enabled");
    let path = scratch.file(
        "enabled.toml",
        &with_version(
            "[transports.webtunnel]\nenabled = true\nwss_url = \"wss://tunnel.example.com/secret\"\n",
        ),
    );
    let output = piyazche(&["status", "--config", path_str(&path)]);
    assert_eq!(code(&output), OK);
    assert!(
        stdout(&output).contains("transports.webtunnel (transport): enabled-implemented"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn check_fails_with_not_implemented_when_a_module_is_enabled() {
    let scratch = Scratch::new("check-enabled");
    let exe = scratch.dir.join("snowflake-client");
    let path = scratch.file(
        "enabled.toml",
        &with_version(&format!(
            "[transports.snowflake]\nenabled = true\nexecutable = \"{}\"\n",
            path_str(&exe)
        )),
    );
    let output = piyazche(&["check", "--config", path_str(&path)]);
    assert_eq!(code(&output), NOT_IMPLEMENTED);
    let text = stdout(&output);
    assert!(text.contains("result: not implemented"), "{text}");
    assert!(text.contains("transports.snowflake"), "{text}");
}

#[test]
fn check_passes_for_disabled_modules_but_says_no_runtime_checks_ran() {
    let scratch = Scratch::new("check-ok");
    // The listener is disabled explicitly, so no bind test is made. The
    // example file enables it and is covered by the run_socks5 tests.
    let path = scratch.file(
        "disabled.toml",
        &with_version("[inbound.socks5]\nenabled = false\n"),
    );
    let output = piyazche(&["check", "--config", path_str(&path)]);
    assert_eq!(code(&output), OK);
    let text = stdout(&output);
    assert!(text.contains("no runtime checks were performed"), "{text}");
    // Contract preserved: `check` performs no external requests. Phase 9
    // wording now says where probing does happen (under `run`).
    assert!(
        text.contains("endpoint connectivity checks: not run by check"),
        "{text}"
    );
    assert!(text.contains("health probes run under `run`"), "{text}");
}

#[test]
fn diagnostics_json_is_a_sanitized_report_with_a_run_id() {
    let output = piyazche(&["diagnostics", "--format", "json"]);
    assert_eq!(code(&output), OK, "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(
        text.starts_with(
            "{\"schema\":\"piyazche.diagnostics\",\"schema_version\":1,\"run_id\":\"run-"
        ),
        "{text}"
    );
    for key in [
        "\"platform\":",
        "\"modules\":",
        "\"limitations\":",
        "\"events\":",
    ] {
        assert!(text.contains(key), "missing {key}");
    }
    assert!(
        !text.contains('\n') || text.trim_end().lines().count() == 1,
        "JSON must be one line"
    );
}

#[test]
fn diagnostics_text_is_available_by_default() {
    let output = piyazche(&["diagnostics"]);
    assert_eq!(code(&output), OK);
    let text = stdout(&output);
    assert!(text.contains("diagnostic report"), "{text}");
    assert!(text.contains("config: valid (defaults"), "{text}");
}

#[test]
fn diagnostics_never_reveal_endpoint_hosts_or_paths() {
    let scratch = Scratch::new("redact");
    let host = "secret-internal-host.invalid";
    let path = scratch.file(
        "private-name.toml",
        &with_version(&format!(
            "[[endpoints]]\nid = \"lab\"\nhost = \"{host}\"\nport = 8443\n"
        )),
    );
    let report = piyazche(&[
        "diagnostics",
        "--format",
        "json",
        "--config",
        path_str(&path),
    ]);
    assert_eq!(code(&report), OK);
    let json = stdout(&report);
    assert!(!json.contains(host), "host leaked: {json}");
    assert!(
        !json.contains(path_str(&scratch.dir)),
        "directory leaked: {json}"
    );
    assert!(json.contains("\"source\":\"private-name.toml\""), "{json}");
    assert!(json.contains("\"endpoints_configured\":1"), "{json}");

    let status = piyazche(&["status", "--config", path_str(&path)]);
    assert_eq!(code(&status), OK);
    assert!(!stdout(&status).contains(host));
    assert!(!stderr(&status).contains(host));
}

#[test]
fn diagnostics_reports_invalid_configuration_and_exits_3() {
    let scratch = Scratch::new("diag-invalid");
    let path = scratch.file("bad.toml", &with_version("[logging]\nlevel = \"loud\"\n"));
    let output = piyazche(&[
        "diagnostics",
        "--format",
        "json",
        "--config",
        path_str(&path),
    ]);
    assert_eq!(code(&output), CONFIG);
    let text = stdout(&output);
    assert!(text.contains("\"status\":\"invalid\""), "{text}");
    assert!(text.contains("\"key\":\"logging.level\""), "{text}");
    assert!(text.contains("\"selection\":null"), "{text}");
}

#[test]
fn secrets_placed_in_a_value_never_reach_any_output() {
    let scratch = Scratch::new("secret-value");
    let secret = "PLANTED-SECRET-7f3a";
    let path = scratch.file(
        "secret.toml",
        &with_version(&format!("[logging]\nformat = \"{secret}\"\n")),
    );
    for args in [
        vec!["config", "validate", "--config", path_str(&path)],
        vec!["status", "--config", path_str(&path)],
        vec!["diagnostics", "--config", path_str(&path)],
        vec![
            "diagnostics",
            "--format",
            "json",
            "--config",
            path_str(&path),
        ],
    ] {
        let output = piyazche(&args);
        let combined = format!("{}{}", stdout(&output), stderr(&output));
        assert!(
            !combined.contains(secret),
            "leaked via {args:?}: {combined}"
        );
    }
}

#[test]
fn logging_format_and_level_come_from_configuration() {
    let scratch = Scratch::new("logging");
    let path = scratch.file(
        "debug.toml",
        &with_version("[logging]\nlevel = \"debug\"\nformat = \"json\"\n"),
    );
    let output = piyazche(&["status", "--config", path_str(&path)]);
    assert_eq!(code(&output), OK);
    let err = stderr(&output);
    assert!(!err.is_empty(), "debug logging should emit events");
    for line in err.lines() {
        assert!(line.starts_with("{\"ts\":\""), "not JSON: {line}");
        assert!(line.contains("\"run_id\":\"run-"), "{line}");
    }
    assert!(err.contains("\"event\":\"config.loaded\""), "{err}");
}

#[test]
fn text_logs_go_to_stderr_and_include_run_id() {
    let scratch = Scratch::new("text-log");
    let path = scratch.file(
        "trace.toml",
        &with_version("[logging]\nlevel = \"debug\"\n"),
    );
    let output = piyazche(&["status", "--config", path_str(&path)]);
    let err = stderr(&output);
    assert!(
        err.contains("event=config.loaded") || err.contains("config.loaded"),
        "{err}"
    );
    assert!(err.contains("run_id=run-"), "{err}");
    assert!(
        !stdout(&output).contains("run_id=run-"),
        "logs must not pollute stdout"
    );
}

#[test]
fn missing_configuration_file_is_a_config_error_without_its_path() {
    let scratch = Scratch::new("missing");
    let missing = scratch.dir.join("does-not-exist-anywhere.toml");
    let output = piyazche(&["config", "validate", "--config", path_str(&missing)]);
    assert_eq!(code(&output), CONFIG);
    let err = stderr(&output);
    assert!(err.contains("file not found"), "{err}");
    assert!(!err.contains(path_str(&scratch.dir)), "path leaked: {err}");
}

#[cfg(unix)]
#[test]
fn validation_failure_prevents_any_external_process_from_starting() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("no-spawn");
    let marker = scratch.dir.join("marker-started");
    let script = scratch.dir.join("fake-transport");
    std::fs::write(
        &script,
        format!("#!/bin/sh\ntouch '{}'\n", path_str(&marker)),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Valid executable reference, but an invalid setting elsewhere. Snowflake
    // is the transport that still names an external executable.
    let config = with_version(&format!(
        "[transports.snowflake]\nenabled = true\nexecutable = \"{}\"\n[health]\nconnect_timeout_ms = 1\n",
        path_str(&script)
    ));
    let path = scratch.file("invalid-elsewhere.toml", &config);
    for command in ["run", "check", "status", "diagnostics"] {
        let output = piyazche(&[command, "--config", path_str(&path)]);
        assert_eq!(code(&output), CONFIG, "{command}");
    }
    assert!(!marker.exists(), "a transport executable was started");
}

#[cfg(unix)]
#[test]
fn enabled_module_is_never_started_even_when_its_executable_exists() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("no-start");
    let marker = scratch.dir.join("marker-started");
    let script = scratch.dir.join("fake-transport");
    std::fs::write(
        &script,
        format!("#!/bin/sh\ntouch '{}'\n", path_str(&marker)),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let config = with_version(&format!(
        "[transports.snowflake]\nenabled = true\nexecutable = \"{}\"\n",
        path_str(&script)
    ));
    let path = scratch.file("enabled.toml", &config);
    for command in ["run", "check"] {
        let output = piyazche(&[command, "--config", path_str(&path)]);
        assert_eq!(code(&output), NOT_IMPLEMENTED, "{command}");
    }
    assert!(!marker.exists(), "an enabled module must never be started");
}

#[test]
fn config_error_events_name_the_key_without_redacting_it() {
    let scratch = Scratch::new("event-key");
    let path = scratch.file("bad.toml", &with_version("[logging]\nlevel = \"loud\"\n"));
    let output = piyazche(&["status", "--config", path_str(&path)]);
    assert_eq!(code(&output), CONFIG);
    let err = stderr(&output);
    assert!(err.contains("config_key=logging.level"), "{err}");
    assert!(err.contains("kind=invalid_value"), "{err}");
    assert!(!err.contains("[REDACTED]"), "{err}");
}

#[test]
fn enabled_arti_status_is_honest_about_the_build_and_leaks_no_state_path() {
    let scratch = Scratch::new("arti-status");
    let planted = "planted-secret-arti-state";
    let path = scratch.file(
        "arti.toml",
        &with_version(&format!(
            "[transports.arti]\nenabled = true\nstate_dir = \"/{planted}/state\"\n"
        )),
    );
    for extra in [&[][..], &["--format", "json"][..]] {
        let mut args = vec!["status", "--config", path_str(&path)];
        args.extend_from_slice(extra);
        let output = piyazche(&args);
        assert_eq!(code(&output), OK, "{}", stderr(&output));
        let text = stdout(&output);
        assert!(
            !text.contains(planted),
            "status leaked the Arti state path:\n{text}"
        );
        assert!(
            text.contains("transports.arti"),
            "missing arti module:\n{text}"
        );
        if cfg!(feature = "arti-transport") {
            assert!(
                text.contains("enabled-implemented"),
                "an arti-transport build must report Arti as implemented:\n{text}"
            );
        } else {
            assert!(
                text.contains("enabled-not-implemented"),
                "a non-arti build must report Arti as not implemented:\n{text}"
            );
            assert!(
                text.contains("outbound: direct TCP only")
                    || text.contains("\"outbound\":\"direct_tcp\""),
                "a non-arti build must not claim a Tor outbound:\n{text}"
            );
        }
    }
}
