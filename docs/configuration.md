# Configuration reference (schema version 1)

piyazche reads one TOML file, passed with `--config <PATH>`. Without `--config`,
built-in defaults are used, which keeps the SOCKS5 listener off. The file is
validated completely before any command does anything else.

Start from [`config/example.toml`](../config/example.toml) and check it with:

```sh
piyazche config validate --config config/example.toml
```

## Schema version and compatibility

Phase 2 added the `[inbound]` and `[outbound]` sections. Phase 3 changes the
meaning of the `[strategies.segmentation]` keys: `fragment_size` and
`fragment_delay_ms` replace `min_chunk_bytes` and `max_chunk_bytes`. The old keys
are still accepted and range-checked, but they are ignored and produce a notice.
Both phases are additive, so the schema stays at `config_version = 1`. Every Phase 1 file still loads with the same
meaning, and the new sections take their defaults when omitted. There is no
migration step. A future change that alters the meaning of an existing key will
bump `config_version`, and this build will refuse the newer version rather than
guess.

## Status legend

- **implemented**: the setting changes behaviour in this build.
- **validated only**: the setting is checked and stored, but nothing acts on it yet.
- **reserved**: part of the schema for a later phase. It is checked and kept, but
  has no effect.

Transport status depends on the transport. Enabling `transports.snowflake` is
always refused: `run` and `check` exit 4 and say so, under either policy.
`transports.webtunnel` is implemented and runs only when the coordinator selects
it (`selection.preferred = "webtunnel"`); enabling it without selecting it
refuses the plan with exit 3 instead. Enabling a strategy is decided by the
coordinator (see below). Nothing is started, and nothing is silently ignored.

| Section | Status |
|---|---|
| `config_version` | implemented |
| `logging` | implemented |
| `inbound.socks5` | implemented: local SOCKS5 listener, loopback only |
| `outbound` | implemented: direct TCP connect timeout |
| `diagnostics` | implemented (`max_events`); `upload` is fixed to `never` |
| `endpoints` | probe targets for the health engine (never selectable, never printed) |
| `health` | probe bounds and failure thresholds used by the health engine under `run` |
| `selection` | selection mode, anti-flapping bounds, and bounded fallback (used under `run`) |
| `paths` | validated only (reserved) |
| `transports.webtunnel` | implemented: in-process WebSocket-over-TLS bridge; runs only when selected with `selection.preferred = "webtunnel"`; enabled but not selected refuses with exit 3 |
| `transports.arti` | implemented only with `--features arti-transport` (Rust >= 1.92): real Tor streams via Arti; in other builds enabling it makes `run` and `check` exit 4 |
| `transports.snowflake` | validated only; enabling it makes `run` and `check` exit 4. Snowflake *over Tor* is configured under `transports.arti` instead (external `snowflake-client` PT; see below) |
| `strategies.segmentation` | implemented: application-level ClientHello write splitting |
| `strategies.sni`, `strategies.padding` | validated; enabling them is reported as not implemented (exit 4 under `reject`; under `degrade` the strategy is dropped and listed as `strategy.unsupported`, and the other strategies still run) |

## Rules for every file

- `config_version` is required and must be `1`. Any other value is an
  `unsupported_version` error. The version check runs first, so a file for a newer
  schema reports the version rather than a list of unknown fields.
- Unknown keys and unknown tables are errors. Typos are never ignored.
- Each value has one type: strings in `"..."` or `'...'`, integers as decimal digits
  (underscores allowed between digits, e.g. `1_000`), booleans `true` or `false`.
- Not supported (rejected with a specific message): floating-point numbers, dates,
  arrays, inline tables, dotted keys, quoted keys, multi-line strings.
- A key may appear only once. A table may be defined only once.
- Files are limited to 256 KiB and must be UTF-8.
- Error messages name the key and line, and never echo a setting's value. Key names
  are echoed, so do not use a secret as a key name.

## Sections

### `config_version`

| Type | Required | Accepted |
|---|---|---|
| integer | yes | `1` only |

### `[logging]`

| Key | Type | Default | Allowed |
|---|---|---|---|
| `level` | string | `"info"` | `error`, `warn`, `info`, `debug`, `trace` |
| `format` | string | `"text"` | `text`, `json` |

Log records go to stderr. Stdout carries only command results. Logging settings
take effect once the configuration loads, so an invalid file is reported at `error`
level with the default settings.

### `[inbound.socks5]`

A local SOCKS5 proxy (RFC 1928) for applications on this machine.

| Key | Type | Default | Range / allowed |
|---|---|---|---|
| `enabled` | boolean | `false` | `true` starts the listener in `run` |
| `listen_addr` | string | `"127.0.0.1"` | an IP literal in `127.0.0.0/8` or `::1` |
| `port` | integer | `1080` | 1 to 65535 |
| `max_connections` | integer | `64` | 1 to 1024 simultaneous clients |
| `handshake_timeout_ms` | integer | `10000` | 100 to 60000; time for greeting and request |
| `idle_timeout_secs` | integer | `300` | 10 to 3600; a relay with no traffic this long is closed |

**Loopback only.** `listen_addr` must be a loopback IP literal. Public and
unspecified addresses (`0.0.0.0`, `::`, `192.168.x.x`, `8.8.8.8`) are refused, and
so are host names such as `localhost` (use the literal `127.0.0.1` or `::1`).
This build has no authentication, so exposing the listener would make an open
proxy. The refusal applies even when `enabled = false`.

What the listener accepts is described in
[SOCKS5 behaviour](#socks5-behaviour) below.

### `[outbound]`

| Key | Type | Default | Range |
|---|---|---|---|
| `connect_timeout_ms` | integer | `10000` | 100 to 60000 |

`connect_timeout_ms` bounds name resolution and connection attempts together, for
one destination. Phase 2 connects directly over TCP. See
[Outbound behaviour](#outbound-behaviour).

### `[health]`

| Key | Type | Default | Range |
|---|---|---|---|
| `connect_timeout_ms` | integer | `3000` | 100 to 60000 |
| `probe_interval_secs` | integer | `30` | 5 to 3600 |
| `max_concurrent_probes` | integer | `8` | 1 to 32 |
| `failure_threshold` | integer | `3` | 1 to 100 |
| `cooldown_secs` | integer | `30` | 0 to 3600 |

Conflict: `connect_timeout_ms` must be less than `probe_interval_secs * 1000`.

These values drive the health engine under `run`:

- `connect_timeout_ms` bounds each probe (transport and endpoint) and each
  connection attempt.
- `probe_interval_secs` is the minimum time between probe rounds for one path.
  Probes run inline when a connection is planned, never on background threads.
- `max_concurrent_probes` bounds simultaneous probe rounds.
- `failure_threshold` consecutive failures (on one health dimension) move a
  path to `unhealthy` and start a cooldown of `cooldown_secs`.

Probes only target what configuration names: the configured `[[endpoints]]`
and the enabled transports. There is no built-in public health-check URL, and
`check` never probes — probing happens only while `run` is serving.

### `[paths]` (reserved)

| Key | Type | Default | Rule |
|---|---|---|---|
| `state_dir` | string | unset | absolute path, at most 4096 bytes, no control characters |

### `[[endpoints]]`

An array of directly configured destinations. At most 64 entries.

| Key | Type | Required | Default | Rule |
|---|---|---|---|---|
| `id` | string | yes | | 1 to 64 ASCII letters, digits, `-` or `_`. Unique. `webtunnel`, `snowflake`, and `arti` are reserved. |
| `host` | string | yes | | host name or IP literal, at most 253 characters, no `/`, `@`, or spaces |
| `port` | integer | no | `443` | 1 to 65535 |
| `tls` | boolean | no | `true` | whether TLS is expected |

Endpoints are **probe targets**, not selectable paths. SOCKS5 clients still
name their own destinations; an endpoint gives the health engine a
configuration-known destination to test reachability through each path.
Probe results are recorded on the probed path's endpoint-health dimension and
never appear in status, check, or diagnostics output — host values are not
printed anywhere.

### `[selection]`

Path selection, anti-flapping bounds, and bounded adaptive fallback.

| Key | Type | Default | Allowed |
|---|---|---|---|
| `mode` | string | `"auto"` | `auto`, `manual`, `prefer` |
| `preferred` | string | unset | `"direct"`, an enabled transport name, or an endpoint `id` |
| `fallback_enabled` | boolean | `true` | |
| `unsupported_combination` | string | `"reject"` | `reject`, `degrade` |
| `min_dwell_secs` | integer | `30` | 0 to 3600 |
| `hysteresis_points` | integer | `10` | 0 to 100 |
| `max_fallback_attempts` | integer | `2` | 1 to 8 |
| `fallback_backoff_ms` | integer | `250` | 0 to 60000 |

Semantics (implemented; see `docs/adr/0007`):

- `auto`: choose among eligible paths by measurable health. Eligible means
  registered, enabled, and not cooling down. Ties break deterministically
  (lower median latency, then direct before webtunnel before arti). Missing measurements
  are `unknown`, never excellent.
- `manual`: use only `preferred`, never a substitute. An ineligible pinned
  path fails the connection with a stated reason. Requires
  `fallback_enabled = false`.
- `prefer`: try `preferred` first; fall back to another eligible path only
  when the preferred one is ineligible (cooling down, disabled, or failing),
  with the reason stated. Returns to the preferred path once it is eligible.
- `min_dwell_secs`: a healthy incumbent path is kept for at least this long
  before a voluntary switch. Failures and cooldowns ignore it.
- `hysteresis_points`: a challenger must beat the incumbent's health score by
  this many points before a switch. Equal states never switch; latency only
  breaks ties.
- `max_fallback_attempts` / `fallback_backoff_ms`: at most this many **extra**
  connection attempts per connection, separated by this delay. The same delay
  sets the short window in which a just-failed path is demoted out of
  `auto`/`prefer` candidates (twice the delay). Coordination refusals are
  never retried.

Conflicts (refused with an actionable error):

- `preferred` with `mode = "auto"`.
- `manual` or `prefer` without `preferred`.
- `preferred` names nothing configured.
- `preferred` names a transport that is not enabled.
- `mode = "manual"` with `fallback_enabled = true`.

### `[transports.webtunnel]`

An in-process WebSocket-over-TLS bridge; there is no external executable.

| Key | Type | Default | Rule |
|---|---|---|---|
| `enabled` | boolean | `false` | |
| `wss_url` | string | unset | `wss://` URL: host (name or IP), optional port, path and query. **Required when `enabled = true`**; validated whenever it is present, even while disabled. |
| `ca_file` | string | unset | absolute path to extra CA certificates in PEM form. Optional; when set, it must contain at least one parseable certificate. |

When enabled, this transport joins the selection pool: `auto` may pick it per
connection by measured health, `prefer`/`manual` can pin it with
`selection.preferred = "webtunnel"`, and `manual` never substitutes away from
a pinned path. The plan still starts on the deterministic default (direct TCP)
and states the bounded fallback rule. To reach a Tor WebTunnel bridge, use
Arti with an external WebTunnel PT client under `transports.arti`
(see "Copy-paste configurations"); this in-process transport is not
wire-compatible with the Tor WebTunnel pluggable transport and is never
supplied to Arti. See
`docs/adr/0004`, `docs/adr/0007`, and
`docs/reports/phase-8-webtunnel-transport.md`.

### `[transports.arti]`

Real Tor streams from the Arti client library — one lazily bootstrapped Arti
client per run, on-demand bootstrap inside connect attempts, and the same
bounded pre-relay fallback and health rules as every other path. This
transport exists **only in builds compiled with `--features arti-transport`**
(Rust >= 1.92; system OpenSSL and liblzma required). In a build without the
feature, enabling it is refused under either policy (`run` and `check` exit
4) exactly like Snowflake; it is never replaced with direct TCP. It is never
enabled implicitly.

| Key | Type | Default | Rule |
|---|---|---|---|
| `enabled` | boolean | `false` | |
| `state_dir` | string | unset | absolute path. Arti keeps persistent state there and its cache in `<state_dir>/cache`. When unset, Arti uses its OS-conventional locations. The path is never printed by status, logs, or diagnostics. |
| `worker_threads` | integer | `2` | 1 to 16. Tokio worker threads for the Arti backend runtime. |
| `bridges` | array of strings | *(empty)* | torrc-style Arti bridge lines, for example `"Bridge webtunnel 192.0.2.55:443 <fingerprint> url=https://… ver=1.0.0"`. **Secrets:** keep the file private; lines are never printed by status, logs, or diagnostics. When non-empty, Arti **insists** on them: if a bridge cannot be used, bootstrap fails instead of silently using public relays. |
| `pt_transports` | array of tables | *(empty)* | `[[transports.arti.pt_transports]]` entries (below). Requires at least one bridge line. |

Each `[[transports.arti.pt_transports]]` entry tells Arti how to reach
bridges that use a pluggable transport, mirroring Arti's own
`TransportConfig`. Set **exactly one** of `path` or `proxy_addr`:

| Key | Type | Default | Rule |
|---|---|---|---|
| `protocols` | array of strings | *(required)* | Non-empty. Protocol names this entry provides; a name may be claimed by only one entry. |
| `path` | string | unset | **Managed form:** absolute path to the PT binary Arti spawns and monitors. No binary is bundled or downloaded — you provide and trust it (for a WebTunnel bridge, a WebTunnel-capable PT client). |
| `proxy_addr` | string | unset | **Unmanaged form:** loopback `IP:port` of a PT listener you run yourself. Non-loopback addresses are refused. |
| `arguments` | array of strings | *(empty)* | Managed form only. |
| `run_on_startup` | boolean | `false` | Managed form only: launch the binary at startup instead of on demand. |

```toml
[transports.arti]
enabled = true
bridges = ["Bridge webtunnel 192.0.2.55:443 <fingerprint> url=https://… ver=1.0.0"]
[[transports.arti.pt_transports]]
protocols = ["webtunnel"]
path = "/absolute/path/to/webtunnel-pt-binary"   # managed form
# proxy_addr = "127.0.0.1:11080"                  # unmanaged form instead
```

When enabled (in an `arti-transport` build) it joins the selection pool:
`auto` may pick it per connection by measured health, `prefer`/`manual` can
pin it with `selection.preferred = "arti"`, and `manual` never substitutes
away from a pinned path. The Arti path is never probed (see `docs/adr/0008`):
real connection outcomes provide its transport and endpoint evidence, so a
refused destination over Tor never degrades backend health. Bridges and
pluggable transports are configured through Arti's own supported boundary
(table above); the in-process webtunnel transport is a separate,
individually selectable path and is **not** a Tor pluggable transport —
it is never supplied to Arti (ADR 0004, ADR 0008 §6). `.onion`
destinations are not supported.

### `[transports.snowflake]`

Not implemented as a dedicated transport. Enabling it makes `run` and
`check` exit 4 and nothing starts.

Snowflake over Tor does not use this section. In an `--features
arti-transport` build, configure a Snowflake bridge line and an external
`snowflake-client` pluggable transport under `[transports.arti]` (managed
or unmanaged form; see "Copy-paste configurations", example 5). piyazche
bundles no Snowflake binary and has not verified a Snowflake bridge
end-to-end; until an operator confirms it on their network, treat that
route as operator-verified only.

| Key | Type | Default | Rule |
|---|---|---|---|
| `enabled` | boolean | `false` | |
| `executable` | string | unset | absolute path. **Required when `enabled = true`.** |

No bridge line belongs in this file.

All strategies default to `enabled = false`. Parameters are checked even when a
strategy is disabled.

### `[strategies.sni]`

| Key | Type | Default |
|---|---|---|
| `enabled` | boolean | `false` |

Not implemented. When enabled, the coordinator refuses the plan under `reject`, or
drops SNI and reports it under `degrade`. No SNI value is read, rewritten, or
spoofed. Changing the server name would need a TLS library hook that this build
does not have.

### `[strategies.segmentation]`

| Key | Type | Default | Range |
|---|---|---|---|
| `enabled` | boolean | `false` | |
| `fragment_size` | integer | `32` | 1 to 1024 bytes |
| `fragment_delay_ms` | integer | `10` | 0 to 250 milliseconds |

What it does: when the client's first bytes are one complete, well-formed TLS
ClientHello record, that record is written to the destination in application-level
writes of at most `fragment_size` bytes, with `fragment_delay_ms` between writes.
Bytes are unchanged and in order. The write count is capped at 64, so a
`fragment_size` that would need more writes is raised internally to fit (this raise
is not yet reported in events or output).

What it does not do:

- It is not TCP segmentation. An application write is not a TCP packet. The
  operating system and the TCP stack decide segment boundaries, and may coalesce
  writes. Counters count application writes and never estimate packets.
- It does not guarantee that any network device is bypassed.
- Anything that is not one complete ClientHello is forwarded unchanged, and the
  reason is reported (`not_tls`, `not_client_hello`, `malformed`, `oversized`,
  `spans_records`, `incomplete`, `timeout`).

Legacy keys: `min_chunk_bytes` and `max_chunk_bytes` (1 to 16384, `min` must not
exceed `max`) are still accepted. They are ignored and the loader prints a notice.

### `[strategies.padding]`

| Key | Type | Default | Range |
|---|---|---|---|
| `enabled` | boolean | `false` | |
| `max_padding_bytes` | integer | `1024` | 0 to 65536 |
| `max_overhead_percent` | integer | `10` | 0 to 100 |

Conflict: when `enabled = true`, both budgets must be non-zero.

Not implemented for direct TCP. Padding would become application data in an
ordinary byte stream. It is refused under `reject` and dropped under `degrade`.
A future transport must provide a framing layer where padding is safe.

The two budgets are range-checked and stored, but no code path passes them to a
strategy yet: padding has no implementation, so there is nothing to bound.

### Coordination (`[selection].unsupported_combination`)

The coordinator builds one execution plan before any listener binds:

- An enabled transport is always refused. There is no silent fallback to direct TCP.
- Each enabled strategy must be implemented and have the capabilities the transport
  provides.
- Conflicts are checked. SNI conflicts with segmentation and padding, because the
  order cannot be guaranteed without a TLS hook.
- `reject` (default): any problem refuses the whole plan. Nothing starts, and every
  problem is listed.
- `degrade`: unsupported strategies and the later member of each conflict are
  dropped, and each drop is reported.
- Strategies run in the documented order: SNI, segmentation, padding.

Fallback: no alternative transport exists in this build, so the fallback decision
is always reported as "none".

### `[diagnostics]`

| Key | Type | Default | Allowed |
|---|---|---|---|
| `max_events` | integer | `256` | 1 to 10000 (events kept in memory for reports) |
| `upload` | string | `"never"` | `never` only |

`upload` accepts only `"never"`. Diagnostics are never uploaded automatically,
and this build has no upload code path.

## Copy-paste configurations

Each example below is a complete file. Validate it with
`piyazche config validate --config <file>` before use, replace the
schematic values (`192.0.2.55`, `<fingerprint>`, example hosts and paths)
with your own, and keep real bridge lines in a private file — they are
secrets and are never printed by piyazche, but the file itself is yours
to protect. Examples 3-5 need a build compiled with
`--features arti-transport`; in any other build they validate as schema
but `run`/`check` refuse them (exit 4).

### Example 1: direct TCP

```toml
config_version = 1

[inbound.socks5]
enabled = true
listen_addr = "127.0.0.1"
port = 1080

[outbound]
connect_timeout_ms = 10000
```

### Example 2: standalone in-process WebTunnel

This is the in-process WebSocket-over-TLS bridge (`transports.webtunnel`),
pinned with `manual`. It is **not** the Tor WebTunnel pluggable transport
and cannot reach a Tor bridge; for that, see example 4.

```toml
config_version = 1

[inbound.socks5]
enabled = true
listen_addr = "127.0.0.1"
port = 1080

[selection]
mode = "manual"
preferred = "webtunnel"
fallback_enabled = false

[transports.webtunnel]
enabled = true
wss_url = "wss://tunnel.example.com:443/path"
```

### Example 3: direct Arti (Tor, no bridges)

```toml
config_version = 1

[inbound.socks5]
enabled = true
listen_addr = "127.0.0.1"
port = 1080

[selection]
mode = "manual"
preferred = "arti"
fallback_enabled = false

[transports.arti]
enabled = true
```

### Example 4: Arti + external WebTunnel PT (managed, then unmanaged)

You supply a Tor WebTunnel PT client binary (for example the
`webtunnel-client` from the Tor Project's distribution); piyazche
bundles none and the in-process webtunnel above is not a substitute.

Managed form (Arti spawns and monitors the binary):

```toml
config_version = 1

[inbound.socks5]
enabled = true
listen_addr = "127.0.0.1"
port = 1080

[selection]
mode = "manual"
preferred = "arti"
fallback_enabled = false

[transports.arti]
enabled = true
bridges = ["Bridge webtunnel 192.0.2.55:443 <fingerprint> url=https://bridge.example/tunnel ver=1.0.0"]

[[transports.arti.pt_transports]]
protocols = ["webtunnel"]
path = "/usr/local/bin/webtunnel-client"
```

Unmanaged form (you run the PT client yourself; only its loopback
listener address is configured):

```toml
[[transports.arti.pt_transports]]
protocols = ["webtunnel"]
proxy_addr = "127.0.0.1:11080"
```

(Replace the whole `[[transports.arti.pt_transports]]` entry with the
unmanaged form; do not set both `path` and `proxy_addr`.)

### Example 5: Arti + external Snowflake PT (managed, then unmanaged)

You supply a `snowflake-client` binary and a Snowflake bridge line;
piyazche bundles none and this route is not verified end-to-end by the
project. Snowflake clients also need broker/domain-front configuration
for the binary itself, passed through `arguments` (managed form) or
your own command line (unmanaged form).

Managed form:

```toml
config_version = 1

[inbound.socks5]
enabled = true
listen_addr = "127.0.0.1"
port = 1080

[selection]
mode = "manual"
preferred = "arti"
fallback_enabled = false

[transports.arti]
enabled = true
bridges = ["Bridge snowflake 192.0.2.55:443 <fingerprint>"]

[[transports.arti.pt_transports]]
protocols = ["snowflake"]
path = "/usr/local/bin/snowflake-client"
arguments = ["-url", "https://broker.example/"]
```

Unmanaged form:

```toml
[[transports.arti.pt_transports]]
protocols = ["snowflake"]
proxy_addr = "127.0.0.1:11080"
```

## Validation order

1. File size, UTF-8, and syntax.
2. `config_version`.
3. Field types and enumerated values, with unknown keys rejected.
4. Ranges and cross-field conflicts, including the loopback rule.

No socket is opened and no child process is started before step 4 succeeds.

## Running the SOCKS5 listener

```sh
piyazche run --config config/example.toml
```

1. The configuration is loaded and validated.
2. The coordination plan is built. A plan that cannot run — Snowflake enabled,
   WebTunnel enabled but not selected, or any strategy refused under `reject` —
   makes `run` exit before anything starts (exit 4, or exit 3 for a configuration
   conflict such as an enabled-but-unselected WebTunnel) and nothing binds.
3. If `inbound.socks5.enabled` is `false`, `run` says that no inbound service is
   enabled and exits 5. Nothing is started.
4. The listener binds. If the bind fails (for example, the port is in use), `run`
   exits 5 and reports the error kind. It never reports a listener that is not bound.
5. Once bound, `run` prints `socks5 listening on <address>` to stdout.
6. Connections are served until shutdown. Each connection is logged by number only.

Point an application's SOCKS5 setting at `127.0.0.1:1080`, or `[::1]:1080` if
`listen_addr = "::1"`.

### Stopping `run`

- **Graceful:** close standard input. In a terminal, press Ctrl-D. The listener
  stops accepting, open relays and handshakes end (tested with stalled clients), all
  connection threads are joined, and `run` exits 0.
- **Signals (SIGINT/Ctrl-C, SIGTERM, SIGKILL):** SIGINT/Ctrl-C and SIGTERM are not
  handled by this build. They end the process immediately, and open connections are
  closed by the operating system without draining. Signal handling is not
  implemented, because catching signals safely needs a dependency or unsafe code.

Because end-of-input means "stop", a supervisor must keep standard input open.
Running `piyazche run` with `</dev/null` or from a closed pipe stops it at once.

## SOCKS5 behaviour

- Version 5 only. A greeting or request with another version gets no reply; the
  connection is closed.
- Authentication: only "no authentication" (method `0x00`) is accepted. Any other
  offer gets `0xFF` and the connection is closed.
- Commands: `CONNECT` only. `BIND` and `UDP ASSOCIATE` get reply `0x07`.
- Address types: IPv4 (`0x01`), domain name (`0x03`), and IPv6 (`0x04`). Any other
  type gets reply `0x08`.
- Domain names: 1 to 255 bytes, ASCII letters, digits, `-`, `.`, and `_` only.
  Anything else gets reply `0x01`.
- The reserved byte must be zero, and the port must be non-zero. Otherwise reply `0x01`.
- A client that stops mid-handshake, or sends nothing for `handshake_timeout_ms`,
  is closed without a reply.
- Reply codes on connect failure: refused `0x05`, network unreachable `0x03`, host
  unreachable or timed out or not resolvable `0x04`, refused by coordination `0x02`,
  anything else `0x01`.
- A successful reply carries the outbound socket's local address.
- A client beyond `max_connections` is closed at accept, with no reply, and counted
  as rejected. Other slots are not affected.
- A failing client (truncated request, reset, timeout, handler panic) ends only its
  own connection. The listener keeps serving other clients.

## Outbound behaviour

- Direct TCP only. Phase 2 does not circumvent anything. A direct connection is
  visible to the network between this machine and the destination, exactly as an
  application connecting directly would be.
- Domain names are resolved with the system resolver. Resolution and connection
  attempts together must finish within `connect_timeout_ms`.
- Resolution runs on a helper thread so the wait can be bounded. `getaddrinfo`
  cannot be cancelled, so after a timeout that helper finishes on its own and its
  result is discarded.
- When segmentation is planned, the first bytes from the client are read, and the
  ClientHello is written in fragments before ordinary relaying starts. The wait for a
  complete record is bounded by `handshake_timeout_ms`. Bytes that are not eligible
  are forwarded unchanged.
- Relays forward bytes both ways with fixed 16 KiB buffers per direction. A
  finished direction half-closes its peer, so the reply can complete.
- A relay closes when both directions finish, when no traffic flows for
  `idle_timeout_secs`, on a socket error, or on shutdown. A direction that stops
  reading (a stalled peer) is ended by the idle timeout, and the cause recorded for
  the connection is the first abnormal end, not the error that followed it.
- Name lookups are limited to 64 at once. Over that limit, the request fails with
  reply `0x01` and no helper thread starts.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | internal error |
| 2 | usage error |
| 3 | configuration invalid (file missing, unreadable, malformed, or rejected) |
| 4 | not implemented in this build (an enabled transport or strategy) |
| 5 | unavailable: no inbound service is enabled, or the listener cannot bind |
