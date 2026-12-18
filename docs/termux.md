# Termux (Android) checklist — partially verified, Arti unverified

This is the non-blocking verification checklist for Android/Termux. It is
deliberately **not** a CI job and must never become a gate that weakens the
Linux gates. `docs/platforms.md` remains the platform status record; this
file is the step-by-step path to improve it.

Status tiers, stated plainly:

- **Default build on Termux: owner-reported.** `cargo clippy --workspace
  --all-targets -- -D warnings` and `cargo build --workspace` pass on
  device; `check`, `status`, and `run` were executed. The three test
  failures previously reported there have since been fixed deterministically
  in the tests (see the changelog); a fresh full-suite run on the device to
  confirm is still outstanding and is the owner's verification step.
- **`--features arti-transport` build on Termux: NOT verified.** No Termux
  build or run of the Arti feature has been reported. The Arti build is
  CI-verified only on Linux x86_64 (system OpenSSL + liblzma). A Linux
  build success is not Termux support.
- **Arti bridges/PTs on Termux: additionally unverified and usually
  unavailable off the shelf** — they need a user-provided ARM
  pluggable-transport binary or a self-run loopback listener (next section).

## Native dependency audit (`--features arti-transport`)

Derived from `Cargo.lock`'s Arti subtree; "Termux package" is the expected
provider, to be confirmed on device in step 4 below.

| Need | Why | Termux package |
|---|---|---|
| C compiler | `ring` (rustls stack — also in the default build; the deliberate ring provider keeps cmake/LLVM tooling out), bundled SQLite (`libsqlite3-sys` via `static-sqlite`), `zstd-sys`, bundled xz sources (`liblzma-sys`), and every `cc` build script | `clang` (or `gcc`) |
| OpenSSL headers + libraries | `openssl-sys` via Arti's `native-tls` backend (Arti builds only) | `openssl` |
| `pkg-config` | locating OpenSSL for `openssl-sys` | `pkg-config` |
| Perl | **not needed**: ring 0.17's build is cc-driven | — |
| cmake | **not needed**: no aws-lc-sys anywhere in the graph | — |
| System liblzma | normally **not needed**: `liblzma-sys` builds its bundled xz sources with the C compiler (verify on device; `xz` package is the fallback) | `xz` (fallback only) |
| PT binary (bridges only) | none is bundled or downloaded by this project; Termux repos do not typically package `lyrebird`/`obfs4proxy` | bring your own ARM binary, or run an unmanaged listener yourself |
| Rust ≥ 1.92 | arti-client's MSRV; below this, only the default build is possible | `rust` (check `rustc --version`) |

## Checklist (on device, in order)

1. **Toolchain.** `pkg update && pkg install rust clang openssl pkg-config git`,
   then record `rustc --version` and `uname -m`. Arti steps below require
   Rust ≥ 1.92 regardless of `rust-toolchain.toml`.
2. **Source.** `git clone https://github.com/ehrigit/piyazche.git && cd
   piyazche`, then check out the branch under test (until the Arti PR
   merges; afterwards the default branch).
3. **Default build (owner-reported tier).**
   `cargo build --release`, then
   `./target/release/piyazche config validate --config config/example.toml`.
   Optionally `cargo test --workspace` — the three previously known
   failures were fixed deterministically; if any of them (or a new
   failure) appears, record it distinctly instead of conflating them.
4. **Arti build (the unverified tier).**
   `cargo build -p piyazche-cli --features arti-transport`.
   If `openssl-sys` cannot find OpenSSL, check `pkg-config --modversion
   openssl` and set `OPENSSL_DIR=$PREFIX` as a fallback.
5. **Arti direct, no bridges.** Configuration with
   `[transports.arti] enabled = true` and an absolute, Termux-writable
   `state_dir` (for example `$HOME/.piyazche-arti`); start
   `./target/release/piyazche run --config <your-config>` and fetch a real
   site through the SOCKS5 listener (for example
   `curl --socks5-hostname 127.0.0.1:<port> https://example.com`).
   Success means bytes arrived over Tor; note the first-connect
   (bootstrap) time. This proves direct Arti only — not bridges.
6. **Bridges/PT (only with prerequisites you bring).** Add `bridges` +
   `[[transports.arti.pt_transports]]` (managed ARM PT binary path, or an
   unmanaged loopback listener you run yourself) per
   `docs/configuration.md`, then repeat the fetch. A failure here does
   not invalidate step 5; report it separately, including which form
   (managed/unmanaged) and binary you used.
7. **Report back.** `rustc --version`, `uname -m`, the tail of each build
   log, and which steps passed or failed, verbatim. Platform status in
   `docs/platforms.md` changes only from device output like this.

## Why there is no GitHub Actions Termux job

Cross-compiling to `aarch64-linux-android` in CI would need the Android
NDK plus `openssl-sys` Android wiring, and would prove only
cross-compilation — not on-device runtime (Bionic, `$PREFIX` layout,
background-process limits). It is deliberately not added. If such a job
is ever added, it stays non-blocking and must not weaken the Linux
x86_64 gates.

## Known risks

- Termux's Rust package can lag `rust-toolchain.toml` (floating `stable`);
  below 1.92 the Arti steps cannot build at all.
- The full test suite is slow on device; build + CLI smoke (steps 3–5) is
  the meaningful first proof, with suite results recorded as-is.
- Android may suspend a background `run`; the program does not use the
  Android VPN service or keep the device awake (see `docs/platforms.md`).
- `state_dir` must be absolute and writable from Termux user space; the
  same redaction rules apply (the path is never printed).
