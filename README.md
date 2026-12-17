# piyazche

piyazche is a Rust command-line tool for censorship-resilient connectivity. The
project is in **Phase 2**: a local SOCKS5 proxy and a direct-TCP connection engine,
on top of the Phase 1 workspace, CLI, configuration, logging, and diagnostics.

**Direct TCP is not circumvention.** The Phase 2 proxy connects straight to the
destination, so the network sees the same connection an application would make
itself. No DPI evasion, transport, or traffic strategy is implemented. Read the
status table before relying on any feature.

## Status

### Implemented

- `piyazche --help` and `piyazche --version`
- `piyazche config validate --config <PATH>`: strict, versioned TOML validation
- `piyazche run --config <PATH>`: starts the local SOCKS5 listener when
  `[inbound.socks5] enabled = true`, reports the bound address, and stops cleanly
  when standard input closes
- SOCKS5 (RFC 1928) inbound: version 5, no authentication, `CONNECT` only, IPv4,
  IPv6, and domain names; handshake and idle timeouts; loopback-only bind
- Direct TCP outbound with connect timeout and bidirectional relay
- `piyazche status`: actual configured and listening state (text or JSON)
- `piyazche check`: validates the configuration and bind-tests the listener. It makes
  no external requests and keeps no listener open
- `piyazche diagnostics [--format json]`: local, redacted report
- Structured logging to stderr (text or JSON), with run IDs and centralized redaction

### Not implemented yet

- Endpoint probing and health monitoring (`health`), and path selection. Health
  settings are validated only.
- Coordination beyond direct connect: the `coordination` module is a trait with a
  direct-only implementation; other planners return an explicit not-implemented result.
- WebTunnel and Snowflake transports (`transports.*`): may be enabled in config,
  but `run` and `check` exit `4` and nothing is started.
- SNI, segmentation, and padding strategies (`strategies.*`): same handling.
- Signal handling (Ctrl-C, SIGTERM). Stop `run` by closing standard input (Ctrl-D).
- SOCKS5 `BIND` and `UDP ASSOCIATE` (refused with reply `0x07`).

Every future module defaults to `enabled = false`.

### Platforms

- Verified: Linux x86_64 (`x86_64-unknown-linux-gnu`) build, tests, and a manual
  SOCKS5 check over IPv4 and IPv6 loopback.
- **Not verified:** Linux aarch64 and Termux/Android. The code avoids
  platform-specific APIs, but this is a design intent, not a tested claim.

## Quick start

```sh
cargo build --workspace
./target/debug/piyazche config validate --config config/example.toml
./target/debug/piyazche status --config config/example.toml
./target/debug/piyazche diagnostics --format json
./target/debug/piyazche run --config config/example.toml   # listener is off in the example
```

To try the proxy, copy `config/example.toml`, set `[inbound.socks5] enabled = true`,
run it, and point an application's SOCKS5 setting at `127.0.0.1:1080`. Close
standard input to stop.

## Documentation

- [`docs/configuration.md`](docs/configuration.md): every setting, default, and rule
- [`config/example.toml`](config/example.toml): documented example configuration
- [`docs/diagnostics.md`](docs/diagnostics.md): logging, redaction, and report schema
- [`docs/testing.md`](docs/testing.md): how to run tests and what they cover
- [`docs/adr/`](docs/adr/): architecture decisions. 0001 and 0003 are accepted for
  Phase 1; 0002 and 0004 are proposed and not yet decided. Phase 2 uses `std::net`
  with threads and no async runtime; ADR 0002 has not been updated to record that.

## Layout

| Crate | Role |
|---|---|
| `crates/piyazche-cli` | the `piyazche` binary |
| `crates/piyazche-config` | configuration model and validation |
| `crates/piyazche-core` | shared types and exit codes |
| `crates/piyazche-diagnostics` | logging, redaction, report |
| `crates/piyazche-net` | SOCKS5 inbound, direct outbound engine, coordination trait, local bind health |

## Privacy

Diagnostics stay local. Nothing is uploaded, and no payload data is logged.
Connection logs carry only numbers and error kinds, never destinations or bytes.
Configuration values are never echoed in error messages; see
[`docs/diagnostics.md`](docs/diagnostics.md).

## Licence

No licence has been chosen or added to this repository. Do not assume any
licence until the owner confirms one.
