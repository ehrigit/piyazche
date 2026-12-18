# `piyazche` — Execution Roadmap

> **Document:** Phased implementation and validation plan  
> **Version:** 0.2  
> **Primary targets:** Linux x86_64/aarch64 and Android via Termux  
> **Execution principle:** Establish a known-good baseline, integrate real transport capabilities, then add measured and coordinated traffic strategies.

## Delivery alignment (phase numbering)

This roadmap was written before implementation, and its phase numbers no longer match
what has been delivered. The history is not rewritten: the phase sections below keep
their original text, and their checklists are not ticked here. The delivered phases below are numbered by the
implementation requests for this project, not by this roadmap:

| Delivered phase | Scope delivered | Where this roadmap covers it |
|---|---|---|
| 1 | Workspace, CLI, configuration, logging and diagnostics | Phase 1 (sections 1.1–1.4) |
| 2 | SOCKS5 inbound, direct TCP outbound, bidirectional relay, bind and health bind check | Partly section 2.2 (portable network baseline). |
| 9 | Path registry, health engine (transport vs endpoint), selection policy (manual/prefer/auto), bounded adaptive fallback | Sections 2.3 (health model), 2.4 (selection policy), and the path-level part of 5.3 (fallback and adaptation). See `docs/adr/0007`. |
| 3 | Coordination (execution plan, refusal, degrade or reject), application-level segmentation, SNI and padding reported as not implemented | Partly sections 4.1 and 4.3 (strategy contract, segmentation) and 5.2 (planner). SNI (4.2) and padding (4.4) are **not** implemented. |
| 10 | Optional Tor transport via the Arti client library (`arti-transport` feature): real Tor streams as a selection-pool path with ADR 0007 health/fallback semantics | Partly sections 3.1 (transport adapter) and 5.3 (fallback and adaptation). See `docs/adr/0008`. |
| 4 | Fault tolerance, resource bounds, stability tests, cross-platform readiness | Partly section 6.4 (reliability). Section 6.1 and 6.2 (Linux and Termux matrix) are **not** verified; see `docs/platforms.md`. |

Items that are still open in this roadmap:

- **Roadmap Phase 3 is partly delivered.** WebTunnel shipped in delivered
  Phase 8 as an in-process transport (`docs/reports/phase-8-webtunnel-transport.md`)
  and joined the selection pool in delivered Phase 9. Delivered Phase 10 adds
  real Tor via the optional Arti backend (`docs/adr/0008`), including Arti
  bridges/pluggable transports through Arti's own boundary (user-provided PT
  binaries or loopback listeners; none bundled). The in-process webtunnel is
  not a Tor PT and is not supplied to Arti (ADR 0004, ADR 0008 §6); Snowflake
  over Tor is configurable through the same Arti PT boundary (managed or
  unmanaged external `snowflake-client` plus a Snowflake bridge line) but
  bridge setups are unverified end-to-end. The `[transports.snowflake]` executable
  adapter remains unimplemented: enabling it is always refused, even under
  `degrade`.
- **The Phase 0 review gate is unresolved.** Its exit checklist is not complete, so
  the "do not start broad implementation" gate is open. Work has proceeded under the
  scope in `GOALS.md`; this gate has not been formally closed.
- Roadmap Phase 5 is partly delivered: delivered Phase 9 implements path-level
  adaptive fallback (classify, cooldown, re-plan, bounded attempts, no
  mid-stream migration) under `docs/adr/0007`. The combined-profiles scope of
  roadmap Phase 5 has not started. The integration, behavioral-consistency, and
  release-readiness work done after Phase 4 is a separate scope and is recorded
  in `docs/adr/0006-status-single-source-and-degrade-conflicts.md`.

## 0. Instructions to the coding AI agent

Read `GOALS.md` before making changes. It is the scope authority. This roadmap defines the execution order and review gates.

### 0.1 Required working behavior

- Inspect the repository before modifying it. Preserve existing working code and conventions unless a documented reason requires change.
- Work in small commits or reviewable pull requests. Do not combine several phases into one large implementation.
- Before a phase, state the files/interfaces expected to change and the acceptance criteria being targeted.
- After a phase, report changed files, key design decisions, commands run, test results, target platforms tested, known limitations, and next steps.
- Do not invent support for a platform, binary, protocol, or privilege level. Verify it.
- Do not create fake feature toggles. A module is either implemented, explicitly experimental, or unavailable; status must say which.
- Keep ordinary baseline networking available throughout the project.
- Do not repeatedly retry a failing path without collecting evidence and applying backoff.
- When a technical dead-end or unexpected network behavior occurs, follow the mandatory bottleneck/DPI-feedback process in Section 10.
- Do not proceed past a review gate until the owner/advisor has reviewed the report.

### 0.2 Phase completion rule

A phase is complete only when:

1. The deliverables exist.
2. Acceptance tests pass.
3. Documentation matches actual behavior.
4. Failure paths are tested.
5. Platform support claims are evidence-based.
6. The implementation report is delivered.
7. The review gate is accepted.

Compilation alone is not completion.

---

## Phase 0 — Repository reconnaissance and architecture decisions

**Goal:** Understand the existing repository and settle the minimum architecture needed for a fast, maintainable baseline.

### Tasks

1. Inspect repository tree, current branch, git status, recent commits, existing README, license, Cargo files, CI, and tests.
2. Identify existing code that must be preserved. Do not overwrite or reorganize unrelated files without approval.
3. Confirm the intended project license with the owner. Do not invent a license.
4. Select and document:
   - MSRV and Rust toolchain policy.
   - Linux x86_64 and aarch64 target triples.
   - Async runtime and networking stack, with alternatives considered.
   - CLI parser and TOML configuration approach.
   - Logging/tracing approach.
   - Error model and exit-code conventions.
   - Whether initial code should be a compact workspace or a single crate with clean modules.
5. Research maintained upstream Tor pluggable-transport integration options for WebTunnel and Snowflake:
   - Supported client/managed-transport interfaces.
   - Required Tor runtime and external executable(s).
   - Linux x86_64/aarch64 availability.
   - Termux/Android feasibility and known blockers.
   - License and distribution constraints.
6. Do not commit to an external binary until its provenance, maintenance status, interface, architecture support, and licensing are understood.
7. Create ADRs for major decisions. If evidence is incomplete, record the uncertainty and a validation task.

### Deliverables

- `docs/REPOSITORY_ASSESSMENT.md`
- `docs/adr/0001-workspace-and-crate-boundaries.md`
- `docs/adr/0002-async-and-networking-stack.md`
- `docs/adr/0003-config-and-cli.md`
- `docs/adr/0004-tor-transport-integration-options.md`
- Initial `README.md`
- CI baseline for Linux x86_64
- A short list of verified external transport candidates and unresolved questions

### Exit checklist

- [ ] Existing repository state and working code are understood.
- [ ] Linux x86_64/aarch64 and Termux are explicitly prioritized.
- [ ] Windows/macOS are deferred in v1 planning.
- [ ] MSRV, toolchain, CLI, config, and async choices are documented.
- [ ] WebTunnel/Snowflake integration candidates are researched, not guessed.
- [ ] License status is clear.
- [ ] CI can run a minimal Rust check.
- [ ] Architecture review accepts the proposed baseline.

**Review gate:** Do not start broad implementation until the repository assessment and initial ADRs are reviewed.

---

## Phase 1 — Fast baseline: workspace, CLI, configuration, logging

**Goal:** Deliver a small, compiling, unprivileged Rust CLI with a versioned config and a usable baseline command surface. No packet manipulation is required yet.

### 1.1 Repository structure

Use the smallest structure that supports clean boundaries. A possible workspace is:

```text
piyazche/
├── Cargo.toml
├── Cargo.lock
├── rust-toolchain.toml
├── rustfmt.toml
├── README.md
├── GOALS.md
├── ROADMAP.md
├── .gitignore
├── .github/workflows/ci.yml
├── config/example.toml
├── docs/
│   ├── configuration.md
│   ├── testing.md
│   └── adr/
└── crates/
    ├── piyazche-cli/
    ├── piyazche-config/
    ├── piyazche-core/
    ├── piyazche-diagnostics/
    └── piyazche-testkit/
```

This is a starting point, not a requirement to create empty crates. Add transport and strategy crates when their contracts are ready.

### 1.2 CLI

Implement:

- `piyazche --help`
- `piyazche --version`
- `piyazche config validate --config <path>`
- `piyazche status`
- `piyazche check`
- `piyazche run`
- A diagnostic output mode, such as `piyazche diagnostics`, when useful.

Define consistent exit codes and error categories. Placeholder commands must say that functionality is not implemented; they must not return fake success.

### 1.3 Configuration

Implement typed, versioned TOML parsing and validation. The initial schema should reserve explicit sections for:

- `config_version`
- `logging`
- `health`
- `paths` or `endpoints`
- `transports.webtunnel`
- `transports.snowflake`
- `selection`
- `strategies.sni`
- `strategies.segmentation`
- `strategies.padding`
- `diagnostics`

A representative shape (illustrative; final typed schema is an implementation decision):

```toml
config_version = 1

[logging]
level = "info"
format = "text"

[health]
connect_timeout_ms = 3000
probe_interval_secs = 30
max_concurrent_probes = 8
failure_threshold = 3
cooldown_secs = 30

[selection]
mode = "auto"
fallback_enabled = true
unsupported_combination = "reject"

[transports.webtunnel]
enabled = false

[transports.snowflake]
enabled = false

[strategies.sni]
enabled = false

[strategies.segmentation]
enabled = false

[strategies.padding]
enabled = false
```

Do not claim these modules work in Phase 1. The purpose is to reserve explicit, validated configuration semantics. Unknown keys, invalid ranges, conflicting values, and unsupported schema versions must produce actionable errors.

### 1.4 Logging and diagnostics foundation

- Use structured events with stable event names/fields.
- Support log levels and text output; JSON output may be added if straightforward.
- Redact secrets, bridge strings, credentials, and private endpoint data.
- Never log payload bytes by default.
- Add correlation/run IDs that do not encode personal identity.
- Define a diagnostic report schema early so later phases can add fields without inventing a new format.

### Deliverables

- Compiling CLI and selected workspace layout.
- Typed config parser, validator, and example.
- Stable error types and exit codes.
- Structured logging and redaction tests.
- `docs/configuration.md`.
- `docs/testing.md`.
- CI for format, Clippy, tests, and Linux x86_64 build.

### Acceptance checklist

- [ ] `cargo fmt --all -- --check` passes.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes, with any exception documented.
- [ ] `cargo test --workspace` passes.
- [ ] `piyazche --help` and `--version` work.
- [ ] Example config validates.
- [ ] Invalid config fails before any network activity or child process startup.
- [ ] All three transport/strategy toggles are represented independently in config.
- [ ] No fake transport implementation is presented as working.
- [ ] Logs redact test secrets.

**Review gate:** Review the CLI, config schema, diagnostic event model, and crate boundaries before networking implementation.

---

## Phase 2 — Core networking, path registry, health engine, and selection

**Goal:** Build the working baseline and a policy engine that can compare configured paths without relying on DPI-specific behavior.

### 2.1 Path model and transport contracts

Define shared types for:

- Path identity and type.
- Endpoint/bridge configuration reference.
- Transport state: disabled, unavailable, stopped, starting, ready, degraded, failed, stopping.
- Capability declaration.
- Probe result and error category.
- Health observation.
- Selected path and selection explanation.

Define a transport lifecycle contract that later WebTunnel and Snowflake adapters can implement. Keep the initial concrete transport path simple (for example, direct TCP/TLS connectivity to configured test endpoints).

### 2.2 Portable network baseline

Implement:

- DNS resolution.
- TCP connect checks.
- Optional TLS handshake checks using maintained libraries.
- Per-operation timeout and cancellation.
- Bounded concurrency and bounded retries.
- Graceful shutdown.
- Useful normalized errors while retaining diagnostic causes.

Do not use raw sockets or packet injection in this phase. Do not disable TLS verification.

### 2.3 Health model

Track applicable measurements:

- Last attempt and last success.
- Success/failure state.
- Recent latency samples.
- Consecutive failures and bounded failure ratio.
- Timeout count.
- Cooldown and administrative enabled state.
- Observation age.

Use a bounded in-memory model initially. Persisted history is not required for the first prototype.

### 2.4 Selection policy

Implement documented `manual`, `prefer`, and/or `auto` semantics only if each is clearly defined.

The selector must:

- Consider only configured and enabled paths.
- Exclude unavailable or cooling-down paths.
- Use recent observations.
- Apply hysteresis/minimum dwell time.
- Avoid rapid flapping.
- Produce a human-readable selection explanation.
- Be deterministic in unit tests.

Transport health and endpoint health must remain distinct. A reachable local proxy does not prove its upstream bridge is healthy.

### 2.5 Test fixtures

Create local loopback fixtures for:

- Successful connection.
- Connection refused.
- Delayed response.
- Timeout.
- TLS success and certificate failure.
- Server shutdown during an attempt.
- Multiple paths with different health histories.

CI must not depend on arbitrary public endpoints.

### Deliverables

- Baseline network engine.
- Path registry and shared transport lifecycle contract.
- Health state model and selector.
- `check`, `status`, and baseline `run` behavior.
- Local test servers/fixtures.
- Test report showing selection decisions and timing.

### Acceptance checklist

- [ ] Every probe has a timeout and cancellation path.
- [ ] Concurrency, retries, and memory are bounded.
- [ ] Health transitions are unit-tested.
- [ ] Selector is deterministic under test.
- [ ] Disabled paths are never selected.
- [ ] A failing path cannot stall the process indefinitely.
- [ ] Selection reason is visible in status/diagnostics.
- [ ] Baseline behavior is retained as a reference for later phases.

**Review gate:** Demonstrate endpoint selection using only local fixtures. Do not start DPI strategy work until this is stable.

---

## Phase 3 — First-class WebTunnel and Snowflake transport modules

**Goal:** Integrate real, maintained pluggable-transport implementations as independently toggleable paths, with process supervision and policy-based selection.

This phase must begin with a short integration design review based on the research from Phase 0. Do not write a custom WebTunnel or Snowflake implementation merely to avoid dependency work.

### 3.1 Common transport adapter

Implement the shared transport lifecycle:

- Validate enabled state and configuration.
- Detect executable/runtime dependencies and versions.
- Check target architecture and platform support.
- Start the external process or supported managed transport.
- Wait for an explicit readiness signal.
- Expose the local connection interface expected by the integrated Tor client/runtime.
- Track process health separately from end-to-end path health.
- Collect bounded, sanitized diagnostics.
- Stop gracefully and clean up child processes on every exit path.

The adapter must distinguish “process started” from “transport ready” and “end-to-end connection works.”

### 3.2 WebTunnel module

- **Status (Phase 8):** delivered as an in-process transport in
  `piyazche_net::outbound::webtunnel` (config `transports.webtunnel`:
  `enabled` + `wss_url` + optional `ca_file`, selected only via
  `selection.preferred = "webtunnel"`). The external
  `piyazche-transport-webtunnel` adapter and its executable validation were
  **not** adopted; see `docs/adr/0004` and
  `docs/reports/phase-8-webtunnel-transport.md`. The remaining bullets below
  describe that deferred external-adapter work.
- Implement a dedicated `piyazche-transport-webtunnel` adapter.
- Support independent `enabled` configuration.
- Validate bridge/configuration requirements.
- Validate configured executable path, version, permissions, and arguments.
- Integrate using the selected maintained upstream interface.
- Provide readiness, health, shutdown, and diagnostic states.
- Document bootstrap time, bridge availability, latency, throughput, and runtime dependency trade-offs.
- Add a test using a controlled fixture or mocked process protocol; add a separate real integration test where a valid bridge and test environment are available.

### 3.3 Snowflake module

- Implement a dedicated `piyazche-transport-snowflake` adapter.
- Support independent `enabled` configuration.
- Validate client/runtime dependencies and supported invocation mode.
- Track startup, broker/rendezvous/proxy readiness states to the extent exposed by the upstream implementation.
- Add startup timeout, bounded backoff, and restart limits.
- Ensure variable proxy availability is represented as a health observation, not a fatal application crash.
- Document expected latency/throughput variability and external infrastructure dependency.
- Test process supervision with fixtures and real integration only when a supported runtime/environment is available.

### 3.4 Termux feasibility gate

Before declaring either transport supported on Termux:

- Verify a compatible executable or supported build path exists for the actual Android ABI.
- Verify it can run under the Termux UID and filesystem model.
- Verify required networking features are available without root.
- Verify child process startup, signals, and cleanup.
- Verify CA roots and local interface behavior.
- Run a real-device test.

If no viable upstream binary/build path exists, mark the transport unavailable on Termux with a precise reason. Do not fake support or silently fall back to a different transport.

### 3.5 Selection and fallback

- Integrate both transports into the common path registry.
- Verify independent enable/disable behavior.
- Support a preferred transport and policy-based automatic choice.
- Permit fallback only to another configured, enabled, eligible path.
- Apply backoff and cooldown after failures.
- Never restart a failed transport in a tight loop.
- Do not migrate an active stream unless the upstream protocol and client design explicitly support it.

### Deliverables

- WebTunnel transport adapter.
- Snowflake transport adapter.
- Runtime dependency checks and version reporting.
- Child-process supervision and cleanup.
- Independent config toggles and CLI status.
- Selection/fallback integration.
- Linux x86_64 integration report; aarch64 and Termux support matrix with evidence.
- ADR documenting upstream implementations and versions.

### Acceptance checklist

- [ ] WebTunnel and Snowflake are distinct modules.
- [ ] Each can be enabled/disabled independently.
- [ ] Disabled transports are never started, including during fallback.
- [ ] Missing executable/runtime is reported clearly.
- [ ] Process startup is not mistaken for readiness.
- [ ] Child processes are cleaned up on success, failure, cancellation, and shutdown.
- [ ] Health policy can choose between enabled eligible paths.
- [ ] Backoff prevents retry storms.
- [ ] Termux support claims are based on real-device tests.
- [ ] Documentation does not claim `piyazche` is a Tor relay or full anonymity network.

**Review gate:** Advisor reviews integration boundaries, dependency licensing/provenance, process supervision, and platform claims.

---

## Phase 4 — Strategy modules: SNI/ClientHello, segmentation, and padding

**Goal:** Add each traffic-handling capability as an independent module with explicit layer semantics, capability declarations, and controlled tests.

### 4.1 Strategy contract

Define a strategy interface with:

- Stable module ID and version.
- Independent enable/disable state.
- Required capabilities.
- Supported transport/path types.
- Supported platform list.
- Configuration validation.
- Ordering constraints.
- Known conflicts.
- Maximum resource/overhead bounds.
- Planning/activation result.
- Runtime diagnostics and outcome metrics.

The coordinator must validate the complete active set before opening a connection.

### 4.2 SNI and ClientHello module

Tasks:

- Implement protocol-aware inspection using maintained libraries where feasible.
- Determine whether a safe, supported hook exists in the selected TLS stack.
- Preserve certificate and hostname verification.
- Handle unsupported ECH/extension/library cases explicitly.
- Limit any transformation experiment to controlled, authorized test configurations with well-defined peer identity.
- Do not implement brittle arbitrary TLS byte rewriting as a shortcut.
- Add tests with local TLS fixtures, valid certificates, wrong-host certificates, and unsupported configurations.

Deliverable: an observable, independently toggleable SNI/ClientHello module. It may initially support inspection only if safe transformation is not technically justified.

### 4.3 Segmentation module

Tasks:

- Implement application-write chunking as the first user-space experiment.
- Document that write boundaries are not guaranteed packet boundaries.
- Add a separate capability declaration for any future packet-level operation.
- Keep raw packet, IP fragmentation, and capture code out of the portable baseline.
- Enforce chunk-size and buffer bounds.
- Test byte-for-byte payload integrity and cancellation.
- Compare application-level write behavior with lab packet captures where available; document offload/loopback limitations.

Deliverable: independently toggleable, measurable user-space segmentation experiment with no false claim of wire-level control.

### 4.4 Padding module

Tasks:

- Specify the exact protocol layer and framing in which padding is legal.
- Reject configurations that attempt to mutate opaque encrypted payloads without protocol support.
- Add maximum padding size and overhead ratio.
- Keep disabled by default.
- Measure added bytes, latency, throughput, and payload integrity.
- Test boundary conditions and ensure padding cannot cause unbounded memory growth.

Deliverable: a bounded padding experiment only for a protocol/layer where correctness can be demonstrated. If no safe supported layer exists in v1, implement configuration validation and explicit unsupported status rather than a fake data-path feature.

### 4.5 Baseline comparison

Every strategy must be compared against baseline using identical fixtures and test conditions:

- Success rate.
- Handshake/request completion.
- Latency and time to first byte.
- Throughput where meaningful.
- Bytes added.
- CPU and memory use where measurable.
- Failure categories.

### Deliverables

- Strategy registry and module contracts.
- SNI/ClientHello module.
- Segmentation module.
- Padding module or explicit documented unsupported state.
- Local test harness and comparison report.
- Strategy-specific documentation under `docs/strategies/`.

### Acceptance checklist

- [ ] Every strategy has an independent toggle.
- [ ] Every strategy declares requirements, supported paths, and limitations.
- [ ] TLS verification is never disabled.
- [ ] Segmentation documentation distinguishes writes, TCP segments, and IP fragments.
- [ ] Padding is protocol-safe, bounded, and measured.
- [ ] Every module has unit/integration tests and a baseline comparison.
- [ ] Unsupported platform behavior is explicit.

**Review gate:** Advisor reviews protocol correctness and whether each feature's claimed effect matches its actual implementation layer.

---

## Phase 5 — Coordination engine, combined profiles, and adaptive fallback

**Goal:** Ensure independently toggleable modules cooperate through a shared execution plan instead of acting as isolated features.

This phase is mandatory. Do not consider Phase 4 complete at product level until combined behavior is coordinated.

### 5.1 Shared connection context

Define a minimal context containing:

- Target/protocol intent.
- Selected transport/path.
- Platform and detected capabilities.
- TLS stack/hook availability where relevant.
- Relevant socket/MTU information only if reliably measured.
- Enabled module set and user parameters.
- Health and recent strategy outcome signals.
- Session correlation ID.

Do not pass payloads or secrets to the planner.

### 5.2 Capability and compatibility planner

Implement:

- Capability declarations for each transport and strategy.
- Required and optional feature semantics.
- Conflict and ordering rules.
- Parameter validation and cross-module constraints.
- A deterministic execution-plan output.
- Clear results: supported, supported with explicitly allowed degradation, or rejected.

Examples to test:

- WebTunnel selected while Snowflake is disabled.
- Snowflake selected while WebTunnel is disabled.
- Both enabled with automatic selection and fallback.
- WebTunnel selected with padding enabled when the selected integration does not expose a safe padding layer.
- Snowflake selected with segmentation enabled where only local application writes can be controlled.
- SNI handling combined with segmentation where ordering cannot be guaranteed.
- An unavailable capability on Termux.
- All optional strategies disabled.

### 5.3 Fallback and adaptation

- Never activate disabled modules.
- If an optional module is unavailable, degrade only when the user policy explicitly allows it.
- Reject unsupported required combinations before sending traffic.
- On path failure, consider only enabled and healthy alternatives.
- Apply cooldown and bounded backoff.
- Record the reason and selected replacement.
- Do not switch an active stream without explicit protocol support.
- Feed strategy outcomes into health observations, but do not infer causation from one failed attempt.

### Deliverables

- Shared context model.
- Capability registry.
- Combination validator/planner.
- Explicit fallback/degradation policy.
- Tests for compatible, incompatible, and partially available module sets.
- CLI/status output showing planned versus active modules.
- Documentation of supported combinations by platform.

### Acceptance checklist

- [ ] Modules remain independently toggleable.
- [ ] Combined modules receive shared context.
- [ ] Planner validates the full combination before connection.
- [ ] Conflicting parameters cannot be applied independently.
- [ ] Unsupported combinations reject or degrade only according to explicit policy.
- [ ] Disabled transports never participate in fallback.
- [ ] Active stream migration is not attempted without protocol support.
- [ ] Plan and fallback reasons are visible in diagnostics.

**Review gate:** Architecture and advisor review the compatibility matrix and representative combined profiles.

---

## Phase 6 — Linux and Termux validation, performance, and stabilization

**Goal:** Validate the primary targets in real environments, resolve platform bottlenecks, and prepare a reliable v1 candidate.

### 6.1 Linux target matrix

Build and test at minimum:

| Target | Requirement |
|---|---|
| `x86_64-unknown-linux-gnu` | Primary CI and runtime test target. |
| `aarch64-unknown-linux-gnu` | Build and runtime test on representative ARM64 Linux. |
| `x86_64-unknown-linux-musl` | Evaluate static-oriented build; verify runtime behavior. |
| `aarch64-unknown-linux-musl` | Add if dependency/toolchain support is practical and verified. |

Do not call a binary “fully static” without checking its actual dynamic dependencies and runtime assumptions. Verify DNS, TLS root certificates, external process paths, and signal handling.

### 6.2 Termux/Android test plan

Run on a real device and record:

- Android version and ABI.
- Termux version and package environment.
- Rust toolchain and target triple.
- Installation and executable path.
- Configuration/state/log directory behavior.
- Ordinary outbound TCP/TLS connectivity.
- Child process startup, readiness, signals, and cleanup.
- CA certificate availability.
- Background/foreground and process lifecycle behavior.
- Memory/CPU use during health checks and transport operation.
- WebTunnel/Snowflake availability or exact blocker.
- Raw socket/TUN/root-dependent capabilities as unavailable unless independently verified.

Do not equate Termux support with device-wide routing or a `VpnService` application.

### 6.3 Build and dependency validation

- Add CI build jobs for primary Linux architectures where runners/toolchains are available.
- Test musl only when the dependency graph supports it.
- Pin or constrain external transport versions and report them.
- Verify binary provenance, checksums/signatures where available, licenses, and update process.
- Run dependency audit and license review.
- Avoid automatic downloads at runtime.

### 6.4 Reliability and performance

- Test graceful shutdown and child process cleanup.
- Test malformed configuration and corrupt state.
- Test DNS failure, endpoint churn, bridge outage, broker failure, and network loss.
- Test repeated failures for backoff correctness.
- Fuzz parsers/configuration inputs where practical.
- Add property tests for health and selection state machines.
- Benchmark baseline versus each strategy/profile on documented hardware and network conditions.
- Bound CPU, memory, file descriptors, logs, and process output.

### Deliverables

- Linux x86_64/aarch64 build and runtime reports.
- musl feasibility/results report.
- Termux real-device test report.
- Platform capability matrix.
- Dependency/license/security audit.
- Performance comparison report.
- Known limitations and troubleshooting documentation.
- `CHANGELOG.md` draft and release checklist.

### Acceptance checklist

- [ ] Linux x86_64 builds and passes integration tests.
- [ ] Linux aarch64 builds and has a runtime test.
- [ ] musl support is accurately classified as supported, experimental, or deferred.
- [ ] Termux is tested on a real Android device.
- [ ] Runtime dependency and external transport compatibility are documented.
- [ ] Child processes are cleaned up reliably.
- [ ] No unsupported raw socket/TUN/root feature is advertised.
- [ ] Benchmarks include reproducible conditions.
- [ ] CI, formatting, linting, tests, and audits pass.

**Review gate:** Advisor reviews the platform matrix, unresolved blockers, and release risks.

---

## Phase 7 — Release candidate and v1 hardening

**Goal:** Freeze scope, verify claims, and produce a maintainable first release.

### Tasks

- Freeze v1 feature scope; defer unproven strategies rather than shipping misleading behavior.
- Review all defaults: experimental strategies off by default; transport toggles explicit; bounded probes and retries.
- Review certificate validation and peer identity behavior.
- Review secrets/bridge configuration redaction.
- Review external binary provenance, versioning, license, and update instructions.
- Confirm fallback behavior and ensure no retry storms.
- Confirm diagnostics are local-only unless the user explicitly exports them.
- Publish installation, configuration, troubleshooting, platform limitations, and uninstall instructions.
- Produce release notes and a known-limitations section.
- Generate checksums and signed artifacts if signing infrastructure is available.
- Tag a release candidate, run the full acceptance suite, and obtain owner approval.

### Deliverables

- Release candidate artifacts for verified primary targets.
- Full test and platform report.
- Security/privacy review notes.
- `CHANGELOG.md`.
- Installation and removal documentation.
- Checksums/signatures where available.
- v1 release tag after explicit approval.

### Exit checklist

- [ ] v1 definition in `GOALS.md` is met.
- [ ] Every advertised module is implemented and tested, or clearly marked unsupported/deferred.
- [ ] WebTunnel and Snowflake have independent toggles and truthful platform status.
- [ ] Combined module behavior is validated by the coordinator.
- [ ] No known critical security issue remains unresolved.
- [ ] No universal bypass/anonymity claim is made.
- [ ] Artifacts match the documented targets.
- [ ] Owner approves release.

---

## 10. Mandatory technical bottleneck and DPI-feedback process

This process applies in every phase, not only the final testing phase.

### 10.1 When to stop and escalate

The coding agent must trigger this process when:

- A build or linker failure repeats after a reasonable, documented attempt.
- A dependency or external transport does not support Linux aarch64 or the Termux ABI.
- Termux restrictions prevent a planned operation.
- A WebTunnel/Snowflake process fails startup/readiness or repeatedly loses its upstream path.
- Field tests show unexpected resets, timeouts, throttling, handshake failures, or suspected DPI interference.
- A strategy fails to improve results or makes them worse.
- Combined modules produce invalid traffic or conflicting behavior.
- A proposed workaround requires disabling TLS verification, broad root access, unreviewed binaries, or a major architectural change.

### 10.2 Required diagnostic evidence

Create a sanitized report at `docs/diagnostics/` or the project issue tracker. Include:

```text
Report ID:
Timestamp:
Phase / commit:
OS / kernel / architecture:
Android / Termux version (if applicable):
Rust toolchain / target triple:
Dependency versions:
External transport executable and version:
Network environment (non-identifying summary):
Config version:
Selected path:
WebTunnel enabled/state:
Snowflake enabled/state:
SNI module enabled/state:
Segmentation module enabled/state:
Padding module enabled/state:
Coordinator plan:
Fallback policy:
Expected behavior:
Observed behavior:
Error category / exit status:
Relevant sanitized logs:
Timing / retry count:
Baseline comparison:
Reproduction steps:
Current hypothesis:
Alternative hypotheses:
Proposed next experiment:
Rollback / disable option:
```

Never include secrets, private keys, tokens, full private bridge lines, or personal addresses. Attach packet captures only when explicitly collected in a controlled and appropriate test, and describe their limitations.

### 10.3 Stop–capture–review–adapt sequence

1. Stop blind retries and apply bounded backoff.
2. Preserve the last known-good baseline and compare against it.
3. Capture the report above.
4. Classify the failure: code defect, dependency defect, platform constraint, configuration conflict, upstream outage, probable network interference, or inconclusive.
5. Send the report to the technical advisor AI and ChatGPT architecture owner.
6. Ask for competing hypotheses and a minimal experiment that distinguishes them.
7. Record the decision in an ADR or issue.
8. Update config, capability matrix, tests, and roadmap if assumptions change.
9. Resume implementation only with an explicit revised plan.

A suspected DPI event is not automatically proof of DPI. Record observable symptoms and confidence; distinguish direct evidence from inference.

### 10.4 Three-AI review loop

**ChatGPT — architect/specification owner**
- Maintains goals, architecture, roadmap, ADR proposals, and implementation prompts.
- Converts diagnostic evidence and advisor review into revised requirements and acceptance criteria.
- Does not claim code is correct without test evidence.

**Coding AI agent (for example, RNAI)**
- Inspects and modifies the repository.
- Implements only the approved scope.
- Runs tests/builds and produces structured reports.
- Stops at bottlenecks instead of repeatedly applying speculative workarounds.

**Technical advisor AI**
- Independently reviews protocol assumptions, trade-offs, platform feasibility, module interactions, and failure hypotheses.
- Identifies risks and alternative designs.
- Does not replace actual build/runtime tests.

When opinions conflict, request evidence and a minimal discriminating experiment. Record the final decision and its rationale. Do not let parallel AI suggestions create contradictory implementations.

---

## 11. Recommended implementation order and immediate next actions

The coding agent should execute this order:

1. Inspect repository and report current state.
2. Complete Phase 0 and submit architecture decisions.
3. Implement Phase 1 only; run CI and provide exact output.
4. Obtain review approval.
5. Implement Phase 2 and demonstrate selection with local fixtures.
6. Complete Phase 3 integration research and then real WebTunnel/Snowflake adapters, reporting unsupported platforms honestly.
7. Implement Phase 4 strategies one at a time, each with baseline comparisons.
8. Implement Phase 5 coordination and compatibility tests.
9. Validate Linux and Termux in Phase 6.
10. Complete Phase 7 only after all claims and limitations are reviewed.

### First coding-agent task

The first task is **repository reconnaissance only**. Do not start implementing transports or DPI techniques yet. Return:

- Current repository tree and git status.
- Existing build/test/CI state.
- Proposed minimal crate layout.
- Proposed Rust/networking/CLI/config dependencies with reasons.
- WebTunnel/Snowflake upstream integration candidates and unresolved Linux/Termux questions.
- Risks, assumptions, and proposed ADR list.
- A short Phase 1 implementation plan.

Wait for architecture/advisor review before making broad structural changes.
