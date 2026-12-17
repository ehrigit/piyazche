use std::fmt;

use piyazche_core::ErrorCategory;

/// Machine-readable reason a configuration was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigErrorKind {
    /// The file could not be read.
    Io,
    /// The file exceeds the configured size limit.
    TooLarge,
    /// The text is not valid UTF-8 or not valid in the supported TOML subset.
    Syntax,
    /// A key or table is not part of the schema.
    UnknownField,
    /// `config_version` is absent.
    MissingField,
    /// `config_version` names a schema this build does not support.
    UnsupportedVersion,
    /// A value has the wrong type, is outside its allowed set, or is out of range.
    InvalidValue,
    /// Two settings cannot be honoured together, or a reference is unresolvable.
    Conflict,
}

impl ConfigErrorKind {
    /// Stable machine-readable name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Io => "io",
            Self::TooLarge => "too_large",
            Self::Syntax => "syntax",
            Self::UnknownField => "unknown_field",
            Self::MissingField => "missing_field",
            Self::UnsupportedVersion => "unsupported_version",
            Self::InvalidValue => "invalid_value",
            Self::Conflict => "conflict",
        }
    }
}

/// A configuration error.
///
/// Messages never echo the value of a setting. Only key names, line numbers,
/// and expected shapes are reported, so secrets placed in a mistaken field do
/// not leak through error output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    kind: ConfigErrorKind,
    key: Option<String>,
    line: Option<usize>,
    message: String,
}

impl ConfigError {
    pub(crate) fn new(kind: ConfigErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            key: None,
            line: None,
            message: message.into(),
        }
    }

    pub(crate) fn at_line(mut self, line: usize) -> Self {
        self.line = Some(line);
        self
    }

    pub(crate) fn for_key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// Reason category.
    pub fn kind(&self) -> ConfigErrorKind {
        self.kind
    }

    /// Dotted key the error refers to, when one applies.
    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// One-based line number, for syntax and schema errors found while parsing.
    pub fn line(&self) -> Option<usize> {
        self.line
    }

    /// Human-readable message without any setting values.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Every configuration error maps to the configuration exit category.
    pub fn category(&self) -> ErrorCategory {
        ErrorCategory::Config
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)?;
        match (self.key.as_deref(), self.line) {
            (Some(key), Some(line)) => write!(f, " (key `{key}`, line {line})"),
            (Some(key), None) => write!(f, " (key `{key}`)"),
            (None, Some(line)) => write!(f, " (line {line})"),
            (None, None) => Ok(()),
        }
    }
}

impl std::error::Error for ConfigError {}
