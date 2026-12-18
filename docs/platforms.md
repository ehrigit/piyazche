# Platforms

This page says what has been built and run, and what has not. Each row carries one of
three labels:

- **Tested:** built, and the test suite was run on that platform.
- **Checked:** the code was type-checked or cross-compiled for that target. Nothing was
  linked or run.
- **NOT VERIFIED:** no check was performed. Do not treat the platform as supported.

## Status

| Target | Status | What was done |
|---|---|---|
| Linux x86_64 (`x86_64-unknown-linux-gnu`) | **Tested** | `cargo build`, `cargo test --workspace`, and `cargo clippy --all-targets -- -D warnings` on the development host. The SOCKS5 listener was exercised over loopback. |
| Linux aarch64 (`aarch64-unknown-linux-gnu`) | **Checked** | `cargo check --workspace --target aarch64-unknown-linux-gnu --all-targets` with a 1.88.0 compiler and standard library. No linker was available, so nothing was built into a binary or run. |
| Android via Termux (aarch64, Termux, no root) | **Partially verified (owner report)** | Owner-reported on Android/aarch64 Termux with rustc and cargo 1.100.1: `cargo clippy --workspace --all-targets -- -D warnings` PASS; `cargo build --workspace` PASS; `check`, `status`, and `run` with `config/example.toml` executed. The full crate test suite was **not passing**: three tests failed. The agent did not reproduce these results. See `docs/reports/final-project-completion.md`. |
| Windows, macOS, others | Not a target | Deferred. Nothing in this repository has been checked for them. |

"Checked" is not "tested". A type-check shows that the code compiles for the target. It
does not show that the target's linker works, that the binary starts, or that networking
behaves the same on that system.

## What the code assumes

- It uses only the Rust standard library and no `unsafe` code (`unsafe_code = "forbid"`
  in the workspace). It has no external crates.
- It uses no platform-specific APIs. The only platform-specific item is the Termux
  detection flag in diagnostics. It reads the `PREFIX` environment variable and reports
  only whether the value starts with `/data/data/com.termux`. The value is not stored or
  logged.
- It does not need root, a VPN service, a TUN device, raw sockets, packet injection,
  iptables, or changes to system routing. Nothing in the program requests them.
- It does not assume IPv6. The IPv6 test prints an explicit `SKIPPED:` line on a host
  without IPv6 loopback.
- Paths are not hard-coded. Tests use the system temporary directory.

## Prerequisites (x86_64 Linux)

- A Rust toolchain. `rust-toolchain.toml` requests `stable` with `rustfmt` and `clippy`.
- No system libraries and no network access beyond the crate registry (there are no
  registry dependencies, so none are needed).

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace --target x86_64-unknown-linux-gnu
```

## Cross-compiling for aarch64 Linux (type-check only)

This is what was run. It needs an aarch64 standard library for the same compiler version:

```sh
rustup target add aarch64-unknown-linux-gnu
cargo check --workspace --target aarch64-unknown-linux-gnu --all-targets
```

Linking an aarch64 binary also needs a cross-linker (for example `aarch64-linux-gnu-gcc`).
That was not available in the development environment, so no aarch64 binary was produced.

## Termux (Android): partially verified, tests failing

The owner ran the steps below on Android/aarch64 Termux, in ordinary user space, without
root. The agent did not run them and has no access to the device. The results are in
`docs/reports/phase-6-final-verification.md` (Update section) and in
`docs/reports/final-project-completion.md`.

- Build: `cargo build --workspace` PASS. Clippy with `-D warnings` PASS.
- CLI: `check`, `status`, and `run` with `config/example.toml` executed.
- Tests: not all passing. Three tests failed on Termux, and their investigation is open.
- Cross-build for `x86_64-unknown-linux-gnu` from Termux was not executed. It is NOT VERIFIED.
- Real-device networking coverage beyond these commands is NOT VERIFIED.

These notes describe the expected setup. Use them with the results above, not as proof
of support.

Expected prerequisites inside Termux:

- Termux installed from a source you trust, with no root.
- A Rust toolchain (for example `pkg install rust`). Check that the version matches
  `rust-toolchain.toml` or accept the Termux version.
- The repository copied into Termux storage.

Expected build and run:

```sh
cargo build --release
./target/release/piyazche config validate --config config/example.toml
```

Expected limits, even if the build succeeds:

- The listener binds to loopback only. Other apps on the device can connect to it, so
  enable `[inbound.socks5]` only when that is intended.
- Android may suspend background processes. A suspended `run` stops accepting
  connections. Nothing in this program keeps the device awake.
- The program does not use the Android VPN service. It does not route device traffic.
  Only applications that are configured to use the SOCKS5 address are affected.
- Signal handling is not implemented. Stop `run` by closing standard input.

The optional Arti build (`--features arti-transport`) has **not** been
built or run on Termux; it is CI-verified only on Linux x86_64. See
`docs/termux.md` for the native-dependency audit and the non-blocking
checklist to verify it (bridges additionally need a user-provided ARM PT
binary or a self-run loopback listener).

Before Termux is listed as supported, the three failing tests must pass on the device,
the full suite must pass there, and the SOCKS5 listener must be checked from another
local client. Until then the status is not "supported".

## Build configurations

| Configuration | Status |
|---|---|
| Debug, `x86_64-unknown-linux-gnu` | Tested |
| Release, `x86_64-unknown-linux-gnu` | Not separately tested |
| Debug, `aarch64-unknown-linux-gnu` (type-check) | Checked |
| Android (Termux), debug build | Built and CLI-run (owner report); full test suite FAIL (3 tests) |
| Android (Termux), `--features arti-transport` build | NOT VERIFIED (see `docs/termux.md`) |
| Any other Android target | NOT VERIFIED |

## Limits

- Platform-specific reset and error behaviour is not guaranteed. The tests check the
  program's own outcomes and counters, not operating-system error strings.
- Signal handling (Ctrl-C, SIGTERM) is deferred. It needs either a dependency or
  `unsafe` code, and neither is allowed in this phase.
- Continuous integration runs the same checks on Linux x86_64. Its results are not
  reproduced here.
