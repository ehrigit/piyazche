//! Command-line parsing. Hand-written, because the surface is small and a
//! parser dependency would add more review burden than it removes.

use std::fmt;
use std::path::PathBuf;

/// A runnable subcommand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    ConfigValidate,
    Status,
    Check,
    Run,
    Diagnostics,
}

impl Command {
    /// Name used in messages.
    pub const fn name(self) -> &'static str {
        match self {
            Self::ConfigValidate => "config validate",
            Self::Status => "status",
            Self::Check => "check",
            Self::Run => "run",
            Self::Diagnostics => "diagnostics",
        }
    }

    /// Whether `--format` is accepted for this command.
    pub const fn supports_format(self) -> bool {
        !matches!(self, Self::Run)
    }
}

/// Output encoding for command results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Text,
    Json,
}

/// A parsed subcommand with its options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub command: Command,
    pub config: Option<PathBuf>,
    pub format: OutputFormat,
}

/// What the user asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Help,
    Version,
    Command(Invocation),
}

/// Invalid command-line usage. The message never includes secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageError(pub String);

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn usage(message: impl Into<String>) -> UsageError {
    UsageError(message.into())
}

fn set_once<T>(slot: &mut Option<T>, value: T, option: &str) -> Result<(), UsageError> {
    if slot.is_some() {
        return Err(usage(format!("{option} was given more than once")));
    }
    *slot = Some(value);
    Ok(())
}

fn parse_format(value: &str) -> Result<OutputFormat, UsageError> {
    match value {
        "text" => Ok(OutputFormat::Text),
        "json" => Ok(OutputFormat::Json),
        _ => Err(usage("--format must be `text` or `json`")),
    }
}

/// Parses arguments excluding the program name.
pub fn parse(args: &[String]) -> Result<Parsed, UsageError> {
    let mut positional: Vec<&str> = Vec::new();
    let mut config: Option<PathBuf> = None;
    let mut format: Option<OutputFormat> = None;
    let mut help = false;
    let mut version = false;

    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let arg = arg.as_str();
        match arg {
            "-h" | "--help" => help = true,
            "-V" | "--version" => version = true,
            "--config" => {
                let value = iter
                    .next()
                    .ok_or_else(|| usage("--config requires a path"))?;
                set_once(&mut config, PathBuf::from(value), "--config")?;
            }
            "--format" => {
                let value = iter
                    .next()
                    .ok_or_else(|| usage("--format requires a value"))?;
                set_once(&mut format, parse_format(value)?, "--format")?;
            }
            _ if arg.starts_with("--config=") => {
                let value = &arg["--config=".len()..];
                if value.is_empty() {
                    return Err(usage("--config requires a path"));
                }
                set_once(&mut config, PathBuf::from(value), "--config")?;
            }
            _ if arg.starts_with("--format=") => {
                set_once(
                    &mut format,
                    parse_format(&arg["--format=".len()..])?,
                    "--format",
                )?;
            }
            _ if arg.starts_with('-') && arg != "-" => {
                return Err(usage(format!("unknown option `{arg}`")));
            }
            _ => positional.push(arg),
        }
    }

    if help {
        return Ok(Parsed::Help);
    }
    if version {
        return Ok(Parsed::Version);
    }

    let command = match positional.as_slice() {
        [] => return Err(usage("missing command")),
        ["config", "validate"] => Command::ConfigValidate,
        ["config", other, ..] => {
            return Err(usage(format!(
                "unknown config subcommand `{other}`; expected `validate`"
            )))
        }
        ["config"] => return Err(usage("`config` requires a subcommand: `config validate`")),
        ["status"] => Command::Status,
        ["check"] => Command::Check,
        ["run"] => Command::Run,
        ["diagnostics"] => Command::Diagnostics,
        [other, ..] if positional.len() == 1 => {
            return Err(usage(format!("unknown command `{other}`")))
        }
        _ => return Err(usage("unexpected extra arguments")),
    };

    if format.is_some() && !command.supports_format() {
        return Err(usage(format!(
            "--format is not supported by `{}`",
            command.name()
        )));
    }

    Ok(Parsed::Command(Invocation {
        command,
        config,
        format: format.unwrap_or(OutputFormat::Text),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    fn command_of(items: &[&str]) -> Invocation {
        match parse(&argv(items)) {
            Ok(Parsed::Command(inv)) => inv,
            other => panic!("expected command, got {other:?}"),
        }
    }

    fn usage_of(items: &[&str]) -> String {
        match parse(&argv(items)) {
            Err(UsageError(message)) => message,
            other => panic!("expected usage error, got {other:?}"),
        }
    }

    #[test]
    fn help_and_version_are_recognised_anywhere() {
        assert_eq!(parse(&argv(&["--help"])), Ok(Parsed::Help));
        assert_eq!(parse(&argv(&["status", "-h"])), Ok(Parsed::Help));
        assert_eq!(parse(&argv(&["--version"])), Ok(Parsed::Version));
        assert_eq!(parse(&argv(&["-V"])), Ok(Parsed::Version));
    }

    #[test]
    fn parses_every_command() {
        assert_eq!(command_of(&["status"]).command, Command::Status);
        assert_eq!(command_of(&["check"]).command, Command::Check);
        assert_eq!(command_of(&["run"]).command, Command::Run);
        assert_eq!(command_of(&["diagnostics"]).command, Command::Diagnostics);
        assert_eq!(
            command_of(&["config", "validate"]).command,
            Command::ConfigValidate
        );
    }

    #[test]
    fn config_and_format_options_in_both_spellings() {
        let inv = command_of(&["--config", "a.toml", "status", "--format=json"]);
        assert_eq!(inv.config, Some(PathBuf::from("a.toml")));
        assert_eq!(inv.format, OutputFormat::Json);
        let inv = command_of(&["config", "validate", "--config=b.toml"]);
        assert_eq!(inv.config, Some(PathBuf::from("b.toml")));
        assert_eq!(inv.format, OutputFormat::Text);
    }

    #[test]
    fn rejects_unknown_commands_and_options() {
        assert!(usage_of(&["frobnicate"]).contains("unknown command"));
        assert!(usage_of(&["status", "--bogus"]).contains("unknown option"));
        assert!(usage_of(&["config"]).contains("requires a subcommand"));
        assert!(usage_of(&["config", "show"]).contains("unknown config subcommand"));
        assert!(usage_of(&["status", "extra"]).contains("unexpected extra arguments"));
        assert!(usage_of(&[]).contains("missing command"));
    }

    #[test]
    fn rejects_bad_option_values_and_duplicates() {
        assert!(usage_of(&["status", "--format", "xml"]).contains("must be"));
        assert!(usage_of(&["status", "--format"]).contains("requires a value"));
        assert!(usage_of(&["status", "--config"]).contains("requires a path"));
        assert!(usage_of(&["status", "--config="]).contains("requires a path"));
        assert!(usage_of(&["status", "--config", "a", "--config", "b"]).contains("more than once"));
    }

    #[test]
    fn run_rejects_format_because_it_has_no_output_yet() {
        assert!(usage_of(&["run", "--format", "json"]).contains("not supported by `run`"));
    }
}
