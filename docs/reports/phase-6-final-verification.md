# Phase 6 — Final verification report

> **Superseded in part (Phase 8):** WebTunnel is now implemented and verified on
> Linux x86_64 — see `docs/reports/phase-8-webtunnel-transport.md`. This report
> records the Phase 6 state.

## Status: BLOCKED. Measurement and test verification could not run in this session.

Phase 6 requires compiled tests, Clippy, the x86_64 build, a benchmark run, and
repeated stress runs. None of these could be executed, because **no Rust toolchain
is present in this sandbox**:

- `cargo`, `rustc`, and `rustup` are not on the PATH, and no installed toolchain
  exists anywhere on the filesystem (checked with `find /`).
- `static.rust-lang.org` (rustup) is unreachable from this sandbox.
- Debian and Ubuntu package mirrors are unreachable.
- PyPI has no Rust toolchain package. npm has only unrelated packages, and this
  project does not install unofficial compiler binaries for a security audit.

Consequently, **no benchmark was run, no measured value exists, and no test result
from this session is claimed.** Everything below marked "source review" is a reading
of the code, not a test. The last compiled results are those of the Phase 5 commit
(`523685e`, present in the content of this branch): `cargo test --workspace` 309 passed,
0 failed; `cargo clippy --workspace --all-targets -- -D warnings` exit 0; `cargo build
--workspace --target x86_64-unknown-linux-gnu` exit 0. Those results predate this phase
and are not re-verified here.

## 1. Scope and commit baseline

- Branch: `arena/353f9bd6-piyazche`, branched from `main` at `1bcebaa`
  (merge of PR #1). Working tree clean at start. No remote branch exists yet for this
  name.
- The request named the target branch `arena/c9750b01-piyazche`. The session branch
  is `arena/353f9bd6-piyazche`, and the session rules require all work on the session
  branch, so the work is here.
- The Phase 5 commit hash `523685e` is not present in this clone. The Phase 5 content
  is present on `main` (`crates/piyazche-cli/tests/combined.rs`, ADR 0006, and no
  `SUBSYSTEM_STATUS` symbol), so the baseline is taken by content.
- Dependencies: `Cargo.lock` lists 5 packages, all workspace crates. It has 0 `source =`
  lines, so it has no registry or git packages. `Cargo.toml` has only path dependencies.
  This was checked by reading the files, not by `cargo metadata`.

## 2. Benchmark environment and methodology

NOT MEASURED. No benchmark harness was written. Writing one would have meant
committing Rust that could not be compiled or run, and a benchmark number produced
that way would be invalid.

Environment seen (not a benchmark, only the host description):

- CPU: Intel Xeon Processor @ 2.60 GHz, 2 logical CPUs.
- Memory: 3,939 MiB total.
- Kernel: Linux 6.1.158 x86_64.
- Rust compiler: NOT VERIFIED (not installed).

Planned methodology, to be run once a toolchain is available. Nothing here is a result:

- Scenarios: A direct relay baseline (segmentation off), B segmentation on with the
  same payload and server, C concurrency at 1, a moderate level, and a level bounded by
  `max_connections`, D repeated transfers with connection churn.
- Timing with `std::time::Instant`. Server startup excluded. Deterministic payloads.
- Application-level write counts are reported as write counts, not TCP packets.
- CPU and memory: NOT MEASURED unless a method is available. The standard library has
  no portable per-process CPU or RSS API. Neither is inferred from throughput.

## 3. Benchmark results

NOT MEASURED. There are no tables, because there are no measurements.

## 4. Resource measurements and limitations

- Memory: NOT MEASURED.
- CPU: NOT MEASURED.
- Event storage count against configured limit: the bound is enforced in code
  (`diagnostics.max_events`, 1–10,000, drop-oldest eviction, see source review in §5), but its
  runtime value under load was not measured.

## 5. Security and privacy audit (source review, not compiled or tested)

This is a code reading of the input-to-output path. It is not a formal security review,
and a passing test suite would not establish the absence of vulnerabilities either.

| # | Finding | Severity | Component | Evidence (source review) | Status |
|---|---|---|---|---|---|
| 1 | Benchmarks and stress tests not run; resource and performance claims unverified | Process gap, not a product defect | Verification | No toolchain in sandbox (§ Status) | Open. Blocked |
| 2 | Resolver `getaddrinfo` cannot be cancelled. A hung resolver keeps its helper thread until the OS call returns. Threads are bounded by the resolver gate (default 64), after which connects fail with `resolver_busy` | Low. Bounded, but resolver threads are not reclaimed while the system call is pending | `outbound/engine.rs` (`resolve`, `ResolverGate`) | The permit is moved into the helper thread and dropped only when the thread ends, so leftover threads stay bounded | Documented limitation. No fix in Phase 6 |
| 3 | Segmentation fragment delay can hold a connection's uplink for up to 63 × 250 ms (about 15.75 s) per connection | Low. Bounded by config ranges (`fragment_delay_ms` 0–250, at most 64 writes) and interruptible | `strategy/segmentation.rs` (`apply_first_flight`, delay wait) | Delay waits are sliced at 50 ms and check the shutdown flag on each slice | Documented. Connection slot is occupied for the delay |
| 4 | A panicked uplink thread cannot report its byte count, so the direction is recorded with zero bytes and can under-count bytes already forwarded | Low. Diagnostic accuracy only. No data is lost or altered | `outbound/relay.rs` (`relay`) | Acknowledged in a code comment at the join point | Known limitation. Documented here. Panics are not expected |
| 5 | Listener is loopback-only, enforced twice | Positive finding | `piyazche-config` validation (`is_loopback`), `inbound/server.rs` bind check | Both paths refuse non-loopback addresses | Confirmed in source |
| 6 | SOCKS5 parsing is bounded: greeting method count is one byte (≤255), domain length ≤255 and ASCII-only, reserved byte and port checked, unsupported address types rejected | Positive finding | `inbound/socks5.rs` (`read_greeting`, `read_request`, `validate_domain`) | Allocations are bounded by the one-byte length fields | Confirmed in source |
| 7 | ClientHello first-flight buffer cannot grow past one full TLS record (5 + 16,384 bytes); on any non-applied decision the bytes are forwarded unchanged | Positive finding | `strategy/segmentation.rs` (`apply_first_flight`) | Read length is capped to remaining room before each read | Confirmed in source |
| 8 | Handshake and first-flight reads poll with a short socket timeout and check a deadline, so a silent client cannot block indefinitely | Positive finding | `inbound/handler.rs` (`Deadline`), `outbound/relay.rs` (`relay`) | Read timeouts are set on both relay sockets | Confirmed in source |
| 9 | Configuration error text echoes keys and line numbers, not values; the TOML parser tests check that planted values are not echoed | Positive finding | `piyazche-config` (`error.rs`, `toml_subset.rs`) | Messages are fixed text plus key and line | Confirmed in source |
| 10 | No `unsafe`, no `libc`, no target-specific `cfg` gating, no hardcoded filesystem paths (the only path check is the Termux prefix flag) | Positive finding | Whole workspace | Grep of `crates/*/src` | Confirmed in source |

Not reviewed in depth in this session, and so not claimed:

- Event and diagnostics redaction paths were not re-read beyond the centralized key list
  from earlier phases. The privacy tests from Phase 4 and 5 were not re-run.
- Relay half-close and teardown were not re-audited beyond the timeout setup.
- The `max_events` eviction and counter behaviour under concurrency were not re-audited.

## 6. Tests added and repeated

None in this phase. No Rust was compiled, so no test was added and none was repeated.
Repeated runs: 0.

Test-repeatability review (source review only): the Phase 5 combined suite
(`crates/piyazche-cli/tests/combined.rs`) uses deadlines and channels, not fixed sleeps
for correctness, except the bounded retry loop in the limit test (50 ms poll, 20 s
deadline). The stability tests in `piyazche-net` use `DEADLINE`-bounded waits. These
properties were read, not measured under repetition.

## 7. Workspace verification results

| Check | Result |
|---|---|
| `cargo test --workspace` | NOT VERIFIED (no toolchain) |
| `cargo clippy --workspace --all-targets -- -D warnings` | NOT VERIFIED (no toolchain) |
| `cargo build --workspace --target x86_64-unknown-linux-gnu` | NOT VERIFIED (no toolchain) |
| Phase 1–5 tests still pass | NOT VERIFIED in this session. Last compiled result is from Phase 5: 309 passed, 0 failed |
| Formatting (`rustfmt --check`) | NOT VERIFIED (no rustfmt available) |
| CI workflow | NOT VERIFIED |
| Dependencies | Verified by reading: `Cargo.lock` has 5 workspace packages and 0 `source =` lines; `Cargo.toml` has only path dependencies |

## 8. Cross-platform verification results

Source-level portability review only. No compilation, cross-compilation, emulator run,
or device run was performed.

| Platform | Source review | Compiled | Run |
|---|---|---|---|
| Linux x86_64 | No target-specific code paths; no `unsafe` | NOT VERIFIED in this session | NOT VERIFIED |
| Linux aarch64 | No architecture-specific code; no `libc`; the Phase 5 type-check was on rustc 1.88.0 in an earlier session | NOT VERIFIED in this session | NOT VERIFIED |
| Android via Termux, no root | Termux is detected only from the `PREFIX` value for a diagnostic flag. No hardcoded paths. Socket operations are standard `std::net` | NOT VERIFIED | NOT VERIFIED on a device |

Features that need capabilities outside ordinary user-space: none in the codebase. No
root, TUN, raw sockets, VpnService, or routing. Signal handling (SIGINT/SIGTERM) is not
implemented, and shutdown is by stdin closure only.

## 9. Remaining limitations and unverified items

- Entire Phase 6 measurement plan: NOT MEASURED (no toolchain).
- Benchmark harness: NOT WRITTEN, deliberately, because it could not be compiled or run.
- Real `rustfmt`: NOT VERIFIED.
- CI execution: NOT VERIFIED.
- Physical aarch64 and Termux device testing: NOT VERIFIED.
- SIGINT/SIGTERM handling: NOT IMPLEMENTED. Shutdown is by stdin closure.
- WebTunnel and Snowflake: unsupported, refused when enabled. Not implemented.
- SNI manipulation and padding: NOT IMPLEMENTED.
- Findings 2–4 in §5 remain documented limitations.
- Segmentation is application-level write splitting. It does not control TCP packet
  boundaries and is not a DPI bypass guarantee.

## 10. Phase 7 status

Phase 7 has not started. No release artifact was generated, signed, published, or
distributed.

## Next step to finish Phase 6

1. Provide a Rust toolchain (rustup with network access to `static.rust-lang.org`, or a
   preinstalled cargo) with the `rustfmt` and `clippy` components.
2. Run the three required commands and record their exact output.
3. Write and run the benchmark harness, then fill §2–§4 with measured values only.
4. Repeat the concurrency and privacy suites and record the counts.

---

## Update (Phase 7): Termux verification results, as reported by the project owner

The original sections above are unchanged. They record the sandbox state when Phase 6
was written. The results below were supplied by the project owner after that, from a
Termux session. The coding agent did not reproduce them, and it had no access to the
device.

Environment (owner-reported):

- Platform: Android, aarch64, Termux, ordinary user space, no root.
- `rustc` 1.100.1, `cargo` 1.100.1.
- OpenSSL and OpenSSL3 were updated before the run.
- The run was made without changes to the project source or tests.

Build and lint (owner-reported):

| Check | Result |
|---|---|
| `cargo clippy --workspace --all-targets -- -D warnings` | PASS |
| `cargo build --workspace` | PASS |
| `cargo build --workspace --target x86_64-unknown-linux-gnu` on Termux | Not claimed. Not executed. |

CLI execution (owner-reported, on Android/aarch64 Termux):

- `check`, `status`, and `run` with `config/example.toml` executed successfully.
- This shows that these commands run in Termux user space. It does not show that every
  networking feature works on every Android device.

Crate tests (owner-reported): the majority of crate tests passed. Exactly three tests
failed. The exact pass count was not provided, so it is not recorded here.

1. `commands::privacy_tests::run_logs_stdout_and_report_never_expose_planted_values`
   at `crates/piyazche-cli/src/commands/privacy_tests.rs:140:5`. The assertion expected an
   unresolved hostname to fail. On the Termux run the result was `0`, which is success.
2. `outbound::relay::tests::a_stalled_write_fails_by_idle_and_counts_exactly_what_the_peer_received`
   at `crates/piyazche-net/src/outbound/relay.rs:491:28`. The test expected `TimedOut`
   while writing 8 MiB to a loopback peer that did not read. The write returned `Ok(())`.
3. `outbound::relay::tests::shutdown_interrupts_a_stalled_write_promptly`
   at `crates/piyazche-net/src/outbound/relay.rs:529:28`. The test expected shutdown to
   interrupt the stalled 8 MiB write. The write returned `Ok(())`.

These three failures are open. They are not resolved, flaky, or platform-specific. Their
root cause and the fix are analysed in `docs/reports/final-project-completion.md`, and
no fix has been applied yet. The full Termux test suite is therefore **FAIL** (three
failures) and is not a pass.

Labels used: PASS and FAIL as above; NOT VERIFIED for the x86_64 build on Termux and for
anything the agent did not run.
