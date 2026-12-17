# Diagnostics, logging, and redaction

This document describes what piyazche records, what it prints, and what it never
records. Diagnostics stay local. Nothing is uploaded, and no payload data is
collected.

## Commands

```sh
piyazche diagnostics                      # human-readable report on stdout
piyazche diagnostics --format json        # machine-readable report on stdout
piyazche diagnostics --config <PATH> --format json
```

`diagnostics` exits `0` when the configuration is valid and `3` when it is not.
The report is printed in both cases, with `config.status = "invalid"` and the
error described, so a broken file can still be reported.

## Report schema (`piyazche.diagnostics`, version 1)

```json
{
  "schema": "piyazche.diagnostics",
  "schema_version": 1,
  "run_id": "run-2f837e5b55edbd6e",
  "generated_at": "2026-12-17T18:59:26Z",
  "piyazche_version": "0.1.0",
  "platform": {"os": "linux", "arch": "x86_64", "family": "unix", "termux": false},
  "config": {"source": "defaults", "status": "valid", "config_version": 1, "error": null},
  "modules": [
    {"name": "webtunnel", "kind": "transport", "config_path": "transports.webtunnel",
     "enabled": false, "state": "disabled"}
  ],
  "selection": {"mode": "auto", "preferred": null, "fallback_enabled": true,
                "unsupported_combination": "reject"},
  "endpoints_configured": 0,
  "limitations": ["Phase 1 build: configuration, CLI, and diagnostics only; ..."],
  "events": {"dropped": 0, "items": []}
}
```

Field notes:

- `source` is `defaults` or the configuration file's **name**, never its directory.
- `config.error` is `null`, or an object with `kind`, `key`, `line`, and `message`.
  The message never contains a setting's value.
- `modules[].state` is `disabled` or `enabled-not-implemented`. No other value
  is produced in Phase 1.
- `endpoints_configured` is a count. Endpoint hosts are never included.
- `events.items` holds the events emitted during the run, already redacted, in the
  order they happened. `events.dropped` counts events evicted from the bounded buffer.
- `schema_version` increases on any incompatible change. New optional fields may
  be added without a version change.

## Run IDs

Each invocation gets a run ID of the form `run-` followed by 16 hex digits. It is
random, built from the standard library's per-process random keys, the clock,
and the process ID. It contains no user name, host name, address, or path. The
same ID appears in every log line and in the report of one run.

## Logging

- Log records go to **stderr**. Results go to **stdout**. Scripts can rely on
  stdout containing only results.
- Level and format come from `[logging]`, defaulting to `info` and `text`.
- Text lines look like this:

  ```
  2026-12-17T18:59:31Z ERROR config.invalid source=a.toml kind=invalid_value config_key=logging.level line=3 run_id=run-7521598067621714
  ```

- JSON lines are one object per line:

  ```json
  {"ts":"2026-12-17T18:59:31Z","level":"debug","run_id":"run-a8d442d959122ad3","event":"config.loaded","fields":{"source":"e.toml","config_version":"1"}}
  ```

Event names are stable dotted identifiers, such as `config.loaded`,
`config.invalid`, `command.started`, `command.finished`, and
`command.not_implemented`.

Log writes never change a command's exit code. If stderr is closed, the failure
is counted, not raised.

## Redaction

All redaction is in one module (`piyazche-diagnostics::redact`). It runs when an
event field or report string is created. Unredacted values are never buffered,
written, or serialized.

1. **Sensitive field names** lose their whole value. Matched after lowercasing
   and removing separators. Names containing `password`, `passwd`, `passphrase`,
   `secret`, `token`, `credential`, `private_key`, `api_key`, `session_key`,
   `authorization`, `proxy_auth`, `cookie`, or `bridge` are redacted, as are the
   exact names `key`, `pass`, `pw`, `psk`, `auth`, `host`, `hostname`, `address`,
   `addr`, and `ip`.
2. **Free text** is scanned:
   - `key=value` and `key: value` pairs with a sensitive key lose their value.
   - `Authorization:`-style headers lose the rest of the line.
   - `Bearer <token>` loses the token.
   - URL userinfo (`scheme://user:pass@host`) is reduced to `scheme://[REDACTED]@host`.
   - A PEM block (`-----BEGIN ...`) is replaced entirely by `[REDACTED PRIVATE KEY BLOCK]`.
   - Transport bridge lines (`webtunnel`, `snowflake`, `obfs4`, `Bridge`) are
     replaced by `[REDACTED BRIDGE LINE]`, keeping only the keyword.

Redaction is deliberately conservative. A false positive hides a harmless value.
A false negative leaks a credential, which is the worse outcome.

Tested: a secret planted in a configuration value is absent from stdout and
stderr for `config validate`, `status`, and both `diagnostics` formats. Redaction
rules for log fields and free text are covered by unit tests in
`piyazche-diagnostics`. The event buffer and JSON report are not yet checked
with a planted secret in a dedicated test.

Limitation: redaction is pattern-based. It cannot detect a secret that does not
match these patterns. The main defence is that the configuration schema has no
field for a credential.

## Bounded buffers and timeouts

- The in-memory event buffer holds at most `diagnostics.max_events` events (default 256)
  and drops the oldest first, counting the drops.
- Phase 1 performs no network I/O, so there are no network timeouts yet.
  `health.connect_timeout_ms` is validated for use by Phase 2.

## Privacy and what is not collected

- No payload bytes are logged or stored, by default or otherwise.
- No telemetry, no automatic upload, and no upload command exists.
- Diagnostics contain no endpoint hosts, no absolute paths, and no bridge lines.
- Packet capture is not implemented and is not part of diagnostics.

## Limitations

- Redaction and privacy claims are tested for the Phase 1 code paths only.
- Platform facts are informational. The Termux flag is set only when the
  `PREFIX` environment variable starts with `/data/data/com.termux`. It does not
  establish that Termux works, and Termux has not been tested.
