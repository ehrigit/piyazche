//! Typed, strict access to one table of the parsed document.
//!
//! Every accessor removes the key it reads. [`Section::finish`] then rejects
//! whatever is left, so unknown keys and tables are always errors.

use crate::error::{ConfigError, ConfigErrorKind};
use crate::toml_subset::{Item, Table, Value};

/// Inclusive integer bounds for a schema field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bounds {
    pub(crate) min: i64,
    pub(crate) max: i64,
}

impl Bounds {
    pub(crate) const fn new(min: i64, max: i64) -> Self {
        Self { min, max }
    }

    pub(crate) const fn contains(self, value: i64) -> bool {
        value >= self.min && value <= self.max
    }
}

pub(crate) struct Section {
    path: String,
    table: Table,
}

impl Section {
    /// The document root. Keys here have no prefix.
    pub(crate) fn root(table: Table) -> Self {
        Self {
            path: String::new(),
            table,
        }
    }

    /// An absent section, used to apply defaults uniformly.
    pub(crate) fn empty(path: &str) -> Self {
        Self {
            path: path.to_string(),
            table: Table::default(),
        }
    }

    pub(crate) fn with_path(path: String, table: Table) -> Self {
        Self { path, table }
    }

    /// Dotted path of a key inside this section, for error messages.
    pub(crate) fn key_path(&self, key: &str) -> String {
        if self.path.is_empty() {
            key.to_string()
        } else {
            format!("{}.{key}", self.path)
        }
    }

    /// Removes and returns a raw item.
    pub(crate) fn take_item(&mut self, key: &str) -> Option<Item> {
        self.table.entries.remove(key)
    }

    fn invalid(&self, key: &str, expected: &str, line: Option<usize>) -> ConfigError {
        let mut error = ConfigError::new(
            ConfigErrorKind::InvalidValue,
            format!("invalid value: expected {expected}"),
        )
        .for_key(self.key_path(key));
        if let Some(line) = line {
            error = error.at_line(line);
        }
        error
    }

    fn missing(&self, key: &str) -> ConfigError {
        ConfigError::new(ConfigErrorKind::MissingField, "required field is missing")
            .for_key(self.key_path(key))
    }

    /// Returns a nested table, if present. A non-table value is an error.
    pub(crate) fn section(&mut self, key: &str) -> Result<Option<Section>, ConfigError> {
        match self.take_item(key) {
            None => Ok(None),
            Some(Item::Table(table)) => Ok(Some(Section::with_path(self.key_path(key), table))),
            Some(Item::Value { line, .. }) => Err(self.invalid(key, "a table", Some(line))),
            Some(Item::TableArray { line, .. }) => {
                Err(self.invalid(key, "a single table, not an array of tables", Some(line)))
            }
        }
    }

    /// Returns the elements of an array of tables. Absent means empty.
    pub(crate) fn array(&mut self, key: &str) -> Result<Vec<Section>, ConfigError> {
        match self.take_item(key) {
            None => Ok(Vec::new()),
            Some(Item::TableArray { tables, .. }) => Ok(tables
                .into_iter()
                .enumerate()
                .map(|(index, table)| {
                    Section::with_path(format!("{}[{}]", self.key_path(key), index + 1), table)
                })
                .collect()),
            // A single `[name]` where an array was expected is rejected rather
            // than silently accepted.
            Some(Item::Table(table)) => Err(ConfigError::new(
                ConfigErrorKind::InvalidValue,
                "invalid value: expected an array of tables written as [[name]]",
            )
            .for_key(self.key_path(key))
            .at_line(table.line)),
            Some(Item::Value { line, .. }) => {
                Err(self.invalid(key, "an array of tables written as [[name]]", Some(line)))
            }
        }
    }

    fn take_value(&mut self, key: &str) -> Result<Option<(Value, usize)>, ConfigError> {
        match self.take_item(key) {
            None => Ok(None),
            Some(Item::Value { value, line }) => Ok(Some((value, line))),
            Some(Item::Table(t)) => Err(self.invalid(key, "a value", Some(t.line))),
            Some(Item::TableArray { line, .. }) => Err(self.invalid(key, "a value", Some(line))),
        }
    }

    /// Required non-empty string.
    pub(crate) fn required_text(&mut self, key: &str) -> Result<String, ConfigError> {
        self.text(key)?.ok_or_else(|| self.missing(key))
    }

    /// Optional string.
    pub(crate) fn text(&mut self, key: &str) -> Result<Option<String>, ConfigError> {
        match self.take_value(key)? {
            None => Ok(None),
            Some((Value::Str(s), _)) => Ok(Some(s)),
            Some((_, line)) => Err(self.invalid(key, "a string", Some(line))),
        }
    }

    /// Optional array of strings. Absent means `None`.
    pub(crate) fn text_list(&mut self, key: &str) -> Result<Option<Vec<String>>, ConfigError> {
        match self.take_value(key)? {
            None => Ok(None),
            Some((Value::StrList(items), _)) => Ok(Some(items)),
            Some((_, line)) => Err(self.invalid(key, "an array of strings", Some(line))),
        }
    }

    /// Optional boolean.
    pub(crate) fn flag(&mut self, key: &str) -> Result<Option<bool>, ConfigError> {
        match self.take_value(key)? {
            None => Ok(None),
            Some((Value::Bool(b), _)) => Ok(Some(b)),
            Some((_, line)) => Err(self.invalid(key, "true or false", Some(line))),
        }
    }

    /// Optional integer within `bounds`.
    pub(crate) fn ranged<T: TryFrom<i64>>(
        &mut self,
        key: &str,
        bounds: Bounds,
    ) -> Result<Option<T>, ConfigError> {
        match self.take_value(key)? {
            None => Ok(None),
            Some((Value::Int(v), line)) => {
                if !bounds.contains(v) {
                    return Err(self.invalid(
                        key,
                        &format!("an integer from {} to {}", bounds.min, bounds.max),
                        Some(line),
                    ));
                }
                T::try_from(v)
                    .map(Some)
                    .map_err(|_| self.invalid(key, "an integer in range", Some(line)))
            }
            Some((_, line)) => Err(self.invalid(
                key,
                &format!("an integer from {} to {}", bounds.min, bounds.max),
                Some(line),
            )),
        }
    }

    /// Optional value that must be one of `options`.
    pub(crate) fn choice<T: Copy>(
        &mut self,
        key: &str,
        options: &[(&str, T)],
    ) -> Result<Option<T>, ConfigError> {
        match self.take_value(key)? {
            None => Ok(None),
            Some((Value::Str(s), line)) => options
                .iter()
                .find(|(name, _)| *name == s)
                .map(|(_, value)| Some(*value))
                .ok_or_else(|| {
                    let names: Vec<&str> = options.iter().map(|(n, _)| *n).collect();
                    self.invalid(key, &format!("one of {}", names.join(", ")), Some(line))
                }),
            Some((_, line)) => {
                let names: Vec<&str> = options.iter().map(|(n, _)| *n).collect();
                Err(self.invalid(key, &format!("one of {}", names.join(", ")), Some(line)))
            }
        }
    }

    /// Rejects any key or table that was not consumed.
    pub(crate) fn finish(self) -> Result<(), ConfigError> {
        let Section { path, table } = self;
        match table.entries.into_iter().next() {
            None => Ok(()),
            Some((key, item)) => {
                let line = match item {
                    Item::Value { line, .. } | Item::TableArray { line, .. } => line,
                    Item::Table(t) => t.line,
                };
                let (location, key_path) = if path.is_empty() {
                    (String::new(), key.clone())
                } else {
                    (format!(" in `{path}`"), format!("{path}.{key}"))
                };
                Err(ConfigError::new(
                    ConfigErrorKind::UnknownField,
                    format!("unknown field{location}"),
                )
                .for_key(key_path)
                .at_line(line))
            }
        }
    }
}
