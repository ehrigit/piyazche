# piyazche

piyazche is a Rust command-line tool for censorship-resilient connectivity. The
project is in **Phase 1**: the workspace, CLI, configuration, logging, and
diagnostics foundation.

**Phase 1 does not circumvent censorship, make network connections, or run any
transport.** Read the status table below before relying on any feature.

## Status

### Implemented

- `piyazche --help` and `piyazche --version`
- `piyazche config validate --config <PATH>`: strict, versioned TOML validation
- `piyazche status`: the configuration and module states (text or JSON)
- `piyazche check`: exits `4` if a module is enabled, otherwise `0` with
  "no runtime checks were performed"
- `piyazche diagnostics [--format json]`: local, redacted report
- Structured logging to stderr (text or JSON), with run IDs and centralized redaction

### Not implemented yet

- `piyazche run`: prints "not implemented yet" and exits `4`. It makes no connections.
- Endpoint probing, health checks, and path selection (Phase 2).
- WebTunnel and Snowflake transports (`transports.*`): may be enabled in config,
  but are reported as `enabled-not-implemented` and never started.
- SNI, segmentation, and padding strategies (`strategies.*`): same handling.

Every future module defaults to `enabled = false`.

### Platforms

- Verified: Linux x86_64 (`x86_64-unknown-linux-gnu`) build and tests in CI.
- **Not verified:** Linux aarch64 and Termux/Android. Do not assume they work.

## Quick start

```sh
cargo build --workspace
./target/debug/piyazche config validate --config config/example.toml
./target/debug/piyazche status --config config/example.toml
./target/debug/piyazche diagnostics --format json
```

## Documentation

- [`docs/configuration.md`](docs/configuration.md): every setting, default, and rule
- [`config/example.toml`](config/example.toml): documented example configuration
- [`docs/diagnostics.md`](docs/diagnostics.md): logging, redaction, and report schema
- [`docs/testing.md`](docs/testing.md): how to run tests and what they cover
- [`docs/adr/`](docs/adr/): architecture decisions. 0001 and 0003 are accepted for
  Phase 1; 0002 and 0004 are proposed and not yet decided.

## Layout

| Crate | Role |
|---|---|
| `crates/piyazche-cli` | the `piyazche` binary |
| `crates/piyazche-config` | configuration model and validation |
| `crates/piyazche-core` | shared types and exit codes |
| `crates/piyazche-diagnostics` | logging, redaction, report |

## Privacy

Diagnostics stay local. Nothing is uploaded, and no payload data is logged.
Configuration values are never echoed in error messages; see
[`docs/diagnostics.md`](docs/diagnostics.md).

## Licence

No licence has been chosen or added to this repository. Do not assume any
licence until the owner confirms one.
