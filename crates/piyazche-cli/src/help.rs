//! Help text. Keep it in step with `docs/configuration.md`.

pub(crate) const HELP: &str = "\
piyazche - configuration, diagnostics, and CLI foundation (Phase 1)

USAGE:
    piyazche [OPTIONS] <COMMAND>
    piyazche --help | --version

COMMANDS:
    config validate   Validate a configuration file. No network activity.
    status            Show configuration and module state.
    check             Validate configuration and platform. No network probes.
    run               Start the client. NOT IMPLEMENTED YET (exits with code 4).
    diagnostics       Print a sanitized diagnostic report.

OPTIONS:
    --config <PATH>   Configuration file. Without it, built-in defaults are used.
                      Accepted by every command except --help and --version.
    --format <FMT>    Output format: text (default) or json.
                      Accepted by: config validate, status, check, diagnostics.
    -h, --help        Show this help.
    -V, --version     Show the version.

EXIT CODES:
    0  success
    1  internal error
    2  usage error
    3  configuration invalid (checked before anything else runs)
    4  not implemented in this build
    5  unavailable on this platform or configuration

Only the commands above are implemented in Phase 1. Anything reported as
\"not implemented\" has no runtime behaviour yet.
";
