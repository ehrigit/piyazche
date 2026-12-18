//! CLI behaviour of the coordination plan: `check`, `status`, and `run`
//! refusal. These run the real binary. Nothing here opens an outbound
//! connection; the `run` cases refuse before any listener binds.

use std::path::PathBuf;
use std::process::{Command, Output};

const NOT_IMPLEMENTED: i32 = 4;
const OK: i32 = 0;

fn scratch(name: &str, contents: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "piyazche-plan-{name}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let path = dir.join("piyazche.toml");
    std::fs::write(&path, format!("config_version = 1\n{contents}")).expect("write config");
    path
}

fn piyazche(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_piyazche"))
        .args(args)
        .env_remove("PREFIX")
        .output()
        .expect("run piyazche")
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("exited normally")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

const SEG_ON: &str =
    "[strategies.segmentation]\nenabled = true\nfragment_size = 32\nfragment_delay_ms = 10\n";

#[test]
fn check_reports_segmentation_as_applied_with_its_real_state() {
    let path = scratch("seg", SEG_ON);
    let output = piyazche(&["check", "--config", path.to_str().unwrap()]);
    assert_eq!(code(&output), OK, "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("coordination: plan ready"), "{text}");
    assert!(text.contains("strategy segmentation: applied"), "{text}");
    assert!(text.contains("strategy sni: disabled"), "{text}");
}

#[test]
fn check_refuses_sni_under_reject_and_names_the_reason() {
    let path = scratch("sni-reject", "[strategies.sni]\nenabled = true\n");
    let output = piyazche(&["check", "--config", path.to_str().unwrap()]);
    assert_eq!(code(&output), NOT_IMPLEMENTED);
    let text = stdout(&output);
    assert!(text.contains("coordination: refused"), "{text}");
    assert!(text.contains("strategies.sni"), "{text}");
    assert!(text.contains("not implemented"), "{text}");
}

#[test]
fn check_degrade_runs_segmentation_and_reports_sni_as_dropped() {
    let path = scratch(
        "sni-degrade",
        &format!("[selection]\nunsupported_combination = \"degrade\"\n[strategies.sni]\nenabled = true\n{SEG_ON}"),
    );
    let output = piyazche(&["check", "--config", path.to_str().unwrap()]);
    assert_eq!(code(&output), OK, "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("policy degrade"), "{text}");
    assert!(text.contains("strategy sni: dropped"), "{text}");
    assert!(text.contains("strategy segmentation: applied"), "{text}");
}

#[test]
fn an_unimplemented_transport_is_refused_even_under_degrade() {
    let path = scratch(
        "transport-degrade",
        "[selection]\nunsupported_combination = \"degrade\"\n[transports.snowflake]\nenabled = true\nexecutable = \"/nonexistent/snowflake-client\"\n",
    );
    let output = piyazche(&["check", "--config", path.to_str().unwrap()]);
    assert_eq!(code(&output), NOT_IMPLEMENTED, "{}", stdout(&output));
    assert!(stdout(&output).contains("transports.snowflake"));
}

#[test]
fn webtunnel_enabled_but_unselected_under_auto_plans_direct_with_bounded_fallback() {
    // Phase 9: enabling the bridge without pinning it is no longer a
    // configuration conflict — `auto` puts it in the selection pool. The
    // plan still starts on the deterministic default (direct TCP) and now
    // states the bounded fallback rule instead of claiming there is no
    // alternative transport in this build.
    let path = scratch(
        "webtunnel-unselected",
        "[transports.webtunnel]\nenabled = true\nwss_url = \"wss://tunnel.example.com/\"\n",
    );
    let output = piyazche(&["check", "--config", path.to_str().unwrap()]);
    assert_eq!(code(&output), OK, "{}", stdout(&output));
    let text = stdout(&output);
    assert!(text.contains("transport direct_tcp"), "{text}");
    assert!(text.contains("plan ready"), "{text}");
    assert!(text.contains("fallback"), "{text}");
    assert!(!text.contains("none (no alternative transport"), "{text}");
}

#[test]
fn webtunnel_selected_by_preferred_plans_the_tunnel_transport() {
    let path = scratch(
        "webtunnel-selected",
        "[transports.webtunnel]\nenabled = true\nwss_url = \"wss://tunnel.example.com/secret\"\n[selection]\nmode = \"manual\"\npreferred = \"webtunnel\"\nfallback_enabled = false\n",
    );
    let output = piyazche(&["check", "--config", path.to_str().unwrap()]);
    assert_eq!(code(&output), OK, "{}", stdout(&output));
    let text = stdout(&output);
    assert!(text.contains("transport webtunnel"), "{text}");
    assert!(text.contains("plan ready"), "{text}");
}

#[test]
fn run_refuses_an_unsupported_plan_before_binding_anything() {
    let path = scratch(
        "run-refuse",
        "[inbound.socks5]\nenabled = true\nport = 1\n[strategies.padding]\nenabled = true\nmax_padding_bytes = 64\nmax_overhead_percent = 5\n",
    );
    let output = piyazche(&["run", "--config", path.to_str().unwrap()]);
    assert_eq!(code(&output), NOT_IMPLEMENTED);
    // The refusal reason is a log-style line on stderr; the summary is on stdout.
    let err = stderr(&output);
    assert!(err.contains("strategies.padding"), "{err}");
    assert!(err.contains("not implemented"), "{err}");
    let text = stdout(&output);
    assert!(!text.contains("socks5 listening on"), "{text}");
}

#[test]
fn status_shows_coordination_and_states_in_json() {
    let path = scratch("status-json", SEG_ON);
    let output = piyazche(&[
        "status",
        "--config",
        path.to_str().unwrap(),
        "--format",
        "json",
    ]);
    assert_eq!(code(&output), OK, "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("\"coordination\""), "{text}");
    assert!(text.contains("\"status\":\"ready\""), "{text}");
    assert!(text.contains("\"applied\":[\"segmentation\"]"), "{text}");
}
