# ADR 0002: Async and networking stack

- **Status:** Proposed. Not decided. Phase 1 has no networking.
- **Date:** 2026-12-17

## Context

Phase 2 needs timeouts, bounded concurrent probes, and TCP connect checks. The
options are a blocking `std::net` design with threads, or an async runtime such as
Tokio. Neither has been evaluated against this project's Linux aarch64 and Termux
goals.

## Decision

None yet. Phase 1 contains no networking code and no async runtime dependency.

## Validation tasks before accepting

1. Build a minimal probe with `std::net` and bounded threads. Measure binary size,
   dependency count, and behaviour under timeouts.
2. Build the same with Tokio. Check that it compiles for `x86_64-unknown-linux-gnu`
   and, separately, for aarch64 with actual testing, not inference.
3. Check the chosen crates' licences once the owner has confirmed the project licence.

## Revisit when

Phase 2 starts. Phase 2 must not begin until this ADR is accepted or the owner
approves proceeding with a provisional choice.
