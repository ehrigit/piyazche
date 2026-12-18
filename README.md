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
- WebTunnel transport (`transports.webtunnel`): an in-process WebSocket-over-TLS
  bridge; the SOCKS destination travels in the Upgrade `Host` header. When enabled
  it joins the selection pool: `auto` picks it per connection by measured health,
  `prefer`/`manual` can pin it, and it is never substituted for a pinned path
  silently. Not the external WebTunnel executable adapter and not claimed to be
  wire-compatible with the Tor WebTunnel pluggable transport (see
  `docs/adr/0004`, `docs/adr/0007`, and
  `docs/reports/phase-8-webtunnel-transport.md`)
- Tor transport (`transports.arti`, optional `--features arti-transport` builds
  only, Rust >= 1.92): real Tor streams via the Arti client library, selected
  like every other path (`selection.preferred = "arti"`, or the `auto` pool).
  Arti bridges/pluggable transports are configurable in the same builds
  (user-provided PT binary or loopback listener; the in-process webtunnel
  is a separate path, not a Tor PT). With bridges configured Arti insists
  on them and fails closed instead of silently using public relays.
  Enabling it in a build without the feature is refused (exit 4), never
  silently replaced with direct TCP. See `docs/adr/0008` and the
  copy-paste configurations in `docs/configuration.md`
- Path selection (`selection`): a bounded in-process registry of outbound paths
  (direct, plus webtunnel when enabled, plus arti in `arti-transport` builds) with per-path **transport health**
  (did the handshake complete?) and **endpoint health** (did a destination
  answer?), `manual` / `prefer` / `auto` policies, deterministic tie-breaks,
  anti-flapping hysteresis and minimum dwell, and a human-readable reason on
  every decision (`path.selected` in diagnostics, `selection decision:` in
  `status`). Probes run only under `run`, bounded by `[health]`, and never probe
  the public Internet beyond the destinations you configure (see
  `docs/adr/0007`)
- Adaptive fallback: a failed connection attempt is classified, recorded on the
  correct health dimension, cooled down, and re-planned within
  `max_fallback_attempts` and `fallback_backoff_ms` — strictly **before** any
  application byte is relayed, so no payload can be duplicated. Coordination
  refusals are never retried. There is no mid-stream path migration: once a
  relay starts, a later failure ends that connection explicitly (see
  `docs/adr/0007`)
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

- Fault tolerance (Phase 4): a failing client ends only its own connection. Abrupt
  disconnects, resets, stalled peers, slow or incomplete SOCKS5 requests and
  ClientHellos, and handler panics are contained, and every connection releases its
  slot on every exit path.
- Integration (Phase 5): configuration, planning, networking, limits, and shutdown
  are verified together through the real `run` binary on loopback
  (`crates/piyazche-cli/tests/combined.rs`). Implementation status has one source,
  `piyazche-core`'s `ModuleId::is_implemented`. A reached destination is never reported
  as a connect failure, and a shutdown is never counted as a failure.
- Resource bounds (Phase 4): `inbound.socks5.max_connections` is enforced before any
  per-connection work. `diagnostics.max_events` bounds the retained event buffer,
  with drop-oldest eviction and a count. SOCKS5 fields, ClientHello inspection, and
  relay buffers have fixed size limits (see `docs/diagnostics.md`).

### Not implemented yet

- Snowflake as a dedicated transport (`transports.snowflake`): may be enabled
  in config, but it is always refused (even under `degrade`) and nothing is
  started. Snowflake *over Tor* is reachable in `arti-transport` builds by
  configuring an external `snowflake-client` pluggable transport plus a
  Snowflake bridge line under `transports.arti` (managed or unmanaged;
  end-to-end operation is not verified by this project — see
  `docs/configuration.md`). The external transport executable adapters
  (including ROADMAP's `piyazche-transport-webtunnel`) are not implemented
  either; Tor WebTunnel bridges likewise use an external PT client binary
  through Arti, never the in-process webtunnel.
- SNI rewriting (`strategies.sni`): reported as not implemented. Nothing is rewritten
  or spoofed.
- Padding (`strategies.padding`): reported as not implemented. Direct TCP has no
  framing where padding is safe, so no bytes are added.
- TCP packet-level fragmentation. Only application-level write splitting exists.
- Signal handling (SIGINT/Ctrl-C, SIGTERM): not implemented. Stop `run` by closing
  standard input (Ctrl-D). Ctrl-C ends the process without draining connections.
  Deferred: it needs a dependency or `unsafe` code, which this project does not use.
- Mid-stream path migration: fallback happens only before a connection is
  established; an established relay is never moved to another path.
- SOCKS5 `BIND` and `UDP ASSOCIATE` (refused with reply `0x07`).

Implementation status in this build:

| Capability | Status |
|---|---|
| Local SOCKS5 inbound (CONNECT, loopback only) | Implemented |
| Direct TCP outbound | Implemented |
| Relay | Implemented |
| TLS ClientHello segmentation (application-level write splitting) | Implemented |
| Path registry, health engine, selection (manual/prefer/auto) | Implemented |
| Adaptive fallback before connection setup (bounded) | Implemented |
| Mid-stream path migration | NotImplemented (explicit connection failure instead) |
| SNI rewriting | NotImplemented |
| Padding | NotImplemented |
| WebTunnel transport (in-process WebSocket over TLS) | Implemented |
| Tor transport (Arti, `--features arti-transport` builds only) | Implemented (optional feature; refusing when enabled in other builds) |
| Snowflake transport | Dedicated section unsupported (refused when enabled); via Arti + external `snowflake-client` PT (unverified end-to-end) |
| Signal shutdown (SIGINT/SIGTERM) | NotImplemented |

Every future module defaults to `enabled = false`.

### Platforms

- Tested: Linux x86_64 (`x86_64-unknown-linux-gnu`): build, the test suite, clippy,
  and a manual SOCKS5 check over IPv4 and IPv6 loopback.
- Checked, not run: Linux aarch64 (`aarch64-unknown-linux-gnu`), type-check only.
- Android via Termux (aarch64, no root), owner-reported: clippy and `cargo build
  --workspace` PASS; `check`, `status`, and `run` executed. The three test
  failures previously reported there (an environment-dependent DNS outcome and
  two kernel-buffer-size assumptions) have been fixed deterministically in the
  test suite; re-running the full suite on the device is still outstanding.
  The optional Arti build is not verified on Termux (see
  [`docs/termux.md`](docs/termux.md)). See [`docs/platforms.md`](docs/platforms.md) and
  [`docs/reports/final-project-completion.md`](docs/reports/final-project-completion.md).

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

Delivered phases: 1 core, configuration, and CLI; 2 SOCKS5 inbound, direct TCP outbound,
and relay; 3 coordination and strategies; 4 fault tolerance, resource bounds, stability,
and cross-platform readiness; 8 WebTunnel transport (in-process WebSocket over TLS).

- [`docs/configuration.md`](docs/configuration.md): every setting, default, and rule
- [`config/example.toml`](config/example.toml): documented example configuration
- [`docs/diagnostics.md`](docs/diagnostics.md): logging, redaction, and report schema
- [`docs/testing.md`](docs/testing.md): how to run tests and what they cover
- [`docs/platforms.md`](docs/platforms.md): tested, checked, and NOT VERIFIED platforms
- [`CHANGELOG.md`](CHANGELOG.md): changes, implemented and unsupported capabilities, and
  known limitations
- [`docs/reports/`](docs/reports/): Phase 6 verification, the final project
  report, and the Phase 8 WebTunnel report
- [`ROADMAP.md`](ROADMAP.md): planning document. Its phase numbers differ from the
  delivered phases; see the alignment note at its top.
- [`docs/adr/`](docs/adr/): architecture decisions. 0001, 0003, 0004 (WebTunnel,
  accepted in part), and 0005 are accepted.
  0002 is accepted for Phases 2 and 3 (`std::net` with threads, no async runtime).
  0005 records the Phase 3 strategy and coordination decisions, including why
  segmentation is application-level only. 0004 is proposed and not yet decided.

### Install and remove

There is no installer and no system service. Build from source with a Rust toolchain
(see `rust-toolchain.toml`), then run the binary from `target/`:

```sh
cargo build --release
./target/release/piyazche --help
```

To remove it, delete the repository directory and any configuration files you created.
Nothing is written outside the directory you choose, and no root access is needed.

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
