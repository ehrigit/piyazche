# Configuration reference (schema version 1)

piyazche reads one TOML file, passed with `--config <PATH>`. Without `--config`,
built-in defaults are used. The file is validated completely before any command
does anything else.

Start from [`config/example.toml`](../config/example.toml) and check it with:

```sh
piyazche config validate --config config/example.toml
```

## Status legend

Each section is marked with what the current build does with it:

- **implemented**: the setting changes behaviour in this build.
- **validated only**: the setting is checked and stored, but nothing acts on it yet.
- **reserved**: the setting is part of the schema for a later phase. It is checked
  and kept, but has no effect.

Enabling a transport or strategy is validated. It is then reported as
`enabled-not-implemented`, and nothing is started.

| Section | Status in Phase 1 |
|---|---|
| `config_version` | implemented |
| `logging` | implemented |
| `diagnostics` | implemented (`max_events`); `upload` is fixed to `never` |
| `endpoints` | validated only (probing arrives in Phase 2) |
| `health` | validated only (reserved for Phase 2) |
| `selection` | validated only (reserved for Phase 2) |
| `paths` | validated only (reserved) |
| `transports.webtunnel`, `transports.snowflake` | validated only; enabling reports *not implemented* |
| `strategies.sni`, `strategies.segmentation`, `strategies.padding` | validated only; enabling reports *not implemented* |

## Rules for every file

- `config_version` is required and must be `1`. Any other value is an
  `unsupported_version` error. The version check runs before any other check, so
  a file for a newer schema reports the version rather than a list of unknown fields.
- Unknown keys and unknown tables are errors. Typos are never ignored.
- Each value has one type: strings in `"..."` or `'...'`, integers as decimal
  digits (underscores allowed between digits, e.g. `1_000`), booleans `true` or `false`.
- Not supported in v1 (rejected with a specific message): floating-point numbers,
  dates, arrays, inline tables, dotted keys, quoted keys, multi-line strings.
- A key may appear only once. A table may be defined only once.
- Files are limited to 256 KiB and must be UTF-8.
- Error messages name the key and line, and never echo a setting's value. Key
  names are echoed, so do not use a secret as a key name.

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

Log records go to stderr. Stdout carries only command results. Logging
settings take effect once the configuration loads, so an invalid file is reported
at `error` level with the default settings.

### `[health]` (validated only)

| Key | Type | Default | Range |
|---|---|---|---|
| `connect_timeout_ms` | integer | `3000` | 100 to 60000 |
| `probe_interval_secs` | integer | `30` | 5 to 3600 |
| `max_concurrent_probes` | integer | `8` | 1 to 32 |
| `failure_threshold` | integer | `3` | 1 to 100 |
| `cooldown_secs` | integer | `30` | 0 to 3600 |

Conflict: `connect_timeout_ms` must be less than `probe_interval_secs * 1000`.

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

Host values are never printed by status, check, or diagnostics output.

### `[selection]` (validated only)

| Key | Type | Default | Allowed |
|---|---|---|---|
| `mode` | string | `"auto"` | `auto`, `manual`, `prefer` |
| `preferred` | string | unset | an endpoint `id`, or an enabled transport name |
| `fallback_enabled` | boolean | `true` | |
| `unsupported_combination` | string | `"reject"` | `reject`, `degrade` |

Intended semantics, to be implemented in Phase 2:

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

No bridge line or credential belongs in this file. Future phases will reference
protected files or environment variables instead. Enabling a transport here does
not start it in Phase 1.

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
checked even when the module is disabled, so a bad value is never hidden.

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
4. Ranges and cross-field conflicts.

No network activity or child process happens before step 4 succeeds, and no
command runs without a valid configuration.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | internal error |
| 2 | usage error |
| 3 | configuration invalid (file missing, unreadable, malformed, or rejected) |
| 4 | not implemented in this build |
| 5 | unavailable on this platform or configuration (reserved; not produced yet) |
