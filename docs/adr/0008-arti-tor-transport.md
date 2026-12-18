# ADR 0008: Optional Arti Tor transport behind the `arti-transport` feature

- **Status:** Accepted.
- **Date:** 2026-12-18
- **Amended:** 2026-12-18 — bridges and pluggable transports are now
  configurable through Arti's supported boundary (§1, §2, §6). The core
  finding stands: piyazche's in-process WebTunnel is not a Tor pluggable
  transport and is never supplied to Arti.
- **Supersedes:** nothing. Extends ADR 0004 (Tor transport options) and ADR 0007
  (path registry, health, selection) with a real Tor client implementation.
  ADR 0004's finding that piyazche's in-process WebTunnel is not a Tor
  pluggable transport stands unchanged.

## Context

Until now piyazche had no Tor capability at all: direct TCP and an in-process
WebSocket-over-TLS "webtunnel" bridge (ADR 0004) were the only outbound paths,
and both were explicitly not Tor. The request for this change was to integrate
the Tor Project's Arti client library (`arti-client`) as an optional,
explicitly selectable transport that establishes real Tor circuits and streams
and forwards them through the existing outbound/relay machinery — without
turning Arti into a permanent dependency of default builds, without silently
falling back to direct TCP when Tor fails, and without inventing a custom Tor
protocol implementation.

Constraints carried in from the existing architecture:

- ADR 0007's contracts are fixed: one path registry, two health dimensions
  (transport vs endpoint), manual/prefer/auto selection with hysteresis,
  dwell and cooldown, bounded pre-relay fallback, no mid-stream migration, and
  coordination refusals that are never retried.
- Nothing may leak: no bridge lines or credentials, no guard/relay/circuit
  identifiers, no Arti state contents, no configured paths in
  status/diagnostics errors, no payload bytes.
- Default builds must stay small and must not compile Arti at all. The
  supported platforms include Linux x86_64, Linux aarch64, and Android via
  unprivileged Termux (no root, TUN, or `VpnService`).

## Decision

### 1. Dependency and feature gating

- **`arti-client = "0.49"`** (Arti 2.9.0, 2026-12-01; the 2.9.0 release carries
  the TROVE-2026-078 security fixes and is the version upstream urges users to
  run). Arti's MSRV is **1.92**; the workspace toolchain (`stable` per
  `rust-toolchain.toml`, 1.99.0 at the time of writing) satisfies it, and
  `--features arti-transport` builds must be compiled with Rust ≥ 1.92.
- Only the genuinely required surface is requested:
  `default-features = false` with features **`tokio`, `native-tls`,
  `compression`, `static-sqlite`, `pt-client`**, plus direct optional
  dependencies `tokio = "1"` (rt-multi-thread, net, io-util, time, sync)
  and `tor-rtcompat = "0.49"` (tokio, native-tls). Everything else Arti
  needs arrives transitively through those features. `pt-client` pulls in
  Arti's `tor-ptmgr` (the PT manager) and, as an upstream consequence of
  how Arti wires that feature, its `bridge-client` support in
  `tor-dirmgr`/`tor-guardmgr`; bridge *distribution* (Moat) is not
  configured — bridges come from explicit configuration lines only (§6).
- Why `native-tls` rather than the `rustls` backend: tor-rtcompat's rustls
  backend wires `futures-rustls` in without any crypto-provider feature, so
  the embedding application must install a `CryptoProvider` itself (and the
  obvious provider, aws-lc-sys, needs cmake). `native-tls` is Arti's mature
  upstream default and needs no application-level provider management. The
  cost is real and documented: Arti builds need system OpenSSL headers and
  libraries, liblzma (directory compression), and a C compiler; bundled
  SQLite (`static-sqlite`) removes the system-sqlite requirement. Linux:
  `libssl-dev liblzma-dev pkg-config`. Termux provides the equivalents
  (`openssl`, `xz` packages); Termux *runtime* verification is still
  outstanding (see §7) — a Linux build success is not claimed as Termux
  support.
- Bridge *distribution* (Moat/`bridge-client` fetching) is **not**
  configured: bridges are explicit configuration lines only (§6). Also
  deliberately **not** enabled: onion-service client features (no
  `.onion` destinations), `mmap` directory storage, and experimental
  Arti features. Fewer features means fewer C dependencies and a smaller
  audit surface.
- The feature is named **`arti-transport`** and exists on `piyazche-net`
  (enables the optional dependencies), `piyazche-cli` (propagates to net and
  core), `piyazche-core` (empty mirror so `ModuleId::is_implemented` can
  answer per-build), and `piyazche-diagnostics` (propagation only). Builds
  without the feature contain no Arti code: the `arti` module, the engine
  arm, and the CLI construction are all `cfg`-gated out, and the transport is
  refused by the plan exactly like any other unimplemented transport.

### 2. Configuration (`[transports.arti]`)

Only implemented options are exposed; there are no decorative fields and
unknown keys are rejected by the schema parser like everywhere else:

| Key | Default | Rule |
|---|---|---|
| `enabled` | `false` | Nothing is ever enabled implicitly. |
| `state_dir` | unset (Arti's OS-conventional locations) | Absolute path when set. Arti's cache lives in `<state_dir>/cache`. The path is validated but **never echoed** in errors, logs, status, or diagnostics. |
| `worker_threads` | `2` | 1..=16. Sizes the backend's Tokio runtime. |
| `bridges` | *(empty)* | Array of torrc-style Arti bridge lines. **Secrets:** shape-checked here, parsed by Arti at backend construction, never echoed in errors, logs, status, or diagnostics. When non-empty, Arti is told to **insist** on them: bootstrap that cannot use them fails rather than falling back to public relays. |
| `pt_transports` | *(empty)* | `[[transports.arti.pt_transports]]` tables (below). Requires at least one bridge line. |

`arti` is a reserved endpoint id (like `webtunnel` and `snowflake`) and a
valid `selection.preferred` value only while the transport is enabled.

Each `[[transports.arti.pt_transports]]` entry mirrors one Arti
`TransportConfig` and sets **exactly one** contact method:

| Key | Default | Rule |
|---|---|---|
| `protocols` | *(required)* | Non-empty; letters/digits/`-`/`_`. A name may be claimed by only one entry (Arti would otherwise silently let the last win). |
| `path` | unset | Managed form: absolute path to the PT binary Arti spawns and monitors. |
| `proxy_addr` | unset | Unmanaged form: loopback IP:port of a PT listener the user runs. Non-loopback is refused (Arti itself only warns). |
| `arguments` | *(empty)* | Managed form only. |
| `run_on_startup` | `false` | Managed form only. |

### 3. Backend lifecycle (`piyazche_net::outbound::arti::ArtiBackend`)

One backend per run owns one multi-thread Tokio runtime and **one** lazily
constructed `Arc<TorClient<PreferredRuntime>>`, created with the supported
builder API (`TorClient::with_runtime(...).config(...).bootstrap_behavior(
OnDemand).create_unbootstrapped()`):

- Construction is serialized by a dedicated init lock held only for local
  filesystem setup — never across network operations — so concurrent first
  connections build the client once and share it; later attempts reuse it
  even after failures (a failed construction is retried on the next attempt,
  not latched).
- `run` calls `init()` **before binding the listener**, mirroring how
  webtunnel trust material loads: an unusable state directory fails fast with
  a sanitized `ArtiBackendError` (fixed phrases only; exit category
  Config/Unavailable). Construction performs no Tor network traffic.
- Bootstrap is on-demand inside connect attempts (Arti's default, named
  explicitly). If a connect deadline fires mid-bootstrap the attempt fails
  with `Timeout`; Arti's background bootstrap continues and later attempts
  reuse it. The client is never rebuilt per connection.
- Shutdown is controlled by field drop order: the client field is declared
  before the runtime, so dropping the backend stops Arti first and the
  runtime is dropped when the last bridge thread releases its clone (bridge
  threads end when their streams close). No process exit is forced by
  piyazche, and no lock is held while waiting for Arti.
- Backend state (`NotStarted` / `Ready` / `Failed(kind)`) distinguishes
  "client object exists" from connectivity: `Ready` is **not** proof of Tor
  reachability. Only an established stream is.

Known upstream caveat, accepted: Arti itself may terminate the process when
it sees an obsolete consensus notice. That behaviour is Arti's, not
piyazche's, and is documented rather than wrapped.

### 4. Data path

`OutboundEngine` gains one dial arm. Arti `connect` returns a real Arti
`DataStream` (a Tor stream to the requested destination, with Tor-side name
resolution for domain destinations); the backend bridges it onto a loopback
TCP pair — the same shape the webtunnel transport uses — and returns one end
to the unchanged relay. Consequences:

- Byte accounting, first-flight segmentation, idle timeouts, half-close
  semantics, and shutdown draining are literally the existing relay's; bridge
  threads use `tokio::io::copy_bidirectional`.
- The **whole** establishment — client creation if needed, bootstrap,
  circuit, stream — shares the engine's single connect deadline, like the
  webtunnel dial. Coordination still runs first: a refused plan opens no
  socket and takes no resolver permit, and a manual Arti pin that is
  ineligible fails explicitly instead of substituting direct.
- IP-literal destinations over Tor are passed as literals; domain names are
  handed to Arti unresolved so resolution happens at the exit. `.onion`
  destinations are refused by Arti (no onion features enabled) and surface as
  ordinary stream failures. Local-only destinations are refused by Arti's
  default policy instead of being connected to local services over Tor.

### 5. Error mapping and health

Arti errors are mapped **only** by their public `ErrorKind` — never by parsing
Arti's message text (which may embed sensitive values) — preserving the
transport-vs-endpoint distinction ADR 0007 requires:

- `RemoteConnectionRefused`, `ForbiddenStreamTarget` → endpoint `Refused`:
  the exit reached the target and it refused, or Arti's policy refused the
  target form. Neither poisons backend health.
- `RemoteHostNotFound`, `InvalidStreamTarget` → endpoint
  `ResolutionFailed`.
- `RemoteNetworkTimeout`, `ExitTimeout`, `TorNetworkTimeout` → `Timeout`
  (transport dimension, as with direct TCP). `RemoteNetworkTimeout` is
  genuinely ambiguous upstream (overloaded exit vs silent destination) and is
  not forced into endpoint evidence.
- Everything else (Tor access, directory/bootstrap, circuit collapse, state/
  cache/keystore access, shutdown) → transport `Failed`.

Health integration follows ADR 0007 unchanged: `PathId::Arti` registers only
when the transport is enabled **and** the feature is compiled in; the engine
observer records Arti outcomes on the correct dimension (a refused *destination*
over Arti never degrades Arti *transport* health, and a broken backend never
blames a destination). **The Arti path is never probed**: there is no honest
probe — "client exists" readiness would record a meaningless near-zero
latency and poison auto scoring, while a probe stream would duplicate a user
connection whose cold-bootstrap latency is neither transport nor endpoint
evidence. Until real connections happen, Arti health is honestly `unknown`.
Fallback remains bounded, classified, and strictly pre-relay; there is no
mid-stream migration and no payload replay.

### 6. Bridges and pluggable transports: Arti's boundary, not our WebTunnel

The question was whether WebTunnel bridges can be routed through Arti.
After auditing arti-client 0.49's actual APIs (`BridgesConfig`,
`config::pt::TransportConfig`, and the `tor-ptmgr` crate behind the
`pt-client` feature) the answer is **yes — but only through Arti's own
pluggable-transport boundary, never through piyazche's in-process
WebTunnel**:

1. **Arti has no in-process transport injection.** `tor-ptmgr` resolves
   every configured transport to a SOCKS endpoint (`PtClientMethod`:
   endpoint address + SOCKS version) for its channel factory. A
   `TransportConfig` is either *managed* (`path`: Arti spawns that
   external binary, speaks the PT protocol to it, and monitors it) or
   *unmanaged* (`proxy_addr`: Arti connects to a listener someone else
   runs). There is no API to register a Rust dialer as a transport.
2. **Piyazche's WebTunnel is not the Tor WebTunnel PT.** It is an
   in-process WebSocket-over-TLS bridge whose destination travels in the
   Upgrade `Host` header; it is not wire-compatible with Tor's WebTunnel
   pluggable transport (ADR 0004) and does not terminate a Tor OR
   connection to a bridge guard. Supporting it inside Arti would require
   implementing a standards-compliant WebTunnel PT client (bridge-line
   parameter handling, TLS policy for bridge certificates) behind a
   loopback PT listener — a new component with its own security surface,
   explicitly out of scope here.
3. What *is* implemented is the officially supported boundary, exactly
   as Arti documents it: the `pt-client` feature is enabled under
   `arti-transport`; `bridges` lines are parsed with Arti's own
   bridge-line grammar and handed to `BridgesConfig` with
   `BoolOrAuto::Explicit(true)` ("insist"), so a bootstrap that cannot
   use the configured bridges fails instead of silently using public
   relays; `[[transports.arti.pt_transports]]` entries become Arti
   `TransportConfig`s (managed binary `path` **xor** loopback
   `proxy_addr`). No PT binary is bundled or downloaded: a managed
   WebTunnel bridge therefore needs a WebTunnel-capable PT client binary
   the user provides (and trusts), and an unmanaged one needs a listener
   the user runs. Bridge *distribution* (Moat) is not configured.

Invariants kept intact: direct TCP and the standalone in-process
WebTunnel are unchanged and individually selectable; selection remains
deterministic (manual/prefer/auto) at the engine level; fallback remains
bounded and strictly pre-relay, with no mid-stream migration; bridge
lines are secrets (shape-checked, Arti-parsed, never echoed; `Debug`
shows counts only); the Arti path is still never probed.

### 7. Platforms, verification, and deferred work

- **Linux x86_64**: the `arti-transport` build is exercised in CI with system
  OpenSSL/liblzma installed. **Linux aarch64**: expected to build (same
  libraries), not yet CI-verified for this feature. **Termux (Android)**:
  build prerequisites exist in Termux packages, but no Termux build or run
  has been performed for this feature; host, cross-compile, and on-device
  runtime results are reported separately and never conflated.
- **Testing** (see `docs/testing.md`): offline unit tests pin the error-kind
  mapping, settings clamping/redaction, init idempotence and failure
  classification (a regular file where a directory is required — deterministic
  and offline), bridge byte plumbing over a Tokio duplex stand-in,
  deadline-before-any-work behaviour, and bridge/PT configuration
  building (managed and unmanaged forms build offline; unparseable lines
  and transports-without-bridges are rejected before any network traffic,
  with planted secrets absent from errors). Plan/selection/health integration tests
  run in both feature configurations. CLI tests pin status honesty
  (`enabled-not-implemented` without the feature, never a Tor outbound claim)
  and state-path redaction. Exactly two tests touch the real Tor network and both are `#[ignore]`d
  and manual-only: `live_stream_reaches_a_real_destination` (direct Arti)
  and `live_stream_over_a_bridge_reaches_a_real_destination` (Arti over
  an operator-provided bridge line and PT binary, via environment). They
  are the only tests whose success proves Tor or bridge connectivity,
  and CI never requires them. Everything else proves plumbing and classification only, and is labelled
  as such.
- **Deferred, deliberately**: Snowflake bridge setups (configurable
  through the same PT boundary, but no Snowflake PT binary is bundled or
  tested), onion services, a rustls-backend build variant, per-stream
  preferences, Arti metrics/exposition, aarch64 and Termux CI/runtime
  verification, an in-process WebTunnel PT client (§6), and the ignored
  live tests' promotion to any scheduled job.
- **Cargo.lock note**: Arti's dependency subtree is large and is locked
  in `Cargo.lock` (including `tor-ptmgr` for the `pt-client` feature);
  `.github/workflows/update-lockfile.yml` refreshes it on demand.
  Default-feature builds are unaffected because the dependencies are
  optional.

## Consequences

- Tor becomes a first-class, selectable path under the existing selection and
  health machinery — manual pin, prefer, or auto pool member — with the same
  no-silent-substitution guarantees as every other path.
- Arti bridges/PTs work only with user-provided PT binaries or listeners,
  insist-fail-closed, and never involve the in-process WebTunnel (§6).
- The price of admission for Arti builds is system OpenSSL + liblzma + a C
  compiler and a large dependency subtree; default builds pay none of it.
- Backend failures are fast (pre-bind init), classified, and sanitized;
  destination failures over Tor are endpoint evidence and never mark the
  whole backend unhealthy.
- `status`/`check`/`diagnostics` remain free of state paths, guard/relay
  identities, and circuit details by construction: the backend exposes only
  coarse state, and errors are fixed phrases mapped from public error kinds.

## Addendum (final completion pass)

- Snowflake over Tor is documented as an Arti-boundary configuration: a
  Snowflake bridge line plus an external `snowflake-client` PT entry
  (managed `path` or unmanaged loopback `proxy_addr`) under
  `transports.arti`. It uses exactly the mechanism of section 6; no binary
  is bundled and no end-to-end Snowflake verification is claimed. The
  dedicated `[transports.snowflake]` section remains refused.
- Copy-paste configurations for direct TCP, standalone in-process
  WebTunnel, direct Arti, Arti + external WebTunnel PT, and Arti +
  external Snowflake PT live in `docs/configuration.md`; each managed and
  unmanaged variant is schema-validated.
- The final pass found no production classification or redaction defects;
  it pinned the endpoint/transport evidence split with a unit test,
  redacted `EndpointTarget` debug output, and made the remaining
  sleep-and-hope tests deterministic (see the changelog).
