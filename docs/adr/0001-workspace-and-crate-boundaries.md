# ADR 0001: Workspace and crate boundaries

- **Status:** Accepted for Phase 1. Crates beyond Phase 1 are planned, not created.
- **Date:** 2026-12-17

## Context

GOALS §9.1 lists fifteen crates. Phase 1 needs only the foundation. Empty placeholder
crates would look like working modules and would blur what is implemented.

## Decision

Phase 1 creates four crates and no others:

- `piyazche-core`: shared types with no I/O: exit-code categories, module state, version.
- `piyazche-config`: typed, versioned TOML configuration and strict validation.
- `piyazche-diagnostics`: logging, run IDs, redaction, bounded event buffer, report.
- `piyazche-cli`: argument parsing, commands, and the `piyazche` binary.

`piyazche-testkit` is dev-only and is not created in Phase 1. It will be added when
a test needs shared fixtures, so it is never an empty placeholder.

Dependencies point inward: `cli` → `config`, `diagnostics` → `core`. Nothing depends
on `cli`.

## Alternatives considered

- Create all fifteen crates now as stubs. Rejected: placeholders invite false claims.
- Put everything in `piyazche-cli`. Rejected: config and diagnostics must be testable
  without the binary.

## Consequences

- Phase 2 adds `piyazche-net`, `piyazche-health`, and related crates with the
  boundaries from GOALS §9.1.
- `piyazche-core` stays small. Growing it into a catch-all is a review item.

## Revisit when

A crate's responsibilities are no longer clear from its name, or Phase 2 needs a
cycle to be broken.
