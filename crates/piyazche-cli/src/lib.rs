//! Command-line interface for piyazche.
//!
//! Phase 1 scope: argument parsing, configuration validation, status and
//! check reports, diagnostics, and an honest `run` that reports it is not
//! implemented. See `docs/configuration.md` for what each command does.

mod args;
mod commands;
mod help;

use std::io::Write;

pub use args::{parse, Command, Invocation, OutputFormat, Parsed, UsageError};
use piyazche_core::ErrorCategory;

/// Runs the CLI with the given arguments (excluding the program name).
///
/// Returns the process exit code. Output to `stdout` is reserved for results;
/// log events and error messages go to `stderr`.
pub fn run<O: Write, E: Write>(argv: &[String], stdout: &mut O, stderr: &mut E) -> u8 {
    match parse(argv) {
        Err(UsageError(message)) => {
            let _ = writeln!(stderr, "piyazche: {message}");
            let _ = writeln!(stderr, "Run `piyazche --help` for usage.");
            ErrorCategory::Usage.exit_code()
        }
        Ok(Parsed::Help) => {
            let _ = write!(stdout, "{}", help::HELP);
            piyazche_core::EXIT_SUCCESS
        }
        Ok(Parsed::Version) => {
            let _ = writeln!(stdout, "piyazche {}", env!("CARGO_PKG_VERSION"));
            piyazche_core::EXIT_SUCCESS
        }
        Ok(Parsed::Command(invocation)) => commands::execute(&invocation, stdout, stderr),
    }
}
