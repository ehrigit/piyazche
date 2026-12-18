# Testing

## Commands

Run from the repository root. These are the same four steps CI runs
(`.github/workflows/ci.yml`):

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --target x86_64-unknown-linux-gnu
```

The optional Arti transport (`arti-transport` feature, Rust >= 1.92, system
OpenSSL/liblzma) has its own CI job with the same four steps scoped to the
feature, plus the ignored live Tor smoke test tier described below:

```sh
cargo clippy -p piyazche-net -p piyazche-cli -p piyazche-core -p piyazche-diagnostics --all-targets --features arti-transport -- -D warnings
cargo test -p piyazche-net -p piyazche-cli -p piyazche-core -p piyazche-diagnostics --features arti-transport
cargo build -p piyazche-cli --features arti-transport
cargo test -p piyazche-net --features arti-transport live_stream -- --ignored   # live Tor network; manual only
```

### Live Tor smoke tests (manual only, never required by CI)

Two `#[ignore]`d tests in `crates/piyazche-net/src/outbound/arti/mod.rs`
touch the real Tor network. They are the **only** tests that prove Tor
connectivity; everything else proves plumbing and classification offline.

Direct Arti (no bridges):

```sh
cargo test -p piyazche-net --features arti-transport live_stream_reaches_a_real_destination -- --ignored --nocapture
```

The same test is available as a manual GitHub Actions run
(`.github/workflows/live-tor.yml`: *Actions → Live Tor smoke test → Run
workflow*). It is dispatch-only, runs on a Linux x86_64 runner, and never
gates a pull request. It needs Arti's system prerequisites installed
(`libssl-dev liblzma-dev pkg-config` on Debian/Ubuntu).

Arti over a bridge (for example a WebTunnel bridge): the bridge line is a
secret and the PT binary is operator-provided — for WebTunnel, a
WebTunnel-capable PT client binary. Neither is bundled, downloaded, or
stored in this repository or CI, so this path is local-manual only:

```sh
PIYAZCHE_LIVE_ARTI_BRIDGE_LINE='Bridge webtunnel <addr> <fingerprint> url=<bridge-url> ver=1.0.0' \
PIYAZCHE_LIVE_ARTI_PT_PATH=/absolute/path/to/pt-binary \
cargo test -p piyazche-net --features arti-transport live_stream_over_a_bridge -- --ignored --nocapture
```

`PIYAZCHE_LIVE_ARTI_PT_PROTOCOL` overrides the protocol name (default
`webtunnel`). The equivalent `run` configuration is `[transports.arti]`
with `bridges` + `[[transports.arti.pt_transports]]` (see
`docs/configuration.md` and ADR 0008 §6). Note the boundary honestly:
piyazche's in-process webtunnel transport is *not* the Tor WebTunnel PT
and cannot serve as the PT binary above.

Termux (Android) has a separate, non-blocking checklist in
`docs/termux.md`. It is unverified and is never part of CI.

The Rust toolchain is pinned by `rust-toolchain.toml` (stable, with `rustfmt` and
`clippy`). `rustfmt.toml` holds the formatter settings.

## What is tested

| Area | Where | Kind |
|---|---|---|
| Exit-code mapping | `piyazche-core` unit tests | unit |
| TOML subset parsing, line numbers, rejected syntax | `piyazche-config/src/toml_subset.rs` | unit |
| Schema rules, defaults, ranges, cross-field conflicts | `piyazche-config/tests/schema.rs` | integration |
| Shipped `config/example.toml` loads and validates | `piyazche-config/tests/schema.rs` | integration |
| Redaction rules | `piyazche-diagnostics/src/redact.rs` | unit |
| Event buffer, log formats, report JSON | `piyazche-diagnostics` | unit |
| Argument parsing and usage errors | `piyazche-cli/src/args.rs` | unit |
| Real binary: exit codes, stdout/stderr separation, output formats | `piyazche-cli/tests/cli.rs` | end-to-end |
| Validation happens before any child process starts | `piyazche-cli/tests/cli.rs` | end-to-end |
| Planted secret absent from validate, status, and diagnostics output | `piyazche-cli/tests/cli.rs` | end-to-end |
| `[inbound.socks5]` and `[outbound]` rules, loopback-only, unknown keys, Phase 1 files unchanged | `piyazche-config/tests/schema.rs` | integration |
| SOCKS5 protocol: no-auth handshake, unsupported method, bad version, BIND/UDP refused, bad address type, empty domain, zero port, truncated request, IPv4/IPv6/domain CONNECT, refused connect, handshake timeout, mid-handshake disconnect, connection limit, bind conflict, non-loopback refusal | `piyazche-net/tests/socks5_protocol.rs` | integration |
| Relay: 1 MiB both ways, half-close, idle timeout, shutdown of open relay, shutdown during silent handshake, thread joins, coordination refusal, zero-budget timeout, resolution failure, bind health | `piyazche-net/tests/relay_lifecycle.rs` | integration |
| `run`: SOCKS5 CONNECT through the binary with an echo server, clean close on stdin EOF, bind conflict exit 5, public address refusal, enabled transport blocks start, disabled listener starts nothing, `check` bind test, `status` reports listener | `piyazche-cli/tests/run_socks5.rs` | end-to-end |
| Segmentation: empty, below, equal, and above the fragment size; invalid sizes; partial, malformed, oversized, non-TLS, and multi-record input; byte order; no loss or duplication; write counts; delay and shutdown during the delay; write failure reported | `piyazche-net/src/strategy/segmentation.rs` | unit |
| Segmentation through SOCKS5 with an echo server: exact bytes, counted writes match events, bytes after the ClientHello, non-TLS pass-through, malformed and mid-record close, 200 KB payload, inter-write delay | `piyazche-net/tests/strategy_pipeline.rs` | integration |
| Coordination: no modules, segmentation alone, SNI and padding refused or dropped, an enabled WebTunnel planned as a pool candidate under `auto` with bounded fallback, `manual` pinning the tunnel, Snowflake refused under both policies, missing capability, unimplemented before capability, documented order, conflicts under both policies, duplicates, determinism | `piyazche-net/src/coordination/plan.rs` | unit |
| Path registry: registration and lookup, duplicate registration, removal, disable/enable, capacity, deterministic listing, concurrency under threads | `piyazche-net/src/paths/mod.rs` | unit |
| Health engine: healthy/degraded/unhealthy/unknown transitions, failure threshold, cooldown entry and expiry via the clock, success recovery, latency ring bounds, transport vs endpoint observation classification, `has_evidence` rules | `piyazche-net/src/health/engine.rs` | unit |
| Probes: request dimensions, outcome-to-observation mapping, timeout classification, not-applicable attempts, bounded concurrency gate, per-path interval gating | `piyazche-net/src/health/probe.rs`, `piyazche-net/src/selection/mod.rs` | unit |
| Selection policy: `manual` pin and refusal to substitute, `prefer` fallback and return, `auto` health ranking with deterministic tie-break, disabled and cooling paths excluded, hysteresis, minimum dwell, recent-failure demotion, fixed human-readable reasons | `piyazche-net/src/selection/mod.rs` | unit |
| Fallback at the engine: bounded attempts, backoff budget, coordination refusals never retried, observer records every attempt, no retry without a retry policy | `piyazche-net/src/outbound/engine.rs` | unit |
| Selection and fallback through the real pipeline: direct end to end with registry evidence, endpoint refusal never degrading transport health, exactly N bounded dials for N allowed attempts, zero dials on a refused plan, decisions drained as explained records | `piyazche-net/tests/path_selection.rs` | integration |
| WebTunnel selected through the path runtime end to end: manual pin picks the tunnel, relay works, both health dimensions record the success | `piyazche-net/tests/webtunnel.rs` | integration |
| CLI selection flows: direct `run` with `path.selected` diagnostics, a cooling pinned path fails the connection instead of switching to the configured tunnel, planted `wss_url` secret absent from selection diagnostics, `status --format json` carries a dry-run `decision` | `piyazche-cli/tests/path_selection.rs` | end-to-end |
| `[selection]` Phase 9 keys: ranges, defaults, `direct` as a preferred value, existing conflicts unchanged | `piyazche-config/tests/schema.rs` | integration |
| Privacy of strategy events: a planted SNI and payload, and destination addresses, absent from every event's debug output | `piyazche-net/tests/privacy.rs` | integration |
| Arti error mapping (public error kinds -> transport vs endpoint failures), settings clamp and state-path redaction, bridge/PT configuration building
and secret redaction, backend init idempotence/failure classification (regular file as state dir), bridge byte plumbing over a duplex stand-in, expired-deadline-before-any-work | `piyazche-net/src/outbound/arti/mod.rs` | unit (offline; `arti-transport` builds only) |
| Arti plan/selection/health: manual pin and auto pool only when compiled in, a failed Arti connection never poisons direct health, `Transport::Arti`/`PathId::Arti` identity | `piyazche-net/src/coordination/plan.rs`, `piyazche-net/src/selection/mod.rs`, `piyazche-net/src/paths/mod.rs` | unit |
| Arti config: defaults (disabled, Arti-owned locations, 2 worker threads), unknown keys rejected, absolute `state_dir` never echoed, worker-thread bounds, reserved endpoint id, preferred-requires-enabled | `piyazche-config/tests/schema.rs` | integration |
| Arti status honesty and redaction: `enabled-not-implemented` and no Tor outbound claim without the feature, planted state path absent from text and JSON status | `piyazche-cli/tests/cli.rs` | end-to-end |
| Arti live smoke: real Tor stream to a real destination with bytes exchanged | `piyazche-net/src/outbound/arti/mod.rs` (`live_stream_reaches_a_real_destination`) | ignored live-network test (manual only; the only test proving Tor connectivity) |
| Arti live bridge smoke: real Tor stream over an operator-provided bridge line and PT binary (both via environment) | `piyazche-net/src/outbound/arti/mod.rs` (`live_stream_over_a_bridge_reaches_a_real_destination`) | ignored live-network test (manual only) |
`check`, `status`, and `run` plan output: applied and dropped states, degrade behaviour, transport refusal, refusal before bind, JSON coordination block | `piyazche-cli/tests/strategy_plan.rs` | end-to-end |
| Running `run` with strategies: SOCKS5 client to echo server with segmentation on (exact bytes, printed and event counters equal the real writes), segmentation off (no strategy events), SNI under degrade and reject, transport refusal before any bind | `piyazche-cli/tests/strategy_run.rs` | end-to-end |
| Coordinator at the engine: a refused plan opens no socket to the destination; a valid plan does | `piyazche-net/tests/coordination.rs` | integration |
| WebTunnel crypto and framing: SHA-1, base64, and accept-value RFC vectors; masked client frames; frame-reader rules; partial frames; header cap; `wss://` URL parsing; trust-store errors | `piyazche-net/src/outbound/webtunnel/` | unit |
| WebTunnel end to end: local TLS/WSS echo tunnel; exact byte accounting over a 100 KB payload; Upgrade `Host` target signalling; wrong CA; plaintext service; wrong accept; silent-server timeout; refused port; unusable settings | `piyazche-net/tests/webtunnel.rs` | integration |
| Module state mapping: only segmentation, webtunnel, and (in `arti-transport` builds) arti report `enabled-implemented` | `piyazche-core` unit tests | unit |
| Event buffer capacity: eviction keeps the newest events, counts drops, never exceeds capacity under 10 000 events, shrinking and growing, sink capacity changes | `piyazche-diagnostics/src/event.rs` | unit |
| Redaction keys: destination-style names (`destination`, `peer`, `target`, `remote`, `endpoint`) are sensitive; ordinary counters and ids are not | `piyazche-diagnostics/src/redact.rs` | unit |
| `max_connections`, `max_events`, and the Phase 4 timeouts: defaults, inclusive bounds, out-of-range and zero values rejected, a Phase 1–3 version 1 file unchanged | `piyazche-config/tests/schema.rs` | integration |
| Platform detection: Termux is flagged only from the Termux `PREFIX`, and the prefix is not stored | `piyazche-diagnostics/src/lib.rs` | unit |
| Relay termination: first abnormal cause wins, a clean end is never recorded as a cause, a stalled write is cut by shutdown with exact byte accounting | `piyazche-net/src/outbound/relay.rs` | unit |
| Name lookups: gate limits, explicit `ResolverBusy`, 100 repeated lookups return every permit, refused plans take no permit | `piyazche-net/src/outbound/engine.rs` | unit |
| Stability on loopback with local mock peers: repeated connect and close, abrupt disconnect during negotiation, disconnect during outbound connect, reset during relay, stalled and trickled greetings, incomplete and slowly delivered ClientHello (forwarded unchanged at the deadline, or segmented with exact bytes), stalled destination ended by idle timeout with exact counts, saturation and slot reuse, concurrent exact counters, survival through many independent failures including a handler panic, planted values absent from failure events, shutdown with stalled clients | `piyazche-net/tests/stability.rs` | integration |
| Privacy of error and stress paths: planted hosts, addresses, and payload absent from events and summary under concurrent failures; planted secret and destination absent from retained events, serialized output, and writer output after sustained eviction | `piyazche-net/tests/privacy.rs`, `piyazche-cli/src/commands/privacy_tests.rs` | integration, unit |
| `max_connections` at the binary: a client beyond the limit is rejected; `run` exits cleanly with an open relay when stdin closes | `piyazche-cli/tests/resources.rs` | end-to-end |
| `max_events` is enforced under 50 emitted events; an invalid configuration keeps the default capacity | `piyazche-cli/src/commands/resource_tests.rs` | unit |
| Combined, through the real `run` binary on loopback: a segmented SOCKS5 connection with byte-exact delivery and real write counts; a refused destination classified as a connect failure, not a completion; a coordinator refusal that opens no outbound socket and binds no listener; a connection-limit rejection that leaks no slot and keeps exact counters; concurrent relays and stalled handshakes during stdin shutdown with no deadlock and `accepted = completed + failed`; planted hostname, payload, and destination absent from logs across success, failure, rejection, and timeout | `piyazche-cli/tests/combined.rs` | end-to-end |
| Shutdown is classified by type, not I/O kind: a requested shutdown is `Shutdown`, a peer `ConnectionAborted` is an I/O error, and timeouts and truncation keep their meaning | `piyazche-net/src/inbound/handler.rs` | unit |
| A client that leaves after the destination is reached is never a connect failure | `piyazche-net/tests/stability.rs` | integration |
| Catalog support is derived from core's `ModuleId::is_implemented`, and the required labels hold for this build | `piyazche-net/src/strategy/mod.rs` | unit |
| Under `degrade`, a conflict with an unsupported strategy does not drop a running strategy | `piyazche-net/src/coordination/plan.rs`, `piyazche-net/tests/coordination.rs`, `piyazche-cli/tests/strategy_run.rs` | unit, integration, end-to-end |

The end-to-end tests run the compiled `piyazche` binary. The "no process starts"
test uses a fake executable in a temporary directory: if the binary ran it, a marker
file would appear, and the test fails.

## Test hygiene

- Tests create temporary files in the system temp directory and remove them on drop.
- All networking tests use loopback only (`127.0.0.0/8`, and `::1` where noted) and
  servers they start themselves.
- IPv6 is not assumed. A test that needs IPv6 loopback prints an explicit
  `SKIPPED:` notice when the host cannot bind `::1`, instead of passing silently.
- Stress tests use deadlines and channels, not fixed sleeps for synchronisation.
  Where a scenario needs a client to pause, the pause is part of the scenario, with a
  margin far larger than the timing it exercises.
- Assertions use the server's own end reasons and counters. They never match
  operating-system error strings, because those differ between platforms. No test depends on a public host, DNS, or the internet. The
  domain-name tests resolve `localhost`; the unresolvable-name test uses a name
  under the reserved `.invalid` domain.
- Tests that need a port pick a free one at runtime; a test that needs a
  refused port uses one that was just freed.
- Timeout tests use a zero or short budget, not an unreachable host, because
  network behaviour differs between machines.
- No test needs root, a Tor binary, or a particular architecture.

## Not yet tested

- Linux aarch64: type-checked only (`cargo check --target aarch64-unknown-linux-gnu`
  with a 1.88.0 standard library). Not linked, not run. Termux: not built or run on a
  device. See `docs/platforms.md`.
- Snowflake: the dedicated transport is not implemented, so only its refusal
  path is tested; Snowflake over Tor (Arti + external `snowflake-client` PT)
  is configuration-only coverage — every copy-paste example is
  schema-validated, but no Snowflake bridge is ever contacted. WebTunnel is
  implemented and tested on loopback only; no real WebTunnel or Tor endpoint was
  contacted. Health probes run against loopback fixtures and configured test
  targets only; no public-Internet endpoint is ever probed, so probe behaviour
  against real networks is untested by design.
- Real-world path churn (a path failing and recovering during live traffic) is
  exercised with the injectable clock and mock observers, not by breaking a real
  network mid-transfer.
- SNI and padding runtime behaviour: not implemented, so only the refusal and drop
  paths are tested.
- Signal-based shutdown (SIGINT/Ctrl-C, SIGTERM): not implemented; only stdin-close
  shutdown is tested.
- `rustfmt --check` and the CI workflow: not run by the Phase 5 work. The repository's
  CI is not verified in this environment.
- Real SOCKS5 clients (curl, browsers): not tested. The protocol tests use a
  hand-written client.
- Real middleboxes and DPI: segmentation has never been measured against one. No test
  claims any bypass.
- Packet-level behaviour of segmentation: tests count application writes. Whether
  the operating system sends them as separate packets is not checked.
- Sustained load beyond a few dozen concurrent loopback clients, and memory use under
  load. The bounds above are enforced, but no measured memory figure exists.
- Cross-platform reset and error behaviour is not guaranteed: the same peer action
  can surface as different operating-system errors. Tests therefore check only the
  server's own outcome, not the error kind.
- A planted secret in the JSON report built from the event buffer is checked by
  the CLI privacy tests; there is no test that a planted secret reaches a report
  built from a live strategy run.
- Mid-stream migration is not tested because it does not exist: after the relay
  starts, a path failure ends the connection, and that explicit-failure path is
  what the tests assert.
- Formatting: `cargo fmt --all -- --check` is run by CI. Local checks used a rustfmt
  binary from a third-party npm package (rustfmt 1.8.0, matching the 1.88.0 toolchain),
  not the pinned `stable` toolchain. The result is recorded in the final report.
- Continuous integration: the workflow is in the repository but has not been run by
  this change in this environment.

## Adding tests

- Put unit tests next to the code they test, in a `#[cfg(test)] mod tests`.
- Put behaviour that crosses crates or uses the binary in `tests/`.
- Tests needing a loopback server put it in `crates/piyazche-net/tests/common/`.
- Tests must be deterministic. Do not depend on wall-clock timing or on the
  developer's home directory.
