# ADR 0003: Configuration format and CLI parsing

- **Status:** Accepted for Phase 1.
- **Date:** 2026-12-17

## Context

Configuration must be strict, versioned, and safe to print. Future transports and
strategies must be visibly disabled by default. The project has no dependency
budget for large parsers, and the Phase 1 environment could not download
crates.io, so the choice was also constrained by what could be built and tested.

## Decision

1. **Format:** TOML, with a deliberately small subset parsed by `toml_subset.rs`:
   tables, arrays of tables, strings, integers, and booleans. Floats, dates, inline
   tables, arrays, dotted keys, and multi-line strings are rejected with a message.
   This keeps the parser small and each rejection explicit.
2. **Versioning:** `config_version` is required and must equal `1`. It is checked
   first, so newer files get an explicit version error.
3. **Strictness:** unknown keys and tables are errors. Error messages name keys and
   lines, never values.
4. **Defaults:** every future module has `enabled = false`. Enabled modules pass
   validation and are reported as `enabled-not-implemented`.
5. **CLI parsing:** hand-written. The command set is small and fixed, and this
   avoids a parser dependency. Exit codes are defined in `piyazche-core`.

## Alternatives considered

- The `toml` and `serde` crates. Rejected for Phase 1: an extra dependency for a
  small schema, and dependency download could not be verified in this environment.
  The decision can be revisited once crates.io is reachable and CI confirms the build.
- `clap`. Rejected for now for the same reason. Revisit if the command surface grows.

## Consequences

- The TOML subset must be maintained. Users cannot use arrays or dates yet; the
  docs state this.
- Adding a `serde`-based loader later would need its own review of error messages
  to keep the no-value-echo rule.

## Evidence

Unit and integration tests in `piyazche-config/tests/schema.rs` and
`piyazche-cli/tests/cli.rs`. Results are in the Phase 1 report, not here.

## Revisit when

Phase 2 needs arrays of endpoints beyond the current structure, or a parser
dependency is approved.
