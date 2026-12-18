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
  "limitations": ["This build: local SOCKS5 listener (CONNECT, no authentication, loopback only) with direct TCP outbound.", "..."],
  "events": {"dropped": 0, "items": []}
}
```

Field notes:

- `source` is `defaults` or the configuration file's **name**, never its directory.
- `config.error` is `null`, or an object with `kind`, `key`, `line`, and `message`.
  The message never contains a setting's value.
- `modules[].state` is `disabled` or `enabled-not-implemented`. The `inbound.socks5`
  entry is reported with its own state, and its bind address is never included.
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
`command.not_implemented`. Networking events use the `net.` prefix:

| Event | When |
|---|---|
| `net.listening` | the listener is bound |
| `net.connection.opened` | a client connection was accepted |
| `net.connection.rejected` | closed because `max_connections` was reached |
| `net.connection.started` | the destination was reached; relaying begins (transport named) |
| `net.connection.completed` | a relayed connection ended normally, by idle timeout, or by shutdown |
| `net.connection.failed` | a relayed connection ended on a socket error, or a connection handler panicked (reason `internal_error`; the panic is caught and the listener keeps running) |
| `net.handshake.failed` | the client never completed a valid handshake |
| `net.connect.failed` | the destination could not be reached, or coordination refused |
| `net.accept_failed`, `net.listener_failed` | accept or listener errors |
| `net.stopped` | the listener stopped; carries the run totals |

Strategy and coordination events:

| Event | When |
|---|---|
| `coordination.plan.created` | the plan was built: transport, policy, applied and dropped counts, and the fallback rule (`none`, `bounded (<n> extra attempts)`) |
| `coordination.conflict.detected` | a strategy was dropped because it cannot run together with another requested strategy. A conflict that involves only a strategy which still runs is not reported |
| `strategy.enabled` | a requested strategy is part of the plan |
| `strategy.applied` | a strategy ran on one connection, with its application write count |
| `strategy.skipped` | a planned strategy did not run on one connection, with the reason |
| `strategy.unsupported` | a requested strategy cannot run in this build |

Path selection events (drained from the bounded decision log when `run` stops,
so a long run cannot accumulate unbounded per-connection selection records):

| Event | When |
|---|---|
| `path.selected` | a connection was assigned a path: `connection`, `path` (`direct` or `webtunnel`), `reason` (fixed human-readable text), `switched` (`true` when this decision moved away from the previous path — the visible trace of adaptive fallback) |

`status` prints the same explanation without running anything:
`selection decision: <path> — <reason>` in text, and `selection.decision` in
JSON. Reasons come from a closed set of static strings (for example
`manual path selected`, `preferred path selected`, `best eligible health
score`, `no eligible paths are currently available`); they cannot contain a
destination, URL, or payload.

Connection failures are split between `net.connection.failed` (a relay that broke)
and `net.connect.failed` or `net.handshake.failed` (no relay was reached). A
connection that never reached a relay is not reported as a failed relay.

`run.no_inbound_service` is emitted when `run` has nothing to serve.

`net.stopped` carries `accepted`, `rejected`, `completed`, `failed`, `peak_active`,
`segmented_connections`, and `segmented_writes`. `peak_active` is the highest number
of connections open at once. There is no live count after shutdown.

Counter rules: `accepted = completed + failed` after shutdown. A connection cut
short by shutdown is `completed`, whether it was in the handshake or in a relay.
Shutdown is an operator stop, not a failure. `rejected` counts clients closed
because `max_connections` was reached; they are not counted as accepted. A client
that leaves after a destination was reached is a handshake failure, not a connect
failure.

Scope: `diagnostics` reports only the events of its own invocation. It does not read
the events of a separate `run` process. Use the `run` log for a live or completed
run.

Connection and strategy events carry only a connection number, a fixed strategy,
transport, or path name, an error kind (for example `refused`, `timeout`,
`resolve_failed`), a fixed skip reason, a fixed selection reason, and counters.
They never carry the destination address, domain name, SNI value, tunnel URL, or
payload bytes.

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

Every limit below is enforced in code. Limits that are not listed are not enforced,
and no total memory bound is claimed (thread stacks and the operating system are not
counted).

- **Event buffer.** The in-memory buffer holds at most `diagnostics.max_events`
  events (default 256, range 1 to 10000). It drops the oldest event first and counts
  every drop. Retained events are already redacted when they are stored, so eviction
  cannot expose anything, and the report never shows more than `max_events` events.
  The limit also applies to a running sink: lowering it at startup evicts the oldest
  events and counts them.
- **Concurrent clients.** `inbound.socks5.max_connections` (default 64, range 1 to
  1024) is checked in the accept loop before a handler thread, a socket, or any
  per-connection buffer is created. A client over the limit is closed without a reply
  and reported as `net.connection.rejected`. A slot is released on every exit path,
  including errors, timeouts, and handler panics, so a new client is accepted as soon
  as a slot frees.
- **SOCKS5 handshake.** `inbound.socks5.handshake_timeout_ms` (default 10 s) bounds the
  greeting, the request, the reply write, and the wait for the first complete
  ClientHello when segmentation is planned.
- **Outbound connect and name resolution.** `outbound.connect_timeout_ms` (default
  10 s) bounds both together. At most 64 name lookups run at once (fixed, not
  configurable). A lookup over that limit fails at once with reply `0x01` and no thread
  is started.
- **Relay idle.** `inbound.socks5.idle_timeout_secs` (default 300 s).
- **Relay buffers.** 16 KiB per direction. The first-flight inspection buffer for a
  ClientHello is at most 16389 bytes (5-byte record header plus 16384 bytes). Anything
  larger is forwarded unchanged, not buffered.
- **SOCKS5 fields.** Domain names are at most 255 bytes (one length byte). Other
  request fields have fixed sizes.
- **Segmentation writes.** One ClientHello is split into at most 64 application
  writes. A `fragment_size` that would need more is raised internally to fit. This
  raise is computed but not yet reported in events or output.
- **Health.** `health.connect_timeout_ms` is validated but unused; health probing is
  not implemented.

## Privacy and what is not collected

- No payload bytes are logged or stored, by default or otherwise.
- No telemetry, no automatic upload, and no upload command exists.
- Diagnostics contain no endpoint hosts, no absolute paths, and no bridge lines.
- Packet capture is not implemented and is not part of diagnostics.

## Limitations

- Redaction and privacy claims are tested for the configuration, CLI, and networking
  event paths, using planted values. They do not prove that no other value can leak.
  Networking and strategy events carry no destination, host name, SNI, or payload, and
  the privacy tests check that for the planted cases.
- The diagnostics report reflects configuration and the local bind check. It does
  not report live connection counts from `run`, which are only in the log.
- Platform facts are informational. The Termux flag is set only when the
  `PREFIX` environment variable starts with `/data/data/com.termux`. It does not
  establish that Termux works, and Termux has not been tested.
