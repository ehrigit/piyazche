//! Typed, versioned configuration for piyazche.
//!
//! Loading is strict: unknown fields, unsupported `config_version` values,
//! invalid values, and conflicting settings are all errors. Nothing here opens
//! a network connection or starts a process.
//!
//! ```
//! use piyazche_config::Config;
//!
//! let config = Config::parse_str("config_version = 1\n[logging]\nlevel = \"debug\"\n").unwrap();
//! assert_eq!(config.logging.level, piyazche_core::LogLevel::Debug);
//! assert!(!config.transports.webtunnel.enabled);
//! ```

mod error;
mod model;
mod schema;
mod section;
mod toml_subset;
mod validate;

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

pub use error::{ConfigError, ConfigErrorKind};
pub use model::{
    ArtiConfig, ArtiPtTransportConfig, Config, Diagnostics, Endpoint, Health, Logging,
    PaddingConfig, Paths, SegmentationConfig, Selection, SelectionMode, Strategies, ToggleConfig,
    TransportConfig, Transports, UnsupportedCombination, UploadPolicy, CONFIG_VERSION,
    DEFAULT_ARTI_WORKER_THREADS, MAX_CONFIG_BYTES,
};

impl Config {
    /// Parses and validates configuration text.
    pub fn parse_str(text: &str) -> Result<Config, ConfigError> {
        let table = toml_subset::parse(text)?;
        schema::from_table(table)
    }

    /// Reads, size-checks, parses, and validates a configuration file.
    ///
    /// The file is read at most once and never more than
    /// [`MAX_CONFIG_BYTES`] bytes. Error messages omit the path, which may
    /// contain personal directory names.
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let file = File::open(path).map_err(io_error)?;
        let mut bytes = Vec::new();
        file.take(MAX_CONFIG_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        if bytes.len() > MAX_CONFIG_BYTES {
            return Err(ConfigError::new(
                ConfigErrorKind::TooLarge,
                format!("configuration file exceeds {MAX_CONFIG_BYTES} bytes"),
            ));
        }
        let text = String::from_utf8(bytes).map_err(|_| {
            ConfigError::new(
                ConfigErrorKind::Syntax,
                "configuration file must be valid UTF-8",
            )
        })?;
        Config::parse_str(&text)
    }
}

fn io_error(error: io::Error) -> ConfigError {
    let reason = match error.kind() {
        io::ErrorKind::NotFound => "file not found",
        io::ErrorKind::PermissionDenied => "permission denied",
        io::ErrorKind::IsADirectory => "path is a directory",
        _ => "read failed",
    };
    ConfigError::new(
        ConfigErrorKind::Io,
        format!("cannot read configuration file: {reason}"),
    )
}
