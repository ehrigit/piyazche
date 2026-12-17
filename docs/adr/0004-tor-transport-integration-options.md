# ADR 0004: Tor transport integration options

- **Status:** Proposed. Not decided. Research not yet performed.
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

None yet.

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
