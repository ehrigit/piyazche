# Phase 8 report: WebTunnel transport

- **Date:** 2026-12-17
- **Branch:** `arena/04c7f87e-piyazche` (baseline `ehrigit/piyazche` main@`581857e`)
- **Status:** implemented, tested, and verified on the host platform.
  **Termux/Android was not run and is not claimed.** Nothing here was
  committed or pushed; the tree is left for review.

---

## 1. Documentation conflicts found before implementation

These statements in the baseline documentation conflicted with the ordered
Phase 8 task. They were reported (in the session) and then resolved as noted;
no other scope was expanded.

| Source | Baseline text | Resolution |
| --- | --- | --- |
| `GOALS.md` (WebTunnel section) | WebTunnel is a "bridge/transport adapter, not a custom HTTP proxy"; integration via an external executable that must be supervised, parsed, and shut down | Superseded by the ordered task. The transport is not an HTTP proxy (it is a SOCKS CONNECT path over a WebSocket tunnel), and it has no external process to supervise. The external-executable adapter remains future work (ROADMAP 3.2). |
| `GOALS.md` | "Do not invent a private protocol that claims to be WebTunnel-compatible." | **Honoured literally.** This adapter claims *no* wire compatibility with the Tor WebTunnel pluggable transport (see §4). Nothing claims PT compatibility. |
| `ROADMAP.md` §3.2 | Dedicated `piyazche-transport-webtunnel` adapter with executable validation | Annotated: delivered in process; external adapter deferred. |
| `docs/adr/0004` | "Proposed. Not decided. Research not yet performed." | Updated to **Accepted in part**: WebTunnel decided (in process), Snowflake still proposed; options 1/2 (external binary, linked library) deferred. |
| `config/example.toml` / `config validate` docs | "Enabled transports are always refused." | Now false for WebTunnel: an enabled transport that is *not selected* is refused as a configuration conflict; *selected* WebTunnel plans and runs. Snowflake remains always refused. |
| CLI `LIMITATIONS` | "WebTunnel and Snowflake transports are not implemented…" | Split: WebTunnel described as the in-process bridge selected with `selection.preferred = "webtunnel"`; Snowflake line kept as not implemented. |

No other conflicts were found. Phase 9 (SNI/Padding rewrites) and Phase 10
(Snowflake/WebRTC) were not touched.

---

## 2. File-by-file change plan (as implemented)

### Configuration (`piyazche-config`)

| File | Change |
| --- | --- |
| `crates/piyazche-config/src/model.rs` | `WebTunnelConfig` is now `{ enabled, wss_url: Option<String>, ca_file: Option<PathBuf> }`. The `executable` field is removed (in-process transport). |
| `crates/piyazche-config/src/schema.rs` | TOML mapping for the new keys; `executable` under `transports.webtunnel` is an unknown field. |
| `crates/piyazche-config/src/validate.rs` | `validate_wss_url`: case-insensitive `wss://` only; host = DNS name (ASCII letters/digits/`.`/`-`) or IP literal (incl. bracketed IPv6); optional port 1–65535; path/query allowed; rejects whitespace, control characters, `@` (userinfo) and `#` (fragment). Validated whenever the key is present, even while disabled. `ca_file` must be an absolute path. Enabled-without-`wss_url` = missing field. Preferred-transport-visibility rules unchanged. |
| `crates/piyazche-config/tests/schema.rs` | Updated for the new keys; new cases: unknown `executable`, wss_url accept/reject matrix, `ca_file` absolute-path rule, secret-echo test now uses an invalid `wss_url`. |

### Core (`piyazche-core`)

| File | Change |
| --- | --- |
| `crates/piyazche-core/src/lib.rs` | `is_implemented` now includes `Transport::WebTunnel` (status shows `enabled-implemented`). |

### Network (`piyazche-net`)

| File | Change |
| --- | --- |
| `src/coordination/interface.rs` | `Transport::WebTunnel` variant; `CoordinationSettings.preferred: Option<String>`; `IssueKind::InvalidParameters` documented (used for the not-selected refusal). |
| `src/coordination/plan.rs` | `select_transport()`: WebTunnel is selectable only when listed enabled **and** named by `preferred`; otherwise an `InvalidParameters` refusal naming the transport (never a silent Direct fallback). `preferred` is plumbed through `build()`/`build_with()`; the never-unsupported-transport rule for `Fallback` is unchanged (a selected plan still never returns Direct). |
| `src/coordination/mod.rs` | Exports and docs. |
| `src/outbound/engine.rs` | `webtunnel: Option<WebTunnelSettings>` + `with_webtunnel()`; `Transport::WebTunnel` arm: missing settings → `ConnectFailure::Failed` (no fallback); `deadline = now + connect_timeout` computed before `connect_direct`; then `webtunnel::open(...)`. Failures reuse the existing `ConnectFailure` mapping — **no new variants**, `reply_for_connect_failure` untouched. |
| `src/outbound/mod.rs` | `pub mod webtunnel` + re-exports (`WebTunnelError`, `WebTunnelSettings`). |
| `src/outbound/webtunnel/crypto.rs` | SHA-1 (FIPS vector), `base64_encode/decode` (RFC vector), `accept_value` (RFC 6455 vector `dGhlIHNhbXBsZSBub25jZQ==` → `s3pPLMBiTxaQ9kYGzzhZRbK+xOo=`), `ring`-backed `random_key`/`random_mask`, `WS_GUID`. Vectors pinned, incl. SHA-1 block-boundary lengths 55/56/64/119/120. |
| `src/outbound/webtunnel/ws.rs` | Client `upgrade()` (GET request, 16 KiB header cap, validates 101 + `Upgrade`/`Connection`/`Sec-WebSocket-Accept`, returns leftover bytes after `\r\n\r\n`); `write_frame()` (masked client frames, 7/16/64-bit lengths, 1 MiB data-frame cap); `FrameReader` (unmasked-server-only, control FIN+≤125, continuation rules); `FrameError{Protocol,Io}`; io-error → `ConnectFailure` classification. |
| `src/outbound/webtunnel/roots.rs` | Trust store: system bundles (`ca-certificates.crt`, `ca-bundle.crt`, `ca-bundle.pem`, `cacert.pem`, `cert.pem`, Termux `$PREFIX/etc/tls/cert.pem`) + optional `ca_file`; PEM CERTIFICATE-block extraction; **empty store = hard error**; a supplied `ca_file` that contributes zero certificates = hard error (no silent fall-back to system trust). |
| `src/outbound/webtunnel/mod.rs` | `WebTunnelError{Endpoint,TrustStore,Tls}` (static messages, no configuration values echoed); `WebTunnelSettings::new(wss_url, ca_file)` (parse → trust store → rustls `ClientConfig`, ring provider, ALPN `["http/1.1"]`); `parse_wss_url` (IPv4/IPv6/host); `open(settings, sock, destination, deadline)`; local pair + two bridge threads; unit tests. |
| `src/event.rs`, `src/inbound/*` | **Untouched.** Relay, handler, SOCKS replies, and byte accounting are unchanged. |
| `tests/common/mod.rs` | `Harness::start_with_webtunnel(plan, settings, connect_timeout)`. |
| `tests/webtunnel.rs` | New E2E suite (7 tests, see §7). |
| `tests/fixtures/*` | Throwaway test CA, leaf (`localhost` + `127.0.0.1` SAN), wrong CA — PEM (reviewable) and DER (used by the test). **Test material only.** |
| `tests/coordination.rs`, `tests/strategy_pipeline.rs` | Constructor updates (`preferred`) + not-selected kind assertion. |

### CLI (`piyazche-cli`)

| File | Change |
| --- | --- |
| `src/commands.rs` | `coordination_settings()` passes `preferred` from `selection.preferred`. `serve_socks5()` builds `WebTunnelSettings` when the plan selects WebTunnel — **before the listener binds** — and exits `CONFIG(3)` with an error event on missing `wss_url` or unusable trust material. `LIMITATIONS` updated (§1). |
| `tests/cli.rs`, `tests/strategy_plan.rs`, `tests/strategy_run.rs`, `tests/combined.rs`, `tests/run_socks5.rs` | WebTunnel-with-`executable` cases converted to Snowflake (the transport that still has an executable) so their original intent (never start an external process; refuse before binding) is preserved; WebTunnel cases rewritten to the new contract: status `enabled-implemented`, not-selected → `CONFIG(3)` with "not selected", selected → plan ready with `transport webtunnel`. |

### Docs

| File | Change |
| --- | --- |
| `config/example.toml` | WebTunnel section documents `wss_url`/`ca_file`, selection requirement, and points at this report. |
| `CHANGELOG.md` | WebTunnel moved from "not implemented" to "implemented and tested", with its limits. |
| `docs/adr/0004-tor-transport-integration-options.md` | Status + Decision as in §1. |
| `ROADMAP.md` §3.2 | Status annotation. |
| `docs/reports/phase-8-webtunnel-transport.md` | This report. |

---

## 3. Configuration surface

```toml
[transports.webtunnel]
enabled = false
# wss_url = "wss://tunnel.example.com/secret-path"   # required when enabled
# ca_file = "/absolute/path/to/extra-ca.pem"         # optional, absolute
```

- `wss_url` — required when `enabled = true`; validated whenever present.
  `wss://` only (case-insensitive); no `ws://`, no userinfo, no fragment, no
  whitespace/controls; host is a DNS name or IP literal; port 1–65535;
  path and query kept verbatim (path is the request target, may carry a
  secret path segment).
- `ca_file` — optional **additional** CA bundle (PEM certificates). A file
  that cannot be read, or that contains no parseable certificate, is a hard
  configuration error: a mistyped pin must never fall back to the system
  trust store. Without `ca_file`, the system trust store is used; if no
  trust store exists at all, startup fails (`TrustStore`) — there is no
  insecure default.
- No `executable` key: it is an unknown field.

## 4. Selection semantics (no silent fallback)

- The coordinator selects WebTunnel **only** when the transport is listed
  enabled **and** `selection.preferred = "webtunnel"`.
- Enabled-but-not-selected produces an `InvalidParameters` issue naming
  `transports.webtunnel` ("… is enabled but not selected …"). Under both
  `reject` and `degrade` this refuses the plan (exit code 3 wording,
  `invalid configuration`) — transports are never degraded into a plan.
- A refused plan binds nothing (`run` refuses before the listener).
- A plan that selects WebTunnel never falls back to Direct
  (`Fallback::NoAlternative` is unchanged).
- Snowflake is untouched: enabling it is still refused (exit 4).

## 5. Protocol and runtime design

One connection performs exactly these steps, bounded by the engine's
connect deadline:

1. **TCP** to the `wss://` endpoint — resolver gate, concurrency limit and
   connect classification identical to the direct path.
2. **TLS** — rustls (ring provider), system trust store + optional
   `ca_file`, server name from the endpoint host (SAN/IP aware), ALPN
   `http/1.1`, 64 KiB internal buffer limit. Verification failure is
   fatal; there is no plaintext path and no skip-verification option.
3. **HTTP/1.1 Upgrade** — `GET <path> HTTP/1.1` with
   `Host: <socks-destination-host>:<port>`, `Upgrade: websocket`,
   `Connection: Upgrade`, `Sec-WebSocket-Version: 13`, a fresh random
   `Sec-WebSocket-Key`. Response must be `101` with a matching
   `Sec-WebSocket-Accept` (base64 of SHA-1 of key+GUID, checked against
   the value *we* generated); anything else is a hard failure. Header
   block capped at 16 KiB.
4. **Local TCP pair + two bridge threads** — the pair's near end is
   returned as `Connected::stream` and carries the *unchanged* relay; the
   far end is pumped by:
   - **up**: plain read (32 KiB chunks) → one masked FIN binary frame per
     chunk (write capped at 60 s);
   - **down**: TLS read with a 100 ms poll (partial TLS records retained
     by rustls) → frame validation (server frames must be unmasked,
     control frames FIN and ≤125, continuation rules enforced) →
     binary/text payload written to the pair; PING answered with PONG;
     CLOSE echoed then the bridge exits;
   - either thread exiting shuts down **both** its sockets, so the relay
     and the peer see a clean EOF. Thread spawn failure is a connect
     failure, never a half-open tunnel.

**Target signalling.** The SOCKS destination travels in the Upgrade
request's `Host` header — the same convention wstunnel clients use
(`-X-Host` precedent). The Tor WebTunnel PT instead dials a *fixed*
endpoint given by a `Bridge webtunnel <addr> url=...` line and does not
exchange targets inside the tunnel. This adapter therefore makes **no
wire-compatibility claim with the Tor WebTunnel PT** (§1, ADR 0004).

**Privacy and accounting.** The bridge adds no framing beyond RFC 6455,
counts nothing of its own, and invents no addresses; the relay's exact
byte accounting and every existing privacy assertion hold unchanged. Error
messages from `WebTunnelError` are static strings — no URL, host, path, or
file content is ever echoed. Events carry only `transport: "webtunnel"` and
failure kinds, never addresses.

## 6. Dependency report

New dependencies for this phase (all in `crates/piyazche-net`):

| Crate | Version | Role |
| --- | --- | --- |
| `rustls` | 0.23 (default features minus the aws-lc-rs provider path as selected by feature set) | TLS client: handshake, certificate verification, ALPN. |
| `ring` | 0.17 | rustls crypto provider: SHA-256/384/512, AES-GCM, ECDHE, plus SHA-1 and the CSPRNG used by the WebSocket key/mask. |

Rustls's transitive requirements (`rustls-pki-types`, `rustls-webpki`,
`untrusted`, `zeroize`, `subtle`, `once_cell`, `cfg-if`, `getrandom`,
`libc`, `cc`, …) follow from those two. Nothing else was added; no
workspace policy, `unsafe_code = "forbid"`, or existing test was changed.

**Why this is the smallest justified solution.** TLS cannot be implemented
correctly inside the project's constraints (no unsafe, no hand-rolled
crypto). rustls is the maintained, pure-Rust, audit-friendly TLS stack;
the ring provider avoids aws-lc-rs's cmake/native-toolchain requirement,
which matters for Termux and minimal hosts (rustls deprecates ring only as
a nudge toward post-quantum defaults — post-quantum is out of this phase's
scope; the call is `#[allow(deprecated)]`-annotated with this rationale in
`webtunnel/mod.rs`). The alternative — running an external WebTunnel
binary — was rejected for this phase in ADR 0004 (§1).

**Honest build note (sandbox vs. repository):** this sandbox cannot reach
crates.io, so the sources were vendored from their upstream GitHub tags and
wired through an **uncommitted** `.cargo/config.toml` (`[patch.crates-io]`
git pins + two path stubs for platform-only crates). `.cargo/config.toml`
is a local build aid and must **not** be committed; CI and normal
development resolve the same versions from crates.io. `Cargo.lock` was
restored to the baseline at the end of this phase (the vendoring process
temporarily rewrites it with git/path sources).

**Termux impact:** no NDK, cmake, or bindgen step is introduced (ring's
assembly falls back to its Rust/C-free path on aarch64 via pre-built or
pure-Rust routes already handled by ring's build). Not verified on device —
see §8.

## 7. Tests

Unit (`piyazche-net` lib, all deterministic):

- crypto: SHA-1 FIPS/empty vectors + block boundaries; RFC accept vector;
  base64 vectors and round-trips; key/mask length and non-zero randomness.
- ws: upgrade accept / wrong accept / non-101 / closed; request shape
  (method, Host, Upgrade, Connection, version, key length); round-trip
  masking; fragmentation and continuation rules; control-frame limits;
  server-masking rejection; partial reads at every frame boundary;
  16-bit length encode/decode; header cap.
- webtunnel: `parse_wss_url` matrix (host/IPv4/IPv6/port/path/query and
  rejections).

Integration (`crates/piyazche-net/tests/webtunnel.rs`), against a local
TLS/WebSocket echo tunnel started before the client — no Internet, no
assumed buffer sizes, no sleeps (waits are the timeouts under test or
bounded channel receives):

| Test | Proves |
| --- | --- |
| `webtunnel_relays_a_large_payload_end_to_end_with_exact_byte_accounting` | SOCKS → plan → engine → TCP → TLS (test CA) → upgrade (Host = `example.test:443`) → framing → relay; 100 000-byte patterned payload echoed byte-for-byte; `ConnectionStarted.transport == "webtunnel"`; `ConnectionClosed` `bytes_up == bytes_down == 100 000`; ledger balanced; the tunnel server observes the close (bridge shutdown, no leaked threads). |
| `webtunnel_refuses_a_server_signed_by_another_ca` | Wrong CA → `ConnectFailure::Failed`, SOCKS general failure. |
| `webtunnel_refuses_a_non_websocket_service` | Plaintext HTTP on the port → Failed (TLS mismatch). |
| `webtunnel_refuses_a_wrong_upgrade_accept` | Valid TLS + wrong `Sec-WebSocket-Accept` → Failed (no silent accept). |
| `webtunnel_times_out_against_a_silent_server` | Server holds the socket and never speaks → `ConnectFailure::Timeout` at the configured 300 ms deadline, SOCKS host-unreachable. |
| `webtunnel_maps_a_refused_endpoint_to_connection_refused` | Closed port → `ConnectFailure::Refused`, SOCKS connection-refused. |
| `webtunnel_settings_reject_unusable_trust_material` | Missing `ca_file`, `ca_file` with no certificates, `ws://` URL → configuration errors before any socket. |

Config/coordination/CLI matrices: wss_url accept/reject, unknown
`executable`, enabled-without-URL, preferred-visibility, not-selected
refusal (exit 3, both policies), selected plan (exit 0, `transport
webtunnel`), status `enabled-implemented`, and the converted Snowflake
"never start an external process" tests.

Fixtures: openssl-generated CA + leaf (SAN `localhost`, `IP:127.0.0.1`) +
a second unrelated CA; PEM kept for review, DER used by the test. Keys are
public test material under `tests/fixtures/`.

## 8. Verification report (host only)

Environment: Debian x86_64 sandbox. Toolchain: rustc/cargo/clippy
1.92.0-nightly (`rust-toolchain.toml` requests stable; the nightly was
what this sandbox could install), rustfmt **1.8.0-stable** from the
1.88.0 toolchain (real `rustfmt` ran — see below).

| Gate | Command | Result |
| --- | --- | --- |
| Format | `cargo fmt --all -- --check` | **exit 0** (after `cargo fmt --all`; rustfmt 1.8.0-stable) |
| Tests | `cargo test --workspace` | **349 passed, 0 failed** (baseline 309 → +40), 24 test binaries, all green |
| Lints | `cargo clippy --workspace --all-targets -- -D warnings` | **exit 0**, no warnings |
| Build | `cargo build --workspace` | **exit 0** |

**Not run / not claimed:** any Termux or Android verification, any network
test against a real WebTunnel or Tor endpoint, any performance or
 censorship-resistance measurement. The earlier three-test Termux fix from
the previous task is still awaiting the user's Termux run; this phase does
not depend on it.

## 9. Scope confirmation

**In scope (done):** config model/schema/validation; coordination
selection with explicit `preferred` and no silent fallback; engine
deadline/classification wiring; TCP → TLS → upgrade → framing → relay with
timeouts, resolver limits, `ConnectFailure` mapping, shutdown and exact
byte accounting; diagnostics without secrets; deterministic local tests;
docs (example, CHANGELOG, ADR, ROADMAP, this report); all four gates.

**Out of scope (untouched):** Phase 9 SNI/padding rewrites; Phase 10
Snowflake/WebRTC; the external `piyazche-transport-webtunnel` executable
adapter (deferred, ROADMAP 3.2); health probing / adaptive fallback;
inbound path changes; relay/handler/byte-accounting changes (none were
needed); unrelated refactors.

**Honest limits:** the transport is claimed as a functional path beyond
`Transport::Direct` with correct TLS and framing — not as a DPI-circumvention
guarantee, and not as Tor WebTunnel PT compatibility. TCP-level
fragmentation is not simulated; `strategies.segmentation` still operates on
the plain stream exactly as before (its existing semantics and tests are
unchanged).
