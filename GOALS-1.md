# `piyazche` — Project Goals, Scope & Architecture

> **Document:** Project charter and architectural constraints  
> **Version:** 0.2  
> **Status:** Working specification for v1  
> **Primary implementation language:** Rust  
> **Primary environments:** Linux x86_64/aarch64 and Android through Termux  
> **Product form:** High-performance, modular, observable command-line client

## 1. Project identity and vision

`piyazche` is an anti-censorship and Deep Packet Inspection (DPI)-circumvention client. Its purpose is to help a user establish and maintain connections to explicitly configured, authorized destinations when network filtering, protocol discrimination, throttling, resets, or other forms of interference make ordinary connectivity unreliable.

The project is not a collection of unrelated packet tricks. It is a coordinated networking system with:

- A baseline connection engine.
- A registry of configured destinations, bridges, and transport paths.
- Health measurement and policy-based path selection.
- Independently controllable transport and traffic-handling modules.
- A coordination layer that evaluates whether enabled modules can safely and coherently operate together.
- Structured diagnostics and a repeatable feedback loop that turns observed failures into engineering decisions.

The engineering standard is evidence, not claims. A strategy is useful only when controlled tests and field observations show that it improves a stated outcome under a documented environment and configuration. `piyazche` must never promise a universal bypass for every ISP, country, firewall, DPI appliance, protocol, or destination.

### 1.1 What the project is trying to achieve

1. Make a working baseline connection path reliable before introducing experimental behavior.
2. Give users explicit control over available transport paths, including independently enabled or disabled WebTunnel and Snowflake modules.
3. Measure endpoint and transport health and select among eligible paths using transparent policy.
4. Provide modular, independently toggleable traffic-handling experiments such as ClientHello/SNI handling, stream segmentation, and padding.
5. Coordinate enabled modules through shared connection context and policy so that combinations do not contradict one another or produce accidental protocol corruption.
6. Detect unsupported combinations and platform capabilities before attempting them.
7. Make connection decisions, failures, and fallbacks observable and reproducible.
8. Prioritize Linux and Termux rather than spreading v1 effort across every desktop and mobile platform.

### 1.2 What success means

Success is not “the program connected once.” For every supported path or strategy, success must be described using relevant measures, such as:

- DNS resolution result and duration.
- TCP connection result and duration.
- TLS handshake outcome, where applicable.
- Transport bootstrap and bridge connection outcome.
- Application-level request or test transaction result.
- Time to first byte, round-trip latency, throughput, timeout rate, and connection stability.
- Selected transport, selected endpoint/bridge, active module set, fallback reason, and resource overhead.

A test report must identify the OS, architecture, network conditions, configuration version, enabled modules, and test endpoint. Results from one network must not be presented as guarantees for another.

## 2. Target platforms and explicit priorities

### 2.1 Primary v1 targets

| Priority | Platform | v1 expectation |
|---|---|---|
| P0 | Linux x86_64 | Primary development, CI, integration testing, and release target. |
| P0 | Linux aarch64 | Primary supported target; build and runtime testing on representative ARM64 Linux systems. |
| P0 | Android through Termux | User-space CLI build and real-device testing; no assumption of root or system-wide VPN access. |

The project should be designed so that portable Rust components can later be reused elsewhere, but that portability must not delay the primary targets.

### 2.2 Termux and Android constraints

A Termux binary is an Android user-space process, not a privileged Android networking service.

The v1 Termux target must:

- Run under the Termux application UID and use networking APIs available to that process.
- Work without root for ordinary outbound TCP/TLS connections and supported user-space transport clients.
- Be tested on a real Android device, not accepted solely on the basis of cross-compilation.
- Account for Android/Termux filesystem paths, app sandboxing, process lifecycle, battery/background restrictions, architecture, linker/ABI constraints, CA certificate availability, and signal handling.
- Detect and report unavailable capabilities instead of assuming desktop Linux behavior.
- Avoid relying on systemd, Linux desktop service managers, or paths that do not exist in Termux.
- Keep configuration, state, cache, logs, and external transport executable paths configurable or derived from appropriate Termux directories.

Root access is not implied by Termux. Raw sockets, packet capture, interface configuration, firewall rules, and device-wide routing may be unavailable to an ordinary Termux process. If a feature requires root, a kernel facility, a privileged helper, or an Android system API, it must be marked as such and must not be silently enabled.

**A full Android VPN application is not part of v1.** Device-wide or per-app routing normally requires an Android application using `VpnService` and its lifecycle/permission model. That is a separate future product or companion application. A successful Termux CLI build must never be described as a full Android VPN.

### 2.3 Secondary and deferred targets

- Windows: deferred; keep portable code clean, but do not let Windows-specific work block v1.
- macOS: deferred; keep portable code clean, but do not let macOS-specific work block v1.
- iOS: out of scope for v1.
- Embedded routers and custom firmware: out of scope for v1.

Do not add CI complexity or platform abstractions for hypothetical targets unless they solve a concrete current requirement.

## 3. Functional architecture at a glance

The runtime should be organized as a pipeline:

1. **Configuration loader** parses and validates the user configuration.
2. **Capability discovery** determines which operating-system and runtime features are available.
3. **Path registry** loads configured direct endpoints, WebTunnel paths, Snowflake paths, and any future supported path types.
4. **Health engine** collects bounded observations for each configured path.
5. **Policy engine** selects an eligible path and an allowed module profile.
6. **Coordination engine** validates the combined module set, resolves parameter conflicts, and constructs a coherent execution plan.
7. **Transport adapters** establish the selected underlying connection path.
8. **Traffic-handling modules** apply only the transformations supported by that path and platform.
9. **Diagnostics and telemetry-local-to-process** record decisions, outcomes, and failure evidence without collecting user payloads or uploading telemetry.

The actual data path must remain explicit. For example, selecting Snowflake is a transport-path decision; enabling padding is a traffic-handling policy decision. They are not interchangeable controls.

## 4. First-class transport modules: WebTunnel and Snowflake

WebTunnel and Snowflake are first-class, independently toggleable transport capabilities. They must appear in the architecture, configuration model, CLI/status output, tests, and roadmap. They must not be represented as vague future ideas or hidden behind a single generic “Tor mode” switch.

### 4.1 Shared transport-module contract

Each transport module must expose a common lifecycle contract, adapted to the actual implementation:

- Module identity and version.
- User enable/disable state.
- Runtime availability and dependency status.
- Configuration validation.
- Capability declaration (supported operating systems, path requirements, and limitations).
- Start/bootstrap operation.
- Health/probe interface, where meaningful.
- Connection or local-listener readiness information.
- Shutdown and cleanup.
- Structured status and diagnostic events.
- Failure classification suitable for path selection and fallback.

The common interface must not pretend all transports behave identically. Each module may have transport-specific configuration and health signals, but it must integrate with common orchestration and reporting.

### 4.2 Independent toggles and route selection

The user must be able to:

- Enable WebTunnel while disabling Snowflake.
- Enable Snowflake while disabling WebTunnel.
- Enable both and allow policy to select between them.
- Disable both and use another configured path, if one is available.
- Explicitly prefer or pin a path for diagnostic purposes.
- Configure an ordered preference or policy-based selection mode.
- Define whether fallback is allowed, which alternatives are eligible, and how long to wait before declaring a path unhealthy.

Enabling both does **not** mean both transports must be run simultaneously for one connection. The default is one selected path per connection/session unless a future, explicitly designed feature requires otherwise. The policy engine may switch a new connection to a healthy alternative. It must not silently migrate an active stream unless the transport and application protocol explicitly support safe migration.

If a transport is disabled, the policy engine must never start it as an automatic fallback. If all eligible transports are disabled or unhealthy, fail clearly and explain the reason.

### 4.3 WebTunnel integration realities

WebTunnel is a Tor pluggable transport intended to make a Tor connection resemble ordinary web traffic by using a WebTunnel bridge. In `piyazche`, it should be treated as a bridge/transport adapter, not as a custom HTTP proxy implemented from scratch.

Engineering requirements:

- Prefer integration with a maintained, compatible Tor pluggable-transport implementation or external transport executable, using its documented managed-transport/control protocol where applicable.
- Treat the Tor client/runtime and the WebTunnel transport executable as explicit runtime dependencies if the chosen integration requires them.
- Validate executable presence, version, permissions, arguments, bridge configuration, and startup readiness.
- Do not bundle an unverified binary or silently download/execute a binary at runtime.
- Do not assume that a normal HTTPS-looking connection guarantees reachability or concealment from every censor.
- Measure bridge availability, bootstrap duration, connection success, latency, and throughput.
- Document bridge distribution/configuration requirements and the fact that a usable bridge configuration is needed.
- Ensure the WebTunnel process is supervised, its output is parsed safely, and it is shut down without orphaning child processes.

The exact external implementation and protocol integration must be selected through an ADR after checking maintained upstream options and their Linux/Android compatibility. Do not invent a private protocol that claims to be WebTunnel-compatible.

### 4.4 Snowflake integration realities

Snowflake is a Tor pluggable transport that uses a broker and volunteer-provided proxy infrastructure, with rendezvous/connectivity mechanisms that can involve WebRTC and supporting services. It has different operational characteristics from a fixed bridge endpoint.

Engineering requirements:

- Prefer a maintained Snowflake client/pluggable-transport implementation rather than reimplementing broker, WebRTC, NAT traversal, or proxy coordination in v1.
- Treat the required Tor runtime and Snowflake client/transport executable as explicit dependencies when using an external process integration.
- Verify actual support for the target Linux architectures and Termux/Android environment before claiming support.
- Report dependency missing, startup failure, broker failure, proxy unavailability, and transport readiness as distinct states.
- Expect variable availability, additional bootstrap time, latency, and throughput variation because proxy capacity and network conditions are not fully controlled by the user.
- Do not treat a failed Snowflake attempt as proof that the entire network is unreachable.
- Avoid aggressive restart loops or repeated broker/proxy requests after a clear failure; use backoff and health policy.
- Do not claim that Snowflake makes the entire application an anonymity network or that it provides guarantees beyond the behavior of the integrated Tor stack.

The exact client binary, supported invocation mode, and Android feasibility must be confirmed against maintained upstream documentation and tested artifacts. Record the chosen implementation and version in an ADR.

### 4.5 Tor boundary and product claims

`piyazche` v1 is an anti-censorship/DPI-resilience client that may integrate with Tor pluggable transports. It is **not**:

- A Tor relay, bridge operator, directory authority, or volunteer proxy.
- A replacement for the Tor protocol or Tor Browser.
- A new general-purpose anonymity network.
- A guarantee of anonymity, unlinkability, or protection against all traffic analysis.
- A claim that every application on the device is routed through Tor.

If an external Tor client is used, describe the actual boundary precisely: which traffic enters the local Tor SOCKS interface, which transport is used by Tor, and which traffic remains outside that path.

## 5. Independently toggleable traffic-handling modules

Every traffic-handling capability must be independently enabled or disabled. Modules must have explicit capabilities, configuration validation, lifecycle, diagnostics, and tests.

At minimum, the architecture must reserve distinct modules for:

1. TLS ClientHello/SNI handling.
2. Stream/application-write segmentation experiments.
3. Packet-level segmentation or fragmentation capability adapters, only where supported and justified.
4. Traffic padding.

A module being present in the architecture does not mean every platform can execute it. Runtime capability detection and clear unsupported states are mandatory.

### 5.1 TLS ClientHello and SNI handling

The SNI extension is part of the TLS ClientHello and helps a server select a virtual host. It is not a substitute for authenticating the intended server.

Requirements:

- Keep ClientHello parsing/inspection separate from transport selection and from TLS certificate validation.
- Prefer maintained TLS/protocol libraries; do not write a general-purpose TLS stack.
- Preserve certificate-chain and hostname verification for the intended peer.
- Never silently disable verification, accept arbitrary certificates, or treat a changed SNI as proof of peer identity.
- Account for TLS version, extension ordering, session resumption, library behavior, and Encrypted ClientHello (ECH), which can change what is observable or modifiable.
- Make any supported SNI transformation explicit, opt-in, and limited to configurations where the user controls or is authorized to test both ends and the intended identity semantics are clear.
- If the chosen TLS library does not expose a safe supported hook, report the limitation instead of attempting brittle byte surgery on an established TLS implementation.
- Record the configured mode and outcome without logging sensitive handshake contents.

SNI-related behavior must be tested against controlled TLS servers with valid certificates and explicit expected hostnames. Do not advertise “SNI spoofing” as a guaranteed bypass.

### 5.2 Segmentation and fragmentation

These terms must remain distinct in documentation and code:

- **Application write chunking:** Splitting writes in user space. The OS may coalesce or re-segment them.
- **TCP segmentation:** TCP segment boundaries are normally selected by the OS/network stack and may be affected by offload.
- **IP fragmentation:** Splitting an IP datagram into fragments; behavior differs from TCP segmentation and may be dropped or reassembled by middleboxes.

Requirements:

- Implement a user-space write-chunking experiment first, behind its own module toggle.
- Do not claim that application write sizes determine wire packet sizes.
- Treat raw packet injection, IP fragmentation, packet capture, and interface manipulation as separate privileged/platform-specific capabilities, not as ordinary portable Rust socket features.
- Detect whether a requested operation is supported on the current platform and execution mode.
- Bound chunk sizes, buffers, queues, and retries.
- Test payload integrity and compare application-level observations with lab packet captures where available.
- Keep packet-level functionality disabled unless its prerequisites and behavior have been verified for the current platform.

### 5.3 Traffic padding

Padding changes observable data sizes and adds overhead; it does not automatically hide timing, destination, or all traffic characteristics.

Requirements:

- Give padding its own enable/disable switch.
- Define the exact protocol/layer where padding is applied.
- Do not mutate arbitrary TLS records or encrypted protocol payloads unless the protocol and implementation explicitly support that operation.
- Set strict maximum padding bytes, maximum overhead ratio, and any rate/latency budgets.
- Keep padding disabled by default until its protocol safety and overhead are tested.
- Measure added bytes, latency, throughput impact, and payload integrity.
- Report unsupported combinations instead of silently dropping or relocating padding to a different layer.

## 6. Modularity with coordinated execution

This is a central architectural requirement.

**Independent modules must not become blind silos.** Every module has its own toggle and implementation boundary, but active modules must participate in a shared planning and coordination process.

### 6.1 Two required control dimensions

The design must support both:

**A. Independent control**

- Each transport (WebTunnel, Snowflake, and future transports) has an independent `enabled` state.
- Each traffic-handling module has an independent `enabled` state.
- Each module can be inspected, tested, and disabled without rewriting unrelated modules.
- The user can select or prefer a transport path and configure fallback policy.

**B. Coordinated execution**

- Modules receive a shared, immutable connection/session context plus the policy signals they need.
- A coordinator validates the requested combination before connection establishment.
- Modules declare capabilities, requirements, conflicts, ordering constraints, and parameter ranges.
- A single policy decision resolves incompatible settings; modules must not independently mutate shared parameters without coordination.
- The coordinator produces an explicit execution plan that can be logged and tested.
- Runtime outcomes feed back into path and strategy health.

### 6.2 Shared context

The shared context should contain only information needed for correct planning, such as:

- Target identity and protocol intent.
- Selected transport/path identity.
- Platform and detected capabilities.
- Whether the path is direct, local-proxy-mediated, or pluggable-transport-mediated.
- TLS implementation and supported hooks, where known.
- MTU or socket capability information only when reliably available.
- Configured strategy toggles and parameter limits.
- User policy (strict, preferred, or automatic).
- Current health observations and recent strategy outcomes.
- Connection/session identifiers for correlation (not user identity).

Do not pass payload contents or secrets into modules merely for convenience.

### 6.3 Capability declarations and compatibility planning

Each module must declare:

- Required capabilities.
- Supported path types.
- Supported platforms.
- Configuration constraints.
- Ordering requirements.
- Known incompatibilities.
- Whether it can be bypassed or safely disabled when unavailable.
- Whether its effect is per connection, per stream, or per transport process.

Before execution, the coordinator must evaluate the active set and return one of:

- **Supported:** the exact requested combination is valid.
- **Supported with degradation:** a documented optional behavior is omitted under an allowed policy.
- **Rejected:** a required module or constraint cannot be satisfied.

Do not silently reinterpret a user configuration.

### 6.4 Example coordination cases

These are design examples, not claims that every combination is technically valid:

- **WebTunnel + padding:** The coordinator must know which layer WebTunnel exposes. Padding may only be applied at a supported layer; it must not corrupt the pluggable transport framing.
- **Snowflake + segmentation:** User-space chunking may affect writes to a local transport interface but may not control the actual WebRTC/TCP packets. The status must state the real layer of effect.
- **SNI handling + segmentation:** If both are enabled, the coordinator must know whether the TLS stack exposes a safe ClientHello hook and whether segmentation applies before or after the relevant handshake bytes. If the implementation cannot guarantee the order, reject or explicitly degrade the combination.
- **SNI handling + padding:** Padding must not alter TLS framing or certificate validation. If the chosen protocol layer does not support safe padding, reject that combination.
- **WebTunnel + Snowflake:** They are alternative transport paths by default, not two independent layers to stack on one connection. Policy may choose one for a new connection and fall back to the other if enabled and healthy.
- **All modules disabled:** Use the ordinary configured baseline path if one exists; otherwise report that no eligible path is available.

### 6.5 Fallback and degradation rules

Fallback must be explicit and deterministic:

1. Never start a disabled module.
2. Never disable TLS verification to rescue a failing path.
3. Never silently change the target hostname or peer identity.
4. If an optional module is unavailable and policy permits degradation, continue with a clearly reported reduced plan.
5. If a required module is unavailable or a combination is unsafe, reject the plan before sending traffic.
6. If a selected transport fails, apply bounded backoff and select only among enabled, configured, healthy alternatives.
7. Do not endlessly retry the same failing path.
8. Do not migrate an active stream unless the transport/application protocol explicitly supports safe migration.
9. Report every fallback reason and the module/path state at the time of the decision.

## 7. Health engine and route selection

The health engine must distinguish transport health from endpoint health and strategy effectiveness.

### 7.1 Measurements

Where applicable, collect:

- DNS result and resolution duration.
- TCP connect duration and outcome.
- TLS handshake outcome.
- Pluggable transport process startup/readiness.
- Bridge/broker/bootstrap status.
- Application-level probe result.
- Latency, throughput, timeout and failure rates.
- Last success, last failure, and consecutive failures.
- Strategy-specific success/failure and overhead.
- Measurement age and confidence.

Not all signals apply to all transports. Do not compare incomparable metrics as if they were identical.

### 7.2 Selection policy

- Only consider configured and enabled paths.
- Exclude unavailable paths and paths in cooldown.
- Use recent measurements and bounded observation windows.
- Prefer stable paths over tiny latency improvements when reliability policy requires it.
- Use hysteresis/minimum dwell time to prevent flapping.
- Make deterministic choices in tests.
- Support user policy modes such as `manual`, `prefer`, and `auto` only when their semantics are documented.
- Explain why a path was selected or rejected.

Health is evidence, not a guarantee of future success. Probes must be bounded, configurable, and limited to user-configured destinations/bridges.

## 8. Configuration and CLI requirements

### 8.1 Configuration principles

Use a versioned TOML configuration for v1 unless a documented technical reason justifies a change.

The schema must express, at minimum:

- Global configuration version.
- Logging and diagnostics settings.
- Health-check timeouts, intervals, concurrency, and cooldowns.
- Configured endpoint/bridge/path definitions.
- Transport module enablement for WebTunnel and Snowflake independently.
- Transport-specific runtime dependency and bridge/client configuration.
- Path selection preference and fallback policy.
- Independent toggles for SNI handling, segmentation, and padding.
- Strategy parameters and hard limits.
- Policy for unsupported combinations (`reject` by default; optional degradation only when explicitly allowed).
- Platform-specific overrides only where genuinely needed.

Do not put secrets, private bridge credentials, or tokens in checked-in examples. Support protected files or environment variables where a secret is required. Validate configuration before opening network connections or starting child processes.

### 8.2 CLI baseline

The initial CLI should include:

- `piyazche --help`
- `piyazche --version`
- `piyazche config validate`
- `piyazche status`
- `piyazche check`
- `piyazche run`
- A diagnostic/report command or equivalent output mode.

The exact command syntax may evolve, but it must remain discoverable and stable. Provide human-readable output first and machine-readable JSON output for automation where practical.

### 8.3 Runtime controls

Provide a safe way to inspect the active plan and module state. Users must be able to understand:

- Which transport is enabled, selected, starting, ready, failed, or disabled.
- Which traffic-handling modules are enabled and actually active.
- Which modules were skipped and why.
- Whether a capability is unavailable on this platform.
- Which fallback was attempted and its result.

## 9. Rust architecture and implementation principles

### 9.1 Workspace boundaries

Prefer a Cargo workspace with cohesive, purpose-specific crates when complexity warrants it. A smaller initial workspace is acceptable; do not create empty crates simply to match a diagram.

Suggested boundaries:

```text
crates/
  piyazche-cli/          # CLI, process lifecycle, user-facing output
  piyazche-config/       # TOML schema, validation, migration
  piyazche-core/         # shared types, errors, policies, orchestration contracts
  piyazche-net/          # portable socket and connection abstractions
  piyazche-health/       # probes, observations, health state, selection
  piyazche-transports/   # transport registry and shared lifecycle contracts
  piyazche-transport-webtunnel/
  piyazche-transport-snowflake/
  piyazche-strategies/   # strategy registry and coordinator
  piyazche-strategy-sni/
  piyazche-strategy-segmentation/
  piyazche-strategy-padding/
  piyazche-platform/     # capability detection and platform adapters
  piyazche-diagnostics/  # structured events, reports, redaction
  piyazche-testkit/      # local fixtures and integration helpers
```

The exact split should follow dependency reality. If external Tor pluggable transports are supervised as child processes, their adapters should remain thin and should not reimplement those transports.

### 9.2 Dependency direction

- CLI depends on config, core, diagnostics, and orchestration.
- Core owns shared domain types and traits; it must not depend on CLI.
- Transport adapters implement shared transport contracts.
- Strategy modules implement shared strategy contracts.
- Coordinator depends on contracts/capability metadata, not on concrete module internals where avoidable.
- Platform adapters expose narrow capability interfaces.
- Testkit is a dev/test dependency only.
- Avoid circular dependencies and hidden global mutable state.

### 9.3 Performance and reliability

- Use async I/O where concurrency is useful and measurable.
- Bound all concurrency, queues, buffers, retries, child-process output, and timeouts.
- Support cancellation and graceful shutdown.
- Avoid busy loops, unbounded tasks, and uncontrolled restart storms.
- Profile before optimizing hot paths.
- Keep unsafe code out of core; any unavoidable unsafe block must be small, justified, and tested.
- “Zero overhead” is not a credible blanket guarantee. Target low, measured overhead with published test conditions.

### 9.4 External process supervision

For WebTunnel, Snowflake, and any external transport helper:

- Do not download and execute binaries automatically at runtime.
- Verify configured executable paths and report missing or incompatible dependencies.
- Capture stdout/stderr without unbounded buffering.
- Parse only documented machine-readable or stable protocol output where possible.
- Avoid logging secrets or full bridge lines.
- Track child process identity and lifecycle.
- Apply startup timeout, readiness checks, graceful termination, and forced cleanup timeout.
- Prevent orphan processes on normal exit, errors, and cancellation.
- Never assume that a process being alive means its transport is ready.

## 10. Diagnostics, technical bottlenecks, and DPI-feedback loop

A mandatory feedback loop governs implementation and field testing. The coding agent must not continue repeating a broken approach after evidence shows a technical dead end.

### 10.1 Trigger conditions

The feedback process is required when any of the following occurs:

- Compilation or linking fails repeatedly for a target.
- A dependency does not support the target architecture or Termux ABI.
- An external transport executable cannot start, becomes incompatible, or fails readiness.
- A platform capability is unavailable or requires privileges outside the v1 model.
- Real-world testing shows unexplained resets, timeouts, throttling, handshake failure, bridge unavailability, or strategy ineffectiveness.
- Two modules conflict, produce invalid traffic, or degrade one another.
- A workaround requires unsafe assumptions, disabling certificate verification, broad privilege escalation, or a major architecture change.
- Performance or resource use is materially worse than the baseline.

### 10.2 Required response — stop, capture, review, adapt

When triggered, the coding agent must:

1. **Stop blind retries.** Do not keep hammering the same endpoint, bridge, dependency, or code path. Use bounded attempts and backoff.
2. **Preserve the baseline.** Re-run or retain a known-good baseline test where possible so the failure can be compared.
3. **Capture evidence.** Create a structured diagnostic report with:
   - Timestamp and test run ID.
   - OS, kernel, architecture, Termux version/Android version when relevant.
   - Rust toolchain, target triple, dependency and external binary versions.
   - Network environment description at a non-identifying level.
   - Sanitized configuration and exact enabled/disabled module states.
   - Selected path, execution plan, module ordering, and fallback policy.
   - Expected result and actual result.
   - Error category, exit status, relevant sanitized logs, timings, and retry count.
   - Packet-capture or protocol evidence only when lawfully and safely available.
   - What changed since the last known-good run.
4. **Classify the bottleneck.** Distinguish code defect, dependency defect, platform limitation, configuration conflict, endpoint/bridge outage, likely network interference, and inconclusive evidence.
5. **Escalate for review.** Present the evidence and options to the technical advisor AI and the architecture/specification owner (ChatGPT). Do not disguise assumptions as findings.
6. **Compare alternatives.** Propose the smallest viable next experiments, including a rollback or disable-module option.
7. **Update the plan.** Record the decision in an ADR or issue; update configuration, compatibility matrix, test cases, and roadmap if scope or assumptions changed.
8. **Resume deliberately.** Continue only after the revised hypothesis and test are clear.

### 10.3 Diagnostic privacy and safety

- Do not collect application payloads by default.
- Redact credentials, tokens, private keys, sensitive bridge strings, and user-specific addresses.
- Do not upload diagnostics automatically.
- Make packet capture an explicit local test action and document its privilege/privacy implications.
- Avoid recording personal identifiers in correlation IDs.
- Keep diagnostic reports reproducible but sanitized.

### 10.4 Three-AI workflow

The project uses three complementary roles:

| Role | Responsibility | Expected output |
|---|---|---|
| ChatGPT — architect/specification owner | Architecture, requirements, documentation, ADR proposals, coding-agent prompts, interpretation of technical evidence | Updated specifications, scoped implementation instructions, acceptance criteria |
| Coding AI agent (for example, RNAI) | Repository inspection, implementation, tests, builds, diagnostics, and implementation reports | Small commits/PRs, test evidence, structured bottleneck reports |
| Technical advisor AI | Independent review of trade-offs, protocol correctness, platform constraints, edge cases, and proposed workarounds | Review findings, risks, alternatives, and recommendation |

Workflow rules:

- The coding agent owns implementation, not unilateral scope expansion.
- The advisor reviews technical trade-offs but does not replace reproducible tests.
- ChatGPT maintains the architecture/specification and converts review outcomes into actionable instructions.
- Conflicting recommendations must be resolved through evidence and a recorded decision, not by silently choosing one.
- Every phase ends with a report and review checkpoint.
- No AI role may claim a feature works without test evidence appropriate to that claim.

## 11. Security, privacy, and operational boundaries

- Use the tool only on devices, networks, and endpoints the user is authorized to access.
- Do not add arbitrary port scanning, credential harvesting, payload interception, covert persistence, or undisclosed traffic forwarding.
- Do not disable TLS peer verification as a workaround.
- Do not silently change DNS, routing tables, firewall rules, or system proxy settings.
- Do not require root/admin for the ordinary v1 user-space path.
- Do not collect or upload telemetry by default.
- Redact secrets and sensitive endpoint/bridge configuration from logs.
- Review dependencies for maintenance, security, and license compatibility.
- Make network-affecting behavior explicit and reversible.
- Ensure shutdown stops child processes and background tasks.

## 12. v1 non-goals

The following are explicitly out of scope unless the project owner approves a separate roadmap revision:

1. Universal DPI bypass or guaranteed access on every network.
2. A full Tor implementation, Tor relay, bridge operator, or anonymity-network claim.
3. A full Android `VpnService` application or device-wide routing.
4. Windows/macOS production support as a v1 release requirement.
5. Mandatory root, kernel modules, custom drivers, or privileged packet injection.
6. Custom TLS implementation or TLS interception.
7. Disabling certificate validation or impersonating unrelated services.
8. Automatic discovery/scanning of arbitrary public endpoints or bridges.
9. A GUI, cloud dashboard, account system, telemetry backend, or subscription service.
10. Automatic runtime downloads/execution of unverified binaries.
11. Unbounded retry, aggressive probing, or uncontrolled transport restart loops.
12. Combining modules without a compatibility plan and test evidence.

## 13. Definition of a credible v1

A credible v1 must:

- Build and run on Linux x86_64 and aarch64.
- Have a real Termux user-space build and real-device test report, with unsupported capabilities clearly listed.
- Provide a validated, versioned configuration and stable CLI.
- Provide a working baseline connection and bounded health/selection engine.
- Model WebTunnel and Snowflake as separate first-class transports with independent toggles, dependency checks, status, and policy integration. A transport may be marked unsupported on a target if verified implementation/runtime support is not available; it must not be faked.
- Provide independently toggleable SNI, segmentation, and padding strategy modules, with actual support claims limited to implemented/tested behavior.
- Coordinate combinations through a capability-aware planner.
- Provide explicit fallback/degradation/rejection behavior.
- Include local integration tests and reproducible diagnostic reports.
- Pass formatting, linting, tests, and supported-target CI.
- Document measured limitations and avoid universal bypass claims.

## 14. Architecture decision rule

When choosing between designs, prefer the option that:

1. Preserves protocol correctness and peer authentication.
2. Works in the unprivileged Linux/Termux user-space model.
3. Reuses maintained upstream transport implementations instead of reimplementing complex protocols.
4. Has explicit capability and compatibility semantics.
5. Can be tested in a controlled environment.
6. Produces observable, measurable outcomes.
7. Keeps modules independently controllable but centrally coordinated.
8. Minimizes complexity without hiding important behavior.

Record consequential choices in `docs/adr/` with context, alternatives, decision, consequences, evidence, and revisit conditions.
