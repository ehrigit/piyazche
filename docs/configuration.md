# Configuration reference (schema version 1)

piyazche reads one TOML file, passed with `--config <PATH>`. Without `--config`,
built-in defaults are used, which keeps the SOCKS5 listener off. The file is
validated completely before any command does anything else.

Start from [`config/example.toml`](../config/example.toml) and check it with:

```sh
piyazche config validate --config config/example.toml
```

## Schema version and compatibility

Phase 2 adds the `[inbound]` and `[outbound]` sections. Both are additive, so the
schema stays at `config_version = 1`. Every Phase 1 file still loads with the same
meaning, and the new sections take their defaults when omitted. There is no
migration step. A future change that alters the meaning of an existing key will
bump `config_version`, and this build will refuse the newer version rather than
guess.

## Status legend

- **implemented**: the setting changes behaviour in this build.
- **validated only**: the setting is checked and stored, but nothing acts on it yet.
- **reserved**: part of the schema for a later phase. It is checked and kept, but
  has no effect.

Enabling a transport or strategy is validated. `run` and `check` then refuse with
exit code 4 and say so. Nothing is started, and nothing is silently ignored.

| Section | Status in Phase 2 |
|---|---|
| `config_version` | implemented |
| `logging` | implemented |
| `inbound.socks5` | implemented: local SOCKS5 listener, loopback only |
| `outbound` | implemented: direct TCP connect timeout |
| `diagnostics` | implemented (`max_events`); `upload` is fixed to `never` |
| `endpoints` | validated only; not used by the direct engine |
| `health` | validated only (probing is later) |
| `selection` | validated only (selection is later) |
| `paths` | validated only (reserved) |
| `transports.webtunnel`, `transports.snowflake` | validated only; enabling them makes `run` and `check` exit 4 |
| `strategies.sni`, `strategies.segmentation`, `strategies.padding` | validated only; enabling them makes `run` and `check` exit 4 |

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

### `[health]` (validated only)

| Key | Type | Default | Range |
|---|---|---|---|
| `connect_timeout_ms` | integer | `3000` | 100 to 60000 |
| `probe_interval_secs` | integer | `30` | 5 to 3600 |
| `max_concurrent_probes` | integer | `8` | 1 to 32 |
| `failure_threshold` | integer | `3` | 1 to 100 |
| `cooldown_secs` | integer | `30` | 0 to 3600 |

Conflict: `connect_timeout_ms` must be less than `probe_interval_secs * 1000`.
These values are not used in Phase 2. Health probing is not implemented.

### `[paths]` (reserved)

| Key | Type | Default | Rule |
|---|---|---|---|
| `state_dir` | string | unset | absolute path, at most 4096 bytes, no control characters |

### `[[endpoints]]`

An array of directly configured destinations. At most 64 entries.

| Key | Type | Required | Default | Rule |
|---|---|---|---|---|
| `id` | string | yes | | 1 to 64 ASCII letters, digits, `-` or `_`. Unique. `webtunnel` and `snowflake` are reserved. |
| `host` | string | yes | | host name or IP literal, at most 253 characters, no `/`, `@`, or spaces |
| `port` | integer | no | `443` | 1 to 65535 |
| `tls` | boolean | no | `true` | whether TLS is expected |

Endpoints are validated but **not used** by the Phase 2 direct engine: SOCKS5
clients name their own destinations. Host values are never printed by status,
check, or diagnostics output.

### `[selection]` (validated only)

| Key | Type | Default | Allowed |
|---|---|---|---|
| `mode` | string | `"auto"` | `auto`, `manual`, `prefer` |
| `preferred` | string | unset | an endpoint `id`, or an enabled transport name |
| `fallback_enabled` | boolean | `true` | |
| `unsupported_combination` | string | `"reject"` | `reject`, `degrade` |

Intended semantics, for a later phase:

- `auto`: choose among eligible paths by measured health.
- `manual`: use only `preferred`. Requires `fallback_enabled = false`.
- `prefer`: try `preferred` first, then other eligible paths.

Conflicts:

- `preferred` with `mode = "auto"`.
- `manual` or `prefer` without `preferred`.
- `preferred` names nothing configured.
- `preferred` names a transport that is not enabled.
- `mode = "manual"` with `fallback_enabled = true`.

### `[transports.webtunnel]` and `[transports.snowflake]`

Each transport is an independent toggle. Both default to disabled.

| Key | Type | Default | Rule |
|---|---|---|---|
| `enabled` | boolean | `false` | |
| `executable` | string | unset | absolute path. **Required when `enabled = true`.** |

No bridge line or credential belongs in this file. Enabling a transport here does
not start it. `run` and `check` exit with code 4 instead.

### `[strategies.sni]`

| Key | Type | Default |
|---|---|---|
| `enabled` | boolean | `false` |

### `[strategies.segmentation]`

| Key | Type | Default | Range |
|---|---|---|---|
| `enabled` | boolean | `false` | |
| `min_chunk_bytes` | integer | `16` | 1 to 16384 |
| `max_chunk_bytes` | integer | `512` | 1 to 16384 |

Conflict: `min_chunk_bytes` must not exceed `max_chunk_bytes`. Parameters are
checked even when the module is disabled.

### `[strategies.padding]`

| Key | Type | Default | Range |
|---|---|---|---|
| `enabled` | boolean | `false` | |
| `max_padding_bytes` | integer | `1024` | 0 to 65536 |
| `max_overhead_percent` | integer | `10` | 0 to 100 |

Conflict: when `enabled = true`, both budgets must be non-zero.

### `[diagnostics]`

| Key | Type | Default | Allowed |
|---|---|---|---|
| `max_events` | integer | `256` | 1 to 10000 (events kept in memory for reports) |
| `upload` | string | `"never"` | `never` only |

`upload` accepts only `"never"`. Diagnostics are never uploaded automatically,
and this build has no upload code path.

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
2. If any transport or strategy is enabled, `run` exits 4 and nothing starts.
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
  stops accepting, lets open relays close, and exits 0.
- **Ctrl-C, SIGTERM, SIGKILL:** the process ends immediately. Open connections are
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

## Outbound behaviour

- Direct TCP only. Phase 2 does not circumvent anything. A direct connection is
  visible to the network between this machine and the destination, exactly as an
  application connecting directly would be.
- Domain names are resolved with the system resolver. Resolution and connection
  attempts together must finish within `connect_timeout_ms`.
- Resolution runs on a helper thread so the wait can be bounded. `getaddrinfo`
  cannot be cancelled, so after a timeout that helper finishes on its own and its
  result is discarded.
- Relays forward bytes both ways with fixed 16 KiB buffers per direction. A
  finished direction half-closes its peer, so the reply can complete.
- A relay closes when both directions finish, when no traffic flows for
  `idle_timeout_secs`, on a socket error, or on shutdown.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | internal error |
| 2 | usage error |
| 3 | configuration invalid (file missing, unreadable, malformed, or rejected) |
| 4 | not implemented in this build (an enabled transport or strategy) |
| 5 | unavailable: no inbound service is enabled, or the listener cannot bind |
