//! A minimal JSON value and writer.
//!
//! The workspace has no serialization dependency, so this module provides the
//! small subset needed for reports and log lines. Output is always valid JSON:
//! control characters are escaped, and object keys keep insertion order.

use std::fmt::Write as _;

/// A JSON value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    /// Builds an object from `(key, value)` pairs.
    pub fn object<I, K>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, Json)>,
        K: Into<String>,
    {
        Json::Object(pairs.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    /// Serializes to compact JSON.
    pub fn render(&self) -> String {
        let mut out = String::new();
        self.write_to(&mut out);
        out
    }

    fn write_to(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(true) => out.push_str("true"),
            Json::Bool(false) => out.push_str("false"),
            Json::Int(v) => {
                let _ = write!(out, "{v}");
            }
            Json::Str(s) => write_string(out, s),
            Json::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    item.write_to(out);
                }
                out.push(']');
            }
            Json::Object(pairs) => {
                out.push('{');
                for (index, (key, value)) in pairs.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    write_string(out, key);
                    out.push(':');
                    value.write_to(out);
                }
                out.push('}');
            }
        }
    }
}

/// Appends a JSON string literal with RFC 8259 escaping.
pub fn write_string(out: &mut String, value: &str) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_quotes_backslashes_and_controls() {
        let value = Json::Str("a\"b\\c\nd\te\u{1}f\u{7f}".into());
        assert_eq!(value.render(), "\"a\\\"b\\\\c\\nd\\te\\u0001f\\u007f\"");
    }

    #[test]
    fn keeps_non_ascii_text_as_utf8() {
        assert_eq!(Json::Str("é→".into()).render(), "\"é→\"");
    }

    #[test]
    fn renders_nested_structures_in_insertion_order() {
        let value = Json::object([
            ("z", Json::Int(1)),
            ("a", Json::Array(vec![Json::Bool(true), Json::Null])),
            ("m", Json::object([("k", Json::Str("v".into()))])),
        ]);
        assert_eq!(value.render(), r#"{"z":1,"a":[true,null],"m":{"k":"v"}}"#);
    }

    #[test]
    fn negative_integers_render_plainly() {
        assert_eq!(Json::Int(-42).render(), "-42");
    }
}
