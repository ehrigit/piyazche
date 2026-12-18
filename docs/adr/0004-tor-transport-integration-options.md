# ADR 0004: Tor transport integration options

- **Status:** Accepted in part, 2026-12-17: WebTunnel is implemented as an
  in-process adapter (decision below). Snowflake remains proposed; options 1
  and 2 (external binary / linked library) are deferred for both.
- **Date:** 2026-12-17

## Context

GOALS.md (WebTunnel and Snowflake sections) requires that the exact external implementation,
protocol integration, and version be selected through an ADR after checking
maintained upstream options and their Linux and Android compatibility. Do not
write a private protocol that claims WebTunnel compatibility.

Phase 1 implements none of this. The config only has `enabled = false` toggles
and an optional `executable` path, both validated and reported as
`enabled-not-implemented`.

## Decision

**WebTunnel (Phase 8):** implement the transport in process rather than
running an external client binary.

- The bridge dials the configured `wss://` endpoint directly: TCP → TLS
  (rustls, ring provider; system trust store plus optional `ca_file`; no
  plaintext and no skip-verification path) → an RFC 6455 opening handshake →
  binary frames translated to and from the unchanged SOCKS5 relay.
- Target signalling is the Upgrade request's `Host: host:port` header, the
  SOCKS destination — the same convention wstunnel clients use. This
  adapter therefore claims **no wire compatibility with the Tor WebTunnel
  pluggable transport**, whose client dials a fixed bridge endpoint from a
  `Bridge webtunnel <addr> url=...` line and does not exchange targets in
  the tunnel. GOALS' instruction not to invent a private protocol that
  *claims* to be WebTunnel-compatible is honoured: nothing here claims that.
- Configuration is `enabled` + `wss_url` (+ optional `ca_file`); there is no
  `executable`. The coordinator selects the transport only when
  `selection.preferred = "webtunnel"`; enabling it without selecting it is
  an explicit configuration refusal, never a silent fallback to direct TCP.
- Rationale: no maintained WebTunnel client exists as a linkable library,
  an external binary would add Termux distribution, supervision, and
  licence questions the project has not resolved (options 1 and 2), and TLS
  is available through rustls without changing the dependency policy beyond
  the crates recorded in the Phase 8 report.

**Snowflake:** no decision; still proposed (options 1–3 remain open).

### Rejected for this phase

- Running an upstream external WebTunnel binary as a child process
  (option 1): deferred, not adopted. The ROADMAP's
  `piyazche-transport-webtunnel` adapter with executable validation remains
  future work if wire-compatible PT behaviour is ever required.
- Any claim of Tor WebTunnel PT compatibility: rejected explicitly.

## Options to evaluate

1. Run an upstream external client binary as a child process, with a pinned version.
2. Link an upstream library, if one exists and is maintained.
3. Defer transports entirely and ship direct endpoints only.

## Validation tasks

- Identify the maintained upstream WebTunnel and Snowflake clients and their versions.
- Record their licences, interfaces, and supported architectures.
- Test any candidate binary on Linux x86_64. Mark aarch64 and Termux as untested
  unless they are actually run.
- Confirm the owner's licence and distribution constraints before committing to a binary.

## Revisit when

Phase 3 starts, or when the owner asks for a transport decision.
