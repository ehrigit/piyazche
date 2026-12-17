# ADR 0006: Single source of implementation status, and degrade conflict rules (Phase 5)

- **Status:** Accepted for Phase 5.
- **Date:** 2026-12-17

## Context

Phase 5 integrates the four crates and checks that what the user is told matches
what the code does. Two problems were found.

1. **Two sources of implementation status.** `piyazche-core` declared which modules
   this build runs (`ModuleId::is_implemented`). `piyazche-net` declared the same
   fact again in `strategy::catalog()`. A dead third copy, a status text table, also
   existed. Nothing forced the copies to agree.
2. **Conflicts marked running strategies as dropped.** Under `degrade`, a conflict
   between an unsupported strategy and a supported one was recorded against the
   supported one. Segmentation was reported as dropped while it still ran. This
   inflated the dropped count and emitted a `coordination.conflict.detected` event
   for a strategy that was applied.

## Decision

1. **`piyazche-core` owns implementation status.** `ModuleId::is_implemented` is the
   only declaration of what this build runs. `strategy::catalog()` derives its
   `Support` value from it. The fixed reason text for an unimplemented strategy stays
   in `piyazche-net`, next to the code that refuses it. A test fails if the two
   disagree.
2. **A conflict is recorded only against a strategy that is itself dropped.** A
   conflict whose partner is unsupported is reported as context for that unsupported
   strategy. It never marks a running strategy as dropped. Under `reject`, every
   problem still refuses the run, unchanged.
3. **Shutdown is not a failure.** A handshake cut short by an operator stop is a
   clean end, counted as `completed`, the same as a relay cut short by shutdown. The
   shutdown condition is a private marker matched by type. It is never inferred from
   an I/O error kind, so an operating-system `ConnectionAborted` from a peer is an
   I/O failure.
4. **A reached destination is never reported as a connect failure.** If the client
   leaves before the success reply, the result is a handshake failure, and
   `ConnectionStarted` is emitted only after the reply is written.
5. **Validated but unused settings are not reported as active.** `fallback_enabled`
   is validated. Its status line says it is validated only, and no fallback runs in
   this build.

## Consequences

- Counters change in two places. A handshake cut by shutdown moves from `failed` to
  `completed`. Dropped counts shrink, and only real drops are listed. Both are
  documented in `docs/diagnostics.md`, and tests were updated to the new rule.
- Adding a strategy means changing `is_implemented` in core. The net catalog follows
  automatically, so the two cannot disagree.
- Roadmap Phase 5 (adaptive fallback) is still not started. The phase in this ADR is
  the integration and release-readiness phase requested for this build.
