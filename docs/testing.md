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
| Coordination: no modules, segmentation alone, SNI and padding refused or dropped, transports always refused, missing capability, unimplemented before capability, documented order, conflicts under both policies, duplicates, determinism | `piyazche-net/src/coordination/plan.rs` | unit |
| Privacy of strategy events: a planted SNI and payload, and destination addresses, absent from every event's debug output | `piyazche-net/tests/privacy.rs` | integration |
| `check`, `status`, and `run` plan output: applied and dropped states, degrade behaviour, transport refusal, refusal before bind, JSON coordination block | `piyazche-cli/tests/strategy_plan.rs` | end-to-end |
| Running `run` with strategies: SOCKS5 client to echo server with segmentation on (exact bytes, printed and event counters equal the real writes), segmentation off (no strategy events), SNI under degrade and reject, transport refusal before any bind | `piyazche-cli/tests/strategy_run.rs` | end-to-end |
| Coordinator at the engine: a refused plan opens no socket to the destination; a valid plan does | `piyazche-net/tests/coordination.rs` | integration |
| Module state mapping: only segmentation reports `enabled-implemented` | `piyazche-core` unit tests | unit |

The end-to-end tests run the compiled `piyazche` binary. The "no process starts"
test uses a fake executable in a temporary directory: if the binary ran it, a marker
file would appear, and the test fails.

## Test hygiene

- Tests create temporary files in the system temp directory and remove them on drop.
- All networking tests use loopback only (`127.0.0.0/8`, `::1`) and servers they
  start themselves. No test depends on a public host, DNS, or the internet. The
  domain-name tests resolve `localhost`; the unresolvable-name test uses a name
  under the reserved `.invalid` domain.
- Tests that need a port pick a free one at runtime; a test that needs a
  refused port uses one that was just freed.
- Timeout tests use a zero or short budget, not an unreachable host, because
  network behaviour differs between machines.
- No test needs root, a Tor binary, or a particular architecture.

## Not yet tested

- Linux aarch64 and Termux: not built or run. Do not claim support.
- Health probing, path selection, and transports: not implemented (later phases).
- SNI and padding runtime behaviour: not implemented, so only the refusal and drop
  paths are tested.
- Signal-based shutdown (Ctrl-C, SIGTERM): not implemented; only stdin-close shutdown is tested.
- Real SOCKS5 clients (curl, browsers): not tested. The protocol tests use a
  hand-written client.
- Real middleboxes and DPI: segmentation has never been measured against one. No test
  claims any bypass.
- Packet-level behaviour of segmentation: tests count application writes. Whether
  the operating system sends them as separate packets is not checked.
- Load and resource behaviour beyond the connection limit and per-relay buffers.
- A planted secret in the JSON report built from the event buffer is checked by
  the CLI privacy tests; there is no test that a planted secret reaches a report
  built from a live strategy run.
- Real `rustfmt` output: only checked by CI. Local checks in this environment
  used an approximate formatter, so `cargo fmt --check` in CI is the authority.

## Adding tests

- Put unit tests next to the code they test, in a `#[cfg(test)] mod tests`.
- Put behaviour that crosses crates or uses the binary in `tests/`.
- Tests needing a loopback server put it in `crates/piyazche-net/tests/common/`.
- Tests must be deterministic. Do not depend on wall-clock timing or on the
  developer's home directory.
