# ADR 0005: Traffic strategies and coordination (Phase 3)

- **Status:** Accepted for Phase 3.
- **Date:** 2026-12-17

## Context

Phase 3 activates the coordination layer, which replaces the Phase 2 "direct only"
check, and adds traffic strategies. GOALS §5 and §6 describe the strategies, and
§6.5 gives the fallback rules. The environment has no raw sockets, no root, and no
packet capture, so only what an ordinary user-space process can do can be
implemented and tested.

## Decision

1. **Transport selection and traffic strategies are separate.** A transport decides
   how a connection is carried. A strategy decides how bytes are written. The
   coordinator checks both. Direct TCP is the only transport, and it is the baseline.
2. **Coordination produces an execution plan before any listener binds.** The plan
   names the transport, the strategies that run, their order, and every strategy
   dropped, with a reason. Enabled transports are always refused, under either
   policy, because a silent change of path would change what the user asked for.
3. **`unsupported_combination` selects the policy.** `reject` refuses the whole plan.
   `degrade` drops the unsupported strategies and the later member of each conflict,
   and reports each drop. Nothing is started silently.
4. **Segmentation is application-level write splitting.** When the first bytes are
   one complete, well-formed TLS ClientHello record, the record is written in writes
   of `fragment_size` bytes with `fragment_delay_ms` between them. The bytes are not
   changed or reordered. Everything else is forwarded unchanged, and the reason is
   reported. Counters count application writes, not packets.
5. **TCP packet segmentation is not implemented.** An application write is not a TCP
   segment. The operating system and the TCP stack decide packet boundaries, and
   may coalesce writes. Making packet boundaries deliberate would need raw sockets
   or socket options that this project does not use. The term "segmentation" in
   code and docs means application write splitting.
6. **SNI is not implemented.** Changing the server name in a ClientHello needs a TLS
   library hook that exposes the message for safe modification. Editing bytes of an
   established TLS implementation would be brittle, could change which certificate the
   server returns, and could weaken or confuse verification of the intended host.
   The SNI strategy has a typed configuration, a capability requirement, and an
   explicit not-implemented state. It does not read or rewrite the SNI value.
7. **Padding is not implemented for direct TCP.** Padding inserted into an ordinary
   byte stream becomes application data and corrupts the protocol. Padding needs a
   transport with an explicit framing layer. Direct TCP does not have one, so padding
   is refused or dropped, and no bytes are added.
8. **Ordering and conflicts.** The documented order is SNI, segmentation, padding.
   SNI conflicts with segmentation and padding, because the ClientHello order cannot
   be guaranteed without a TLS hook. A conflict is refused or degraded, never run.

## Consequences

Positive:

- Every strategy's state is explicit, and the output cannot describe a strategy as
  working when it is not.
- The plan is deterministic and is tested without sockets.
- Segmentation runs with no privileges and no dependencies.

Limitations:

- Segmentation has no measured effect against any real network device. The project
  does not claim a DPI bypass.
- Only the first ClientHello record is split. A ClientHello spanning several records
  is forwarded unchanged, because splitting it would require guessing record
  boundaries.
- Each segmented write may be coalesced by the operating system. Counters report what
  the application wrote, which is the only thing it can observe.

## Alternatives considered

- **TCP packet segmentation through raw sockets or `TCP_NODELAY` tuning.** Rejected:
  it needs root or unsafe code, and `TCP_NODELAY` controls coalescing, not packet
  boundaries.
- **Patching the ClientHello to change SNI.** Rejected for Phase 3: it needs a TLS
  library hook and a verification design that is not in scope.
- **Padding by appending bytes to ordinary streams.** Rejected: it corrupts the stream.

## Revisit when

- A transport with a real framing layer is added, which would make padding possible.
- A TLS library with a safe ClientHello hook is chosen (see ADR 0002).
- Measurements on a real network path justify changing the segmentation design.

## Evidence

- Unit tests of inspection, fragmentation, ordering, delay, and shutdown:
  `crates/piyazche-net/src/strategy/segmentation.rs`.
- Coordination rules: `crates/piyazche-net/src/coordination/plan.rs`.
- End-to-end checks: `crates/piyazche-net/tests/strategy_pipeline.rs`.
