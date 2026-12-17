# ADR 0002: Async and networking stack

- **Status:** Accepted for Phase 2 and Phase 3. Revisit when the conditions under
  "Revisit when" hold.
- **Date:** 2026-12-17 (accepted; written after the Phase 2 and Phase 3 code)

## Context

Phase 2 needs a local SOCKS5 listener, a bounded outbound connect with timeouts, and
bidirectional relays. Phase 3 adds per-connection strategy steps that write to the
outbound stream with short delays. Two options were considered:

- blocking `std::net` with standard-library threads, or
- an asynchronous runtime such as Tokio.

The build environment has no access to crates.io. Only the local cargo cache and the
standard library are available, so a runtime dependency cannot be fetched and
built offline. The Linux aarch64 and Termux targets have not been tested, so
portability must come from using fewer moving parts.

## Decision

Use `std::net` (`TcpListener`, `TcpStream`, `ToSocketAddrs`) with standard-library
threads. Do not add an async runtime or any other external dependency to the
networking crate (`piyazche-net`) or to the rest of the workspace.

Concretely:

- The listener accepts in a polling loop (non-blocking `accept` with a short sleep)
  so that shutdown is noticed within a bounded interval.
- Each client connection runs on a scoped handler thread. The handler runs the
  downlink itself and starts one uplink thread. Thread counts are therefore two
  per connection, bounded by `inbound.socks5.max_connections`. Name resolution adds
  a short-lived helper thread per domain-name connect.
- Timeouts are explicit: read timeouts poll for shutdown and idle expiry, and
  `TcpStream::connect_timeout` bounds each connection attempt.
- Name resolution runs on a helper thread so the wait can be bounded.
  `getaddrinfo` cannot be cancelled, so a helper that outlives its timeout finishes
  on its own and its result is discarded.
- Shutdown is requested by closing standard input. Signal handling is not used
  because catching signals safely needs an external crate or unsafe code.

## Consequences

Positive:

- No external dependencies. Builds are reproducible offline, and the dependency
  tree is empty for this crate. The risk of supply-chain or licence issues is
  smaller.
- Behaviour is easy to follow: each timeout is visible in the code, and there is no
  scheduler to reason about.
- The code is portable in principle to every target with `std` threads. Only the
  Linux x86_64 target has been built and tested.

Trade-offs and limitations:

- Each connection costs two OS threads plus two 16 KiB relay buffers. A
  process cannot serve thousands of simultaneous connections. The default limit of
  64 connections (maximum 1024) keeps this bounded, but it is not a high-concurrency
  design.
- Blocking calls cannot be cancelled. Name resolution is bounded only by the
  helper-thread wait. A stuck resolver leaves a helper thread running until the
  resolver returns.
- Polling adds latency and wakeups: accept polls every 20 ms, reads every 100 ms.
  This is acceptable for the current scope and is not measured under load.
- There is no HTTP/2, no connection pooling, and no async I/O. Any future protocol
  that needs them will have to revisit this ADR.
- Phase 3 segmentation writes fragments with `thread::sleep` between writes.
  Shutdown is checked in short slices during the sleep, so a delay cannot hold the
  process up for longer than one slice.

Not measured: binary size, dependency count of an alternative, and behaviour under
load. The earlier validation tasks for this ADR (building a Tokio probe and an
`std` probe for comparison) were not carried out, because the offline environment
cannot fetch Tokio. This is recorded as a gap, not as evidence.

## Alternatives considered

- **Tokio (or async-std).** Rejected for now: it cannot be fetched offline, it adds a
  large dependency tree, and it has not been checked on the aarch64 or Termux
  targets. It would give better scalability and cancellable I/O.
- **`mio` (poll-based, without an async runtime).** Rejected: it is an external
  crate, and the same goals are met with `std`.

## Revisit when

- Concurrency needs go beyond a few hundred simultaneous connections, or measured
  latency under load is a problem.
- A transport (WebTunnel or Snowflake) needs cancellable I/O that `std` cannot
  provide.
- Dependency access to crates.io is available and the aarch64 and Termux targets
  have been tested with the candidate runtime.
- The owner approves a provisional choice of runtime in a separate ADR.

## Evidence

- `crates/piyazche-net/Cargo.toml`: the only dependency is the workspace crate
  `piyazche-core`. No external crate is listed.
- Phase 2 and Phase 3 tests run offline, using loopback only.
- Build and test results are recorded in the Phase 3 report, not here.
