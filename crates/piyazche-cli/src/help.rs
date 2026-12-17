//! Help text. Keep it in step with `docs/configuration.md`.

pub(crate) const HELP: &str = "\
piyazche - local SOCKS5 proxy foundation (Phase 2)

USAGE:
    piyazche [OPTIONS] <COMMAND>
    piyazche --help | --version

COMMANDS:
    config validate   Validate a configuration file. No network activity.
    status            Show configuration and networking state. Starts nothing.
    check             Validate configuration and bind-test the local listener.
                      No external network requests.
    run               Start the local SOCKS5 listener if inbound.socks5 is
                      enabled. Stops when standard input closes (Ctrl-D).
    diagnostics       Print a sanitized diagnostic report.

OPTIONS:
    --config <PATH>   Configuration file. Without it, built-in defaults are used
                      (the SOCKS5 listener is disabled by default).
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
    4  not implemented in this build (an enabled transport or strategy)
    5  unavailable: no inbound service is enabled, or the listener cannot bind

Phase 2 provides the local SOCKS5 listener (CONNECT, no authentication,
loopback only) and direct TCP outbound. Transports, traffic strategies, and
path selection are not implemented; enabling them makes `run` and `check`
exit with code 4.
";
