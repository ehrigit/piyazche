# Changelog

All notable changes to piyazche are recorded here. The crate version is `0.1.0`
(`Cargo.toml`). **No release has been tagged, built as a release artifact, signed, or
published.** The release is blocked; see `docs/reports/final-project-completion.md`.

## [Unreleased] — candidate, not released

### Implemented and tested in this build

- Deterministic test-suite fixes (no production behaviour change): the two
  relay stalled-write tests no longer depend on kernel buffer sizes — a
  `Write`-double now covers the idle-timeout and shutdown contracts exactly,
  and the real-socket variants fill until a full second without progress
  (autotuning-proof); the privacy test accepts the two honest resolver
  outcomes for a `.invalid` name (success or host-unreachable, recorded in
  the failure message) while keeping a deterministic refused-loopback
  assertion; CLI integration harnesses join their pipe-reader threads
  instead of sleeping a guessed interval after process exit; segmentation
  shutdown tests and the silent-handshake lifecycle test synchronize on
  signals/events instead of sleeps; the combined timeout test waits for the
  server's handshake-timeout close.
- Health-evidence classification pinned by a unit test: refused and
  resolution failures are endpoint evidence only; timeouts, unreachable
  networks, and backend failures (including Tor circuit/bootstrap problems)
  are transport evidence only.
- `EndpointTarget` debug output redacts the configured host (the type is
  also reached through `ProbeRequest`).
- Copy-paste example configurations for direct TCP, standalone in-process
  WebTunnel, direct Arti, Arti + external WebTunnel PT (managed and
  unmanaged), and Arti + external Snowflake PT (managed and unmanaged) in
  `docs/configuration.md`, all schema-validated; Snowflake documentation now
  consistently describes the Arti-PT route while the dedicated
  `[transports.snowflake]` section remains refused.

- Local SOCKS5 inbound listener: CONNECT over IPv4, IPv6, and domain names, no
  authentication, loopback only (refused for public addresses in configuration and at
  bind time).
- Direct TCP outbound connections, with a connect and name-lookup timeout.
- Bidirectional relay with idle timeout, half-close handling, and shutdown.
- Optional Tor transport via the Arti client library (`transports.arti`, only in
  `--features arti-transport` builds, Rust >= 1.92): real Tor streams as a
  selection-pool path with the same health/fallback semantics as direct and
  webtunnel; refused (exit 4) when enabled in a build without the feature.
  See `docs/adr/0008`.
- Arti bridges and pluggable transports in the same builds
  (`transports.arti.bridges`, `[[transports.arti.pt_transports]]`): managed
  (user-provided PT binary) or unmanaged (loopback listener) transports via
  Arti's supported boundary, insist-fail-closed. No PT binary is bundled;
  the in-process webtunnel remains a separate path and is not a Tor PT.
  Configuration files also gained single-line string arrays
  (`key = ["a", "b"]`).
- Coordinator and execution plan: validates enabled modules before any listener binds;
  `reject` and `degrade` policies for unsupported combinations.
- Application-level TLS ClientHello segmentation: splits the first ClientHello record
  into several application writes. Bytes are unchanged. It is not TCP packet
  segmentation, and no packet boundary is promised.
- Versioned TOML configuration with validation, defaults, and documented ranges.
- `config validate`, `check`, `status`, `run`, and `diagnostics` commands with
  documented exit codes.
- Local, bounded event buffer (`diagnostics.max_events`) with drop-oldest eviction and
  a count; diagnostics are never uploaded (`upload = "never"` is the only accepted value).
- Centralized redaction of destinations, hostnames, endpoints, and payloads from logs,
  events, and reports (see `docs/diagnostics.md`).
- Resource bounds: `max_connections`, handshake and idle timeouts, resolver concurrency
  limit, fixed SOCKS5 and ClientHello buffer limits, and relay buffer size.
- Stop by closing standard input (`run`).
- WebTunnel transport (`transports.webtunnel`): an in-process WebSocket-over-TLS
  bridge selected with `selection.preferred = "webtunnel"`. TCP → TLS (system
  trust store plus optional `ca_file`, no insecure fallback) → RFC 6455 upgrade
  whose `Host` header carries the SOCKS destination → masked client frames →
  the unchanged relay and byte accounting. Configured and validated like every
  other section; enabled-without-selection is refused. Not the external
  WebTunnel executable adapter, and not claimed to be wire-compatible with the
  Tor WebTunnel pluggable transport (see `docs/adr/0004` and the Phase 8
  report).

### Not implemented (declared, refused or reported; never silently active)

- SNI manipulation (`strategies.sni`): not implemented. Enabling it is refused under
  `reject` and dropped and reported under `degrade`.
- Padding (`strategies.padding`): not implemented.
- Snowflake transport (`transports.snowflake`): unsupported. Enabling it is
  always refused. (WebTunnel is implemented; see above.)
- Adaptive fallback and health probing (`fallback_enabled`, `health`): validated only.
  No fallback runs and no probe is sent.
- SIGINT/SIGTERM handling: not implemented. Ctrl-C ends the process without draining
  connections.
- SOCKS5 `BIND` and `UDP ASSOCIATE`: refused with reply `0x07`.

### Known limitations

- Termux (Android, aarch64): owner-reported build and clippy PASS and CLI execution, but
  **three crate tests fail on Termux**. Their investigation is open. See
  `docs/reports/phase-6-final-verification.md` and `docs/reports/final-project-completion.md`.
- Linux aarch64: type-checked only. Not linked or run in this project's records.
- Benchmarks: none recorded. No throughput, latency, CPU, or memory measurement exists.
- Continuous integration and a real `rustfmt` check: not verified for this release.
- Relay and resolver limits: a hung name lookup cannot be cancelled, so its helper
  thread lasts until the system call returns. Threads are bounded by the resolver limit.
- A panicked relay thread cannot report its byte count, so the count can be low for that
  direction.
- No licence has been chosen for this repository. Do not distribute it until the owner
  states one.
- No security certification has been performed, and no claim is made that the software
  avoids detection or blocking.
