# ADR 0007: Path registry, health engine, selection policy, and adaptive fallback (Phase 9)

- **Status:** Accepted for Phase 9.
- **Date:** 2026-12-17
- **Supersedes:** the "validated only, no fallback runs" aspect of ADR 0006 item 5
  for `[selection]` and `[health]`; those settings now drive real behaviour.

## Context

Direct TCP and WebTunnel both exist, but every connection used the execution plan's
single pre-picked transport. There was no record of how paths had behaved, no way to
compare them, no definition of `manual`/`prefer`/`auto`, and no fallback: one refused
destination ended the connection even when another configured path was healthy.
Roadmap sections 2.3 (health model), 2.4 (selection policy), and the path-level part
of 5.3 (fallback and adaptation) were open.

Four constraints shaped the design:

1. **Two health facts, never one.** A TCP/TLS/WebSocket handshake completing proves
   the *path* carried bytes; it does not prove a *destination* is reachable through
   it, and a refused destination does not mean the path is broken.
2. **No background machinery.** The project forbids permanent loops and extra
   threads; probes and decisions must fit inside the existing connection lifecycle.
3. **Fallback must not damage data.** The relay has no mid-stream migration, so
   switching paths after bytes have flowed would risk loss or duplication.
4. **Determinism.** Cooldowns, dwell, hysteresis, and tie-breaks must be testable
   without sleeping or the public Internet.

## Decision

### 1. Path registry (`piyazche_net::paths`)

- An in-process, capacity-bounded registry (`PathRegistry`, standard capacity 8) of
  **transport paths only**: `direct` always, `webtunnel` iff `transports.webtunnel`
  is enabled. `[[endpoints]]` entries are probe targets, never selectable paths.
- Each `PathRecord` holds identity, transport, administrative `enabled` flag,
  capabilities, **two** health dimensions, and last success/failure timestamps.
- Registration is explicit with a duplicate-registration error; removal and
  `set_enabled` are explicit; a disabled or removed path is never eligible.
- Every method takes one short-lived in-memory lock; no lock is ever held across a
  socket operation. The registry is the single authority for path state.
- Diagnostic metadata carries path id, state, and counters only — no hosts, URLs,
  or bridge strings.

### 2. Health engine (`piyazche_net::health`)

Two independent dimensions per path, each a bounded `DimensionState`:

- **Transport health** — could the path complete a handshake? Fed by transport
  probes, by connection successes, and by connection failures classified as
  transport: connect timeout, network unreachable, exhausted resolver capacity,
  and unknown errors.
- **Endpoint health** — can destinations be reached through the path? Fed by
  endpoint probes, by connection successes (a completed connection proves the
  destination accepted it), and by connection failures classified as endpoint:
  **connection refused** and **name resolution failure** — the packets reached
  the destination (or its name never resolved); the path worked.

Each dimension keeps a bounded latency ring (32 samples), consecutive failure and
success counters, timeout count, last observation times, health state
(`healthy` / `degraded` / `unhealthy` / `unknown`), and a deterministic
`cooldown_until`. Rules:

- `failure_threshold` consecutive failures → `unhealthy` + cooldown of
  `cooldown_secs`; a success clears the streak and returns to `healthy`.
- Cooldown expiry restores **eligibility**, not health: the state changes only
  through new observations.
- A dimension with no evidence is `unknown` and scores low: **missing evidence is
  never excellent health**.
- Scores: healthy 100, degraded 50, unknown 25, unhealthy 0. A path's score is the
  transport score averaged with its endpoint score when the latter has evidence.

Probes:

- Triggered inline from connection planning when a path has no evidence or an
  expired cooldown, at most once per `probe_interval_secs` per path, bounded by
  `max_concurrent_probes` and by `connect_timeout_ms` per round. No probe runs on
  a background thread; none runs while the runtime lock is held.
- Transport probes exercise the path (direct TCP connect; WebTunnel full
  handshake against the configured `wss_url`). Endpoint probes connect to the
  configured `[[endpoints]]` through the path.
- There is no invented universal health-check endpoint. A probe that cannot be
  performed is recorded as `not applicable` — an attempt, no observation — never
  as success. Trust material for the tunnel is loaded at startup, so an
  unprobeable tunnel fails fast rather than pretending to be healthy.

### 3. Selection policy (`piyazche_net::selection`)

One `PathRuntime` (registry + health + selector) behind a single `Mutex`, shared
by `status`, the coordinator, and the engine's connection observer. Per connection:

- **`manual`** — the pinned path only. If it is ineligible the connection fails
  with `the manual path is ineligible; automatic substitution is not permitted`.
  Never substitutes, not even to a healthy alternative.
- **`prefer`** — the preferred path while eligible; when ineligible (cooling,
  disabled, failing) another eligible path is chosen with a `preferred path
  <state>` reason; the preferred path is taken back on the next decision once it
  is eligible again.
- **`auto`** — eligible paths only (registered, enabled, not cooling down), ranked
  by score, then lower median latency, then fixed order (direct before webtunnel).
  The incumbent is kept while the challenger does not beat it by
  `hysteresis_points` (equal states never switch) and while
  `min_dwell_secs` has not elapsed. Latency jitter alone never switches; a
  recovered path does not displace a stable incumbent without a score margin.
- A path whose most recent observation is a failure younger than twice
  `fallback_backoff_ms` is briefly demoted out of `auto`/`prefer` candidates —
  the anti-retry-storm window. It never empties the candidate set on its own and
  never applies to `manual`.
- Every decision carries a fixed, human-readable reason from a closed set
  (`manual path selected`, `preferred path selected`, `best eligible health
  score`, `no eligible paths are currently available`, …) and is recorded in a
  bounded log (32 entries) drained into diagnostics at shutdown as
  `path.selected` events with `connection`, `path`, `reason`, and `switched`
  fields. Reasons are static text: no destination, URL, or payload can appear.
- Time is injected (`Clock`); production uses `SystemClock`, tests advance a
  `ManualClock`. No test sleeps for cooldowns, dwell, or hysteresis.

### 4. Adaptive fallback (`piyazche_net::outbound`)

- The engine consults the selector **per attempt**. On failure it classifies the
  failure, records it on the correct health dimension (via the observer), waits
  `fallback_backoff_ms`, and re-plans; the next plan may offer a different
  eligible path (Direct ↔ WebTunnel in both directions when both are enabled).
- Attempts are bounded by `max_fallback_attempts` (extra attempts after the
  first) and by a wall-clock budget of `connect_timeout_ms × attempts + backoff`.
- **Coordination refusals are never retried** — an ineligible or misconfigured
  plan is permanent for that connection.
- **Fallback exists only before application data.** The SOCKS5 reply is written
  after `connect` returns, so no payload byte exists during fallback: nothing can
  be lost or duplicated across a path transition.
- **There is no mid-stream migration.** Once the relay starts, a failure ends
  that connection explicitly; the bytes already forwarded are not replayed on
  another path. Transparent recovery across a path change is not claimed and
  must not be inferred from the fallback feature.
- With `fallback_enabled = false` (and required under `manual`) the engine makes
  exactly one attempt, as before Phase 9.

### 5. Configuration and CLI

- `[selection]` gains `min_dwell_secs` (30), `hysteresis_points` (10),
  `max_fallback_attempts` (2), `fallback_backoff_ms` (250), all ranged-validated;
  `preferred` accepts `direct`. Existing keys keep their meaning; old config
  files parse unchanged.
- `status` prints `selection decision: …` (a socket-free dry run of the same
  rules) and a `decision` field in JSON; `check` states that it never probes;
  `run` drains `path.selected` events into diagnostics. `LIMITATIONS` states the
  probe scope and the no-mid-stream-migration rule.

## Consequences

- A refused destination degrades only endpoint health; the path stays selectable.
  A path whose *handshake* cannot complete degrades transport health and cools
  down out of selection.
- Every selection is explainable and reproducible: same inputs, same decision.
- Fallback can only save connections whose failure happens before setup
  completes; post-relay failures are honest, explicit connection failures.
- Probing is bounded and local to configured destinations; there is no external
  monitoring, no public-Internet health check, and no claim of global path
  quality.
- Tests: registry/health/selection/fallback unit tests, `tests/path_selection.rs`
  (net) and `tests/path_selection.rs` (CLI) integration flows, plus the existing
  suites — all loopback, all clock-driven, none needing the network.

## Platform and testing limitations

- Verified on Linux x86_64 in CI (format, clippy `-D warnings`, tests, build).
  Android/Termux behaviour is unchanged from prior phases and is **not** claimed
  as re-verified for this phase; see `docs/platforms.md`.
- Health state is in-memory only: a restart starts from `unknown` and rebuilds
  evidence from observations.
- Endpoint health aggregates per path (a path's endpoint dimension), not per
  individual endpoint id, because selection needs a per-path answer.
