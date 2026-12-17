# piyazche

piyazche is a Rust command-line tool for censorship-resilient connectivity. The
project is in **Phase 3**: a coordination layer that validates the enabled modules
and builds an execution plan, plus one traffic strategy (application-level TLS
ClientHello write segmentation), on top of the Phase 2 local SOCKS5 proxy and
direct-TCP engine.

**Direct TCP is not circumvention.** The proxy connects straight to the
destination, so the network sees the same connection an application would make
itself. Segmentation changes how the application writes its first bytes. It does
not guarantee that any network device is bypassed, and it has not been measured
against any real middlebox. Read the status table before relying on any feature.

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
- Coordination (`coordination`): checks each enabled module before anything starts,
  builds an execution plan (transport, strategies, order, dropped strategies), and
  refuses unsupported plans. `unsupported_combination = "reject"` or `"degrade"`
- Segmentation (`strategies.segmentation`): splits the first complete TLS ClientHello
  record into application-level writes of `fragment_size` bytes, with
  `fragment_delay_ms` between writes. Bytes are unchanged and in order. Anything
  that is not one complete, well-formed ClientHello is forwarded unchanged and the
  reason is reported. Counters count these application writes, not packets.

### Not implemented yet

- Endpoint probing and health monitoring (`health`), and path selection. Health
  settings are validated only.
- WebTunnel and Snowflake transports (`transports.*`): may be enabled in config,
  but they are always refused (even under `degrade`) and nothing is started. Tor
  transport integration is not implemented either.
- SNI rewriting (`strategies.sni`): reported as not implemented. Nothing is rewritten
  or spoofed.
- Padding (`strategies.padding`): reported as not implemented. Direct TCP has no
  framing where padding is safe, so no bytes are added.
- TCP packet-level fragmentation. Only application-level write splitting exists.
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
- [`docs/adr/`](docs/adr/): architecture decisions. 0001, 0003, and 0005 are accepted.
  0002 is accepted for Phases 2 and 3 (`std::net` with threads, no async runtime).
  0005 records the Phase 3 strategy and coordination decisions, including why
  segmentation is application-level only. 0004 is proposed and not yet decided.

## Layout

| Crate | Role |
|---|---|
| `crates/piyazche-cli` | the `piyazche` binary |
| `crates/piyazche-config` | configuration model and validation |
| `crates/piyazche-core` | shared types and exit codes |
| `crates/piyazche-diagnostics` | logging, redaction, report |
| `crates/piyazche-net` | SOCKS5 inbound, direct outbound engine, coordination, segmentation strategy, local bind health |

## Privacy

Diagnostics stay local. Nothing is uploaded, and no payload data is logged.
Connection logs carry only numbers and error kinds, never destinations or bytes.
Configuration values are never echoed in error messages; see
[`docs/diagnostics.md`](docs/diagnostics.md).

## Licence

No licence has been chosen or added to this repository. Do not assume any
licence until the owner confirms one.
