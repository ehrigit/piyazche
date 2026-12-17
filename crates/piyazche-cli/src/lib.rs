//! Command-line interface for piyazche.
//!
//! Phase 3 scope: argument parsing, configuration validation, status and
//! check reports (including the coordination plan), diagnostics, and `run`,
//! which starts the local SOCKS5 listener when it is enabled. See
//! `docs/configuration.md` for details.

mod args;
mod commands;
mod help;

use std::io::{Read, Write};

pub use args::{parse, Command, Invocation, OutputFormat, Parsed, UsageError};
use piyazche_core::ErrorCategory;

/// Runs the CLI with the given arguments (excluding the program name).
///
/// `input` is standard input. `run` treats its end (EOF) as the request for a
/// graceful shutdown, so the process should pass the real standard input.
///
/// Returns the process exit code. Output to `stdout` is reserved for results;
/// log events and error messages go to `stderr`.
pub fn run<I: Read + Send + 'static, O: Write, E: Write>(
    argv: &[String],
    input: I,
    stdout: &mut O,
    stderr: &mut E,
) -> u8 {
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
        Ok(Parsed::Command(invocation)) => commands::execute(&invocation, input, stdout, stderr),
    }
}
