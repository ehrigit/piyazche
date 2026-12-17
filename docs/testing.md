# Testing

## Commands

Run from the repository root. These are the same four steps CI runs
(`.github/workflows/ci.yml`):

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --target x86_64-unknown-linux-gnu
```

The Rust toolchain is pinned by `rust-toolchain.toml` (stable, with `rustfmt` and
`clippy`). `rustfmt.toml` holds the formatter settings.

## What is tested

| Area | Where | Kind |
|---|---|---|
| Exit-code mapping | `piyazche-core` unit tests | unit |
| TOML subset parsing, line numbers, rejected syntax | `piyazche-config/src/toml_subset.rs` | unit |
| Schema rules, defaults, ranges, cross-field conflicts | `piyazche-config/tests/schema.rs` | integration |
| Shipped `config/example.toml` loads and validates | `piyazche-config/tests/schema.rs` | integration |
| Redaction rules | `piyazche-diagnostics/src/redact.rs` | unit |
| Event buffer, log formats, report JSON | `piyazche-diagnostics` | unit |
| Argument parsing and usage errors | `piyazche-cli/src/args.rs` | unit |
| Real binary: exit codes, stdout/stderr separation, output formats | `piyazche-cli/tests/cli.rs` | end-to-end |
| Validation happens before any child process starts | `piyazche-cli/tests/cli.rs` | end-to-end |
| Planted secret absent from validate, status, and diagnostics output | `piyazche-cli/tests/cli.rs` | end-to-end |

The end-to-end tests run the compiled `piyazche` binary. The "no process starts"
test uses a fake executable in a temporary directory: if the binary ran it, a marker
file would appear, and the test fails.

## Test hygiene

- Tests create temporary files in the system temp directory and remove them on drop.
- No test makes network connections. Phase 1 has no networking code to test.
- No test needs root, a Tor binary, or a particular architecture.

## Not yet tested

- Linux aarch64 and Termux: not built or run. Do not claim support.
- Health checks, probing, selection, and any network behaviour: not implemented
  (Phase 2+).
- A planted secret in the event buffer and in the JSON report: the rules are
  covered by unit tests, but there is no end-to-end test for those two outputs yet.
- Real `rustfmt` output: only checked by CI. Earlier local checks used an
  approximate formatter (see the Phase 1 report).

## Adding tests

- Put unit tests next to the code they test, in a `#[cfg(test)] mod tests`.
- Put behaviour that crosses crates or uses the binary in `tests/`.
- Tests must be deterministic. Do not depend on wall-clock timing or on the
  developer's home directory.
