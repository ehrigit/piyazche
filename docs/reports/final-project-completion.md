# piyazche — final project completion report

> **Superseded in part (Phase 8):** the WebTunnel transport is now implemented
> as an in-process bridge — see `docs/reports/phase-8-webtunnel-transport.md`.
> This report records the pre-Phase-8 state.

## Outcome: PROJECT NOT CLOSED

One or more mandatory Phase 7 acceptance criteria are unsatisfied or unverified. The
reasons are listed in §3 and §15. The working implementation is preserved. Nothing in
this report marks a result as passing unless a run produced that result.

Labels: **PASS** (executed and passed), **FAIL** (executed and failed), **NOT VERIFIED**
(not executed or not verifiable), **NOT MEASURED**, **BLOCKED** (external or environmental
constraint), **NOT IMPLEMENTED** (intentionally unsupported).

---

## 1. Project scope and final architecture

piyazche is a std-only Rust command-line client for a local SOCKS5 listener. Its
crates:

- `piyazche-core`: shared vocabulary (error categories, module identifiers and states,
  implementation status). Single source of truth for what this build runs.
- `piyazche-config`: versioned TOML parsing, defaults, ranges, and cross-field validation.
- `piyazche-net`: SOCKS5 inbound, `ConnectionContext`, `Coordinator` and `ExecutionPlan`,
  direct TCP outbound, relay, and application-level ClientHello segmentation.
- `piyazche-diagnostics`: event buffer, log formats, centralized redaction, report schema.
- `piyazche-cli`: commands, exit codes, and the `run` lifecycle (stop by stdin closure).

Dependencies: none beyond the standard library. `Cargo.lock` lists 5 workspace packages
and no registry or git sources (checked by reading the file in Phase 6).

Capability boundaries (see also §11): SOCKS5 inbound, direct TCP outbound, relay,
coordinator, and ClientHello segmentation are implemented. SNI manipulation, padding,
WebTunnel, Snowflake, and SIGINT/SIGTERM handling are not.

## 2. Completed phases and commit history

Branch `arena/c9750b01-piyazche`, the target named in the request, has this history on
the remote (`git log`, fetched in this session):

| Commit | Subject |
|---|---|
| `e0564b8` | Phase 1: workspace, CLI, configuration, logging and diagnostics foundation |
| `cc05972` | Phase 2: local SOCKS5 inbound, direct TCP engine, run/check/status networking |
| `da8797a` | Phase 3: coordination layer, segmentation strategy, and Phase 2 follow-ups |
| `7b41af8` | Phase 3: complete coordination tests, relay totals, and binary strategy tests |
| `9ebeb3a` | Complete Phase 4 stability and resource management |
| `29f7f2c` | Apply rustfmt to the whole workspace (layout only) |
| `523685e` | Phase 5: integrate crates, make status and counters truthful |

`main` at `1bcebaa` is a merge of PR #1 from that branch, so it contains the same content.
The session branch for this work is `arena/353f9bd6-piyazche`, which holds the Phase 6
report commit `3beea54` on top of `main`.

The request named `arena/c9750b01-piyazche` as the target branch. The session branch
is `arena/353f9bd6-piyazche`. All work was done on the session branch, as the session
rules require. No other branch was created or switched.

Phase 6 (`docs/reports/phase-6-final-verification.md`) is BLOCKED: no Rust toolchain was
available in the agent's sandbox, so no benchmark was run and no test was executed there.
The owner later supplied Termux results, recorded in that report's Update section.

Phase numbering conflict. `ROADMAP.md` defines its own Phase 6 (Linux and Termux
validation, performance) and Phase 7 (release candidate and v1 hardening). The request
used the same names for those objectives, so the roadmap definition was used as the
authoritative Phase 7 scope. The roadmap's delivered-phase table at its top is the
documented mapping; it is not changed here.

## 3. Phase 7 deliverables and acceptance results

Source: `ROADMAP.md`, "Phase 7 — Release candidate and v1 hardening", and `GOALS.md` §13.

| Requirement | Status | Evidence |
|---|---|---|
| Freeze v1 feature scope; defer unproven strategies | PASS (documentation), owner freeze NOT VERIFIED | `README.md` Status; `CHANGELOG.md` |
| Defaults: experimental strategies off; transport toggles explicit; bounded probes | PASS by reading | `crates/piyazche-config/src/model.rs` defaults: strategies and transports `enabled: false`; `upload: Never`. Probe ranges bounded in `validate.rs`. Probing itself NOT IMPLEMENTED |
| Certificate validation and peer identity | NOT IMPLEMENTED (no TLS client exists) | `README.md` |
| Secrets and bridge configuration redaction | PASS by reading (no bridge or credential config exists) | Configuration errors use fixed text plus key and line (Phase 6 audit) |
| External binary provenance, versioning, licence, update instructions | NOT IMPLEMENTED for transports. **BLOCKED** for licence | No transport executable is run. README Licence: no licence chosen |
| Fallback behaviour; no retry storms | PASS by reading (no fallback, no retries in the outbound path). `fallback_enabled` validated only | `status` output states "no fallback runs in this build" |
| Diagnostics local-only | PASS by reading | `upload = "never"` is the only accepted value; no file or network export in production code |
| Installation, configuration, troubleshooting, platform limitations, uninstall | PARTIAL. Install and removal added in `README.md`. Troubleshooting section NOT WRITTEN | `README.md` "Install and remove"; `docs/platforms.md` |
| Release notes and known-limitations section | PASS (draft, unreleased) | `CHANGELOG.md` |
| `CHANGELOG.md` | PASS | `CHANGELOG.md` |
| Checksums and signatures | **BLOCKED** (no artifacts generated; no signing infrastructure available to the agent) | §12 |
| Release candidate artifacts for verified primary targets | **BLOCKED** (no toolchain in agent sandbox; Termux verification incomplete; no owner approval) | §12 |
| Tag release candidate; run full acceptance suite | **FAIL / BLOCKED**. Full suite not passing on Termux (3 failures); Linux results not re-run in this session | §6, §7 |
| Owner approval | **BLOCKED** (not given) | — |

Exit checklist (`ROADMAP.md`):

- [ ] v1 definition in `GOALS.md` met: **NOT MET**. Requires CI, a complete Termux test
  report, and passing tests on supported targets.
- [x] Every advertised module implemented and tested, or clearly marked unsupported or
  deferred: met for the modules listed in §11, which are labelled.
- [~] WebTunnel and Snowflake have independent toggles and truthful platform status: toggles
  exist and are refused when enabled. `GOALS.md` allows "unsupported" if it is stated.
  Met with that limitation.
- [x] Combined module behaviour validated by the coordinator: Phase 3 and 5 tests cover
  the implemented combinations, including conflicts under both policies.
- [ ] No known critical security issue remains unresolved: **UNVERIFIED**. The source
  review (§8) found none critical, but the three Termux failures are unresolved, and the
  review is not a formal audit.
- [x] No universal bypass or anonymity claim: documentation states the limits.
- [ ] Artifacts match the documented targets: **BLOCKED**, no artifacts.
- [ ] Owner approves release: **NOT MET**.

## 4. Phase 6 benchmark results and measurement limitations

**NOT MEASURED.** No benchmark was run in any environment that the agent could access.
The Termux run reported in §5 did not include benchmarks. No throughput, latency,
connection-time, CPU, or memory figure exists in this project's records. The Phase 6
report states the methodology that was planned and why no harness was committed.

## 5. Termux environment details

Owner-reported (not reproduced by the agent):

- Platform: Android, aarch64, Termux, ordinary user space, no root.
- `rustc` 1.100.1, `cargo` 1.100.1.
- OpenSSL and OpenSSL3 updated before the run.
- No changes to project source or tests for the run.

## 6. The original three Termux test failures (preserved as observed)

Recorded exactly as provided by the owner. Not resolved, not flaky, not platform-specific
until the investigation in §7 shows evidence.

1. `commands::privacy_tests::run_logs_stdout_and_report_never_expose_planted_values`.
   Location `crates/piyazche-cli/src/commands/privacy_tests.rs:140:5`. Expected an
   unresolved hostname to fail. Observed result `0`.
2. `outbound::relay::tests::a_stalled_write_fails_by_idle_and_counts_exactly_what_the_peer_received`.
   Location `crates/piyazche-net/src/outbound/relay.rs:491:28`. Expected `TimedOut` while
   writing 8 MiB to a non-reading loopback peer. Observed `Ok(())`.
3. `outbound::relay::tests::shutdown_interrupts_a_stalled_write_promptly`.
   Location `crates/piyazche-net/src/outbound/relay.rs:529:28`. Expected shutdown to
   interrupt the stalled 8 MiB write. Observed `Ok(())`.

Locations were checked in the repository in this session: line 140 is
`assert_ne!(code, 0, "unresolvable name must fail")`; line 491 is
`result.expect_err("a stalled peer must fail the write")`; line 529 is
`result.expect_err("shutdown must end the write")`. They match the reported lines.

## 7. Root-cause analysis and fixes

No fix has been applied. The reason is in the last paragraph of this section.

### Failure 1: privacy test, unresolved hostname

Evidence (read from the code):

- The test's bad-host constant is `planted-host-9b07.invalid`. The assertion at line 140
  requires a non-zero reply, that is, a failed connection.
- A reply of `0` means the SOCKS5 CONNECT was answered with success. The test uses port 9
  for that connect.

Exact assumption that failed: the test assumes that `.invalid` (reserved by RFC 6761) is
always answered with NXDOMAIN by the resolver in use. The test also assumes that the
resulting connection attempt fails.

Classification: **a test assumption that is not portable, combined with an environmental
condition.** The resolver on the device answered for a name it should not have answered,
or the name resolved to an address and a connection then succeeded. The owner's report
says the name "resolved successfully". The code does not show which address was returned,
or whether port 9 accepted the connection, and the agent could not reproduce it. The
exact mechanism is therefore **not established**. It needs one more diagnostic run on the
device, which records the resolution outcome without printing the address into a shared
report.

Privacy property versus environmental assumption. The test mixes two things. One is the
privacy property: planted values must not appear in output. The other is the functional
outcome of resolution. Only the first is a privacy requirement. The second depends on the
DNS in use.

Proposed fix (not applied, see the paragraph after the failure list):

- Keep every planted-value search unchanged, on the same output surfaces.
- Replace the line-140 outcome assertion with an assertion that the reply is either
  success or a resolution-failure reply (SOCKS5 reply `4`, host unreachable, as mapped in
  `reply_for_connect_failure`). Record which of the two occurred in the test failure
  message, so the environment is visible.
- Keep resolution-failure coverage deterministic in a separate test that does not depend on
  public DNS. A resolver seam would be needed for that, which is a design choice for the owner.

### Failures 2 and 3: relay stalled-write tests

Evidence (read from the code):

- Both tests write an 8 MiB payload to a loopback peer that does not read, through
  `PolledWriter` and `write_counted`, with a 300 ms idle bound (test 2) or a 60 s bound
  stopped by shutdown after 50 ms (test 3).
- `write_counted` returns `Ok(())` only when every byte has been accepted by the socket.
  The tests require an error. Both tests therefore assume that the loopback socket cannot
  absorb 8 MiB before the peer reads.
- That assumption depends on kernel buffer sizes (send buffer, receive buffer, and their
  autotuning). It is not part of the application contract.

Classification: **a test assumption that is not portable, and a platform-specific
socket behaviour.** The production write loop is consistent with its documented contract.
When the kernel accepts all bytes, the correct result is `Ok`, which is what the code
returned.

Verification status of this explanation: **inference, not yet confirmed on the device**.
A single check on Termux would confirm or refute it: read `/proc/sys/net/ipv4/tcp_wmem`
and `tcp_rmem`, and record how many bytes the peer receives before a stall, if any. Those
values should be recorded in the report.

Proposed fix (not applied):

- Test the application contract deterministically with a `Write` test double. The double
  accepts a fixed prefix, then returns `TimedOut` or `WouldBlock` until a test flag is set
  or a deadline passes. This covers the idle-timeout error kind, exact byte counts, and
  shutdown promptness, without any dependence on kernel buffers. Both tests keep their
  current assertions on the error kind, the count, and the timing bound.
- Keep a real-socket test. It must not assume a buffer size. It should count the bytes
  accepted before a stall, if one occurs, and assert the same invariants (count equals bytes
  received; bounded time). If no stall occurs within the test's bound, the test must say so
  and fail visibly rather than pass silently, because a silent pass would weaken the test.
  Owner decision: whether that failure is acceptable on platforms with large buffers.
- Do not change production code to fail writes early. That would violate the requirement
  to keep exact successful-write semantics.

### Why no fix is applied in this report

The fixes above are Rust test and seam changes. The agent has no compiler in its sandbox,
and the only environment that runs the tests is the device, which the agent cannot reach.
Changing tests that cannot be compiled, and committing them as fixes, would produce
unverified code in a release-candidate branch. The working implementation is therefore
preserved. The proposed changes are ready for the owner or the agent to apply once a
toolchain is available, and each must be verified on Termux and on Linux before it counts.

## 8. Security and privacy audit summary

Scope: source review in Phase 6 (`docs/reports/phase-6-final-verification.md` §5), plus
the privacy-related checks in this phase. This is not a formal security audit. A passing
test suite does not prove the absence of vulnerabilities, and no security certification
has been performed.

Findings and status:

| Finding | Severity and rationale | Component | Status |
|---|---|---|---|
| Resolver calls cannot be cancelled; helper thread lasts until the call returns | Low. Threads bounded by the resolver limit (64); further connects fail with `resolver_busy` | `outbound/engine.rs` | Documented limitation |
| Segmentation delay can hold a connection up to about 15.75 s | Low. Bounded by config ranges; shutdown is checked every 50 ms | `strategy/segmentation.rs` | Documented |
| Panicked relay thread under-counts bytes for its direction | Low. Accuracy only; no data altered | `outbound/relay.rs` | Documented |
| Privacy test depends on DNS outcome for `.invalid` | Medium for verification integrity; no leak shown | `privacy_tests.rs` | Open. Fix proposed in §7 |
| Relay tests depend on kernel buffer sizes | Medium for verification integrity; no production defect shown | `relay.rs` tests | Open. Fix proposed in §7 |

Positive checks from source review (still source review, not tests): the listener is
loopback-only, enforced in configuration and at bind time; SOCKS5 greeting, domain, and
port fields are bounded; the ClientHello buffer is capped at one TLS record; reads poll a
deadline; configuration errors do not echo values; the code has no `unsafe`, no `libc`, and
no target-specific gating; diagnostics are never uploaded.

Privacy coverage in the existing suites (Phase 4 and 5, unchanged in this phase): planted
hostnames, addresses, and payload are checked in `run` output, logs, and reports. The
Termux run exercised this suite, and its one failure is the DNS-dependent assertion
described in §7. The planted-value checks themselves were not reported as failing.

Remaining privacy risk to state plainly: the privacy suite searches the surfaces it
enumerates. It is not proof that no value can appear elsewhere.

## 9. Platform verification matrix

Each row lists what was actually done. "Source review" is not a test, and "type-check" is
not a build.

| Platform | Source review | Type-check | Build | CLI run | Full test suite | Real device |
|---|---|---|---|---|---|---|
| Linux x86_64 | Done | Not in this session | Last recorded in Phase 5 (PASS, earlier session); NOT VERIFIED here | Not in this session | Last recorded in Phase 5: 309 passed, 0 failed (earlier session); NOT VERIFIED here | NOT VERIFIED |
| Linux aarch64 | Done | Phase 5, rustc 1.88.0, earlier session: PASS | NOT VERIFIED (no linker or run) | NOT VERIFIED | NOT VERIFIED | NOT VERIFIED |
| Android / Termux, aarch64, no root | Done | Not separately recorded | `cargo build --workspace`: PASS (owner report) | `check`, `status`, `run` with `config/example.toml`: executed (owner report) | **FAIL: 3 tests**, majority passed (owner report; exact count not provided) | Owner-reported on a device. Not reproduced by the agent |

Termux notes:

- Requirements: Termux user space, no root, Rust toolchain in Termux. OpenSSL and OpenSSL3
  were updated in the owner's run.
- Cross-build for `x86_64-unknown-linux-gnu` from Termux: NOT VERIFIED (not executed).
- Features needing capabilities beyond user space: none in the codebase. Root, Android
  `VpnService`, TUN, raw sockets, packet injection, system routing, and iptables are not used.
- Limits: the listener is loopback-only and can be reached by other local apps. Android may
  suspend `run`. Signal handling is not implemented; stop `run` by closing standard input.

## 10. Dependency status

- `Cargo.toml`: workspace members and path dependencies only.
- `Cargo.lock`: 5 workspace packages, 0 `source =` lines (checked by reading in Phase 6).
  Not re-checked with `cargo metadata`, because no toolchain is available.
- No external dependencies were added in Phase 6 or Phase 7.

## 11. Implemented and unsupported capabilities

| Capability | Status | Notes |
|---|---|---|
| Local SOCKS5 inbound | Implemented | CONNECT, no authentication, loopback only |
| Direct TCP outbound | Implemented | Connect and name-lookup timeout |
| Relay | Implemented | Idle timeout, half-close, shutdown |
| Coordinator / ExecutionPlan | Implemented | Validates before bind; `reject` and `degrade` |
| TLS ClientHello application-level segmentation | Implemented | Application writes, not TCP packets |
| SNI manipulation | NOT IMPLEMENTED | Refused under `reject`; dropped and reported under `degrade` |
| Padding | NOT IMPLEMENTED | Refused or reported; no bytes added |
| WebTunnel transport | NOT IMPLEMENTED (unsupported) | Independent toggle; enabling is refused |
| Snowflake transport | NOT IMPLEMENTED (unsupported) | Independent toggle; enabling is refused |
| Fallback and health probing | NOT IMPLEMENTED | Validated settings only |
| SIGINT / SIGTERM handling | NOT IMPLEMENTED | Stop by stdin closure only |
| SOCKS5 BIND and UDP ASSOCIATE | NOT IMPLEMENTED | Reply `0x07` |
| Certificate validation | NOT IMPLEMENTED | No TLS client |
| Packet-level segmentation, VPN, routing | NOT IMPLEMENTED and out of scope | Not required and not attempted |

## 12. Documentation and release status

Documentation updated in Phase 7:

- `docs/reports/phase-6-final-verification.md`: Update section with the Termux results.
- `docs/reports/final-project-completion.md`: this report.
- `docs/platforms.md`: Termux status changed to partially verified, with the three failures.
- `README.md`: platform status, documentation links, and install and removal.
- `CHANGELOG.md`: new, unreleased.
- `config/example.toml`: one comment corrected ("Phase 1" to "this build"). Comments only.

Release status: **not released.**

- No version bump was made. `Cargo.toml` remains `0.1.0`.
- No tag was created.
- No release artifacts were built. Reason: the agent has no toolchain, and the official
  Phase 7 gate requires verified artifacts and owner approval, neither of which is in place.
- No checksums or signatures were produced. There is no signing infrastructure available
  to the agent, and no artifact exists to sign.
- No publication, upload, or distribution was attempted.
- The owner has not approved a release.
- No licence is chosen. The repository states this, and no licence may be assumed.

## 13. Final commit hash and push status

- Branch: `arena/353f9bd6-piyazche` (session branch). Target named in the request:
  `arena/c9750b01-piyazche`, not used for this work.
- Commit: recorded in the final message of this session, after the push is confirmed.
- Push: determined by the command output at the end of this session. Do not treat this file
  as evidence of a push.

## 14. Release status

Not released. See §12.

## 15. Remaining NOT VERIFIED, NOT MEASURED, BLOCKED, and NOT IMPLEMENTED items

**FAIL**

- Termux full crate test suite: 3 failing tests (`privacy_tests.rs:140`, `relay.rs:491`,
  `relay.rs:529`). Not fixed. Fix proposed in §7, not applied.

**BLOCKED**

- Agent-side Rust build, test, clippy, and rustfmt runs: no toolchain in the agent's sandbox.
- Benchmarks and resource measurement: depend on a toolchain and a measurement method.
- Release artifacts, checksums, signatures, tag, and owner approval.
- Licence: none chosen.
- CI: not available to the agent.

**NOT VERIFIED**

- Linux x86_64 full test suite, clippy, and build in this session.
- Linux aarch64 build, link, and run. Type-check only (Phase 5, earlier session).
- Termux cross-build for `x86_64-unknown-linux-gnu`.
- Real `rustfmt` check.
- CI execution.
- Real-device testing beyond the owner's report.
- Any Android target other than Termux aarch64.

**NOT MEASURED**

- All benchmarks: throughput, latency, connection time, write counts under load,
  CPU, and memory.

**NOT IMPLEMENTED**

- SNI manipulation, padding, WebTunnel, Snowflake, adaptive fallback, health probing,
  SIGINT/SIGTERM handling, certificate validation, SOCKS5 BIND and UDP ASSOCIATE, and
  packet-level segmentation.
- Troubleshooting documentation (Phase 7 deliverable): not written.

## 16. Work that could not be completed, and why

- **Three Termux test fixes:** the root causes are analysed in §7, but the fixes are Rust
  changes that need a compiler and a device run to verify. None were applied.
- **Re-running the full suite, clippy, and build:** no toolchain is available in the
  agent's sandbox. The Termux results are the owner's, and the Linux results are from
  Phase 5.
- **Repeated concurrency and privacy runs:** require a toolchain.
- **Benchmarks:** require a toolchain and a harness, which was not committed because it
  could not be compiled.
- **Release, signing, approval, and licence:** require the owner or an external system.
  Nothing was published, signed, or distributed.

Preserved: the working implementation, all Phase 1–5 commits (not amended or rewritten), and
the original Termux observations.

## Closure statement

**PROJECT NOT CLOSED.** The implementation is preserved and documented. Phase 7's release
gate is not met: three Termux crate tests fail and are unresolved, the required test,
clippy, and build results were not re-run in this environment, benchmarks are not
measured, there is no CI, no artifact, no licence, and no owner approval. Phase 8 has not
been started.

## Addendum (final completion pass, after PR #5 merged)

The three Termux test failures recorded in section 6 have been addressed in
the test suite, following the analysis in section 7:

- Privacy test: the `.invalid` outcome assertion now accepts the two honest
  resolver outcomes (success or host-unreachable), records the actual reply
  in the failure message, and keeps a deterministic refused-loopback
  assertion. The blanket `<= 7` check from the earlier interim fix is gone.
- Relay stalled-write tests: a deterministic `Write` double now covers the
  idle-timeout and shutdown contracts with exact counts on every platform;
  the real-socket variants fill until a full second passes without progress,
  which is robust against kernel buffer autotuning.
- The interim fix from the owner (commit `581857e`) is superseded by the
  above; its root-cause analysis here was correct.

Also since that report: CI exists on `main` (`.github/workflows/ci.yml`,
`live-tor.yml`, `update-lockfile.yml`); several sleep-and-hope tests were
made deterministic (pipe-reader thread joins in the CLI harnesses,
signal-synchronized segmentation shutdown tests, event-synchronized
silent-handshake test); the endpoint/transport health-evidence split is
pinned by a unit test; `EndpointTarget` debug output redacts the host; and
Snowflake-over-Tor is documented through the Arti PT boundary with
copy-paste examples. Still open and owned outside this pass: re-running the
suite on the Termux device, benchmarks, licence, signing, and release
approval. The closure statement above remains accurate for those items.
