//! A strict parser for the TOML subset used by piyazche configuration.
//!
//! Supported: comments, bare keys, `[table]` and `[[array.of.tables]]`
//! headers, basic and literal strings, decimal integers (with `_` digit
//! separators), booleans, and single-line arrays of strings.
//!
//! Rejected with an explicit message: dotted keys, quoted keys, inline tables,
//! arrays of non-strings, multi-line arrays, floating-point numbers, dates,
//! multi-line strings, and any other value form. Duplicate keys and duplicate
//! table definitions are errors.
//!
//! The parser never echoes value text in its error messages.

use std::collections::BTreeMap;

use crate::error::{ConfigError, ConfigErrorKind};

/// Values supported by the schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Value {
    Str(String),
    Int(i64),
    Bool(bool),
    /// A single-line array of strings (`["a", 'b']`).
    StrList(Vec<String>),
}

/// A node in the parsed document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Item {
    Value { value: Value, line: usize },
    Table(Table),
    TableArray { tables: Vec<Table>, line: usize },
}

/// A table of entries. `explicit` is false for tables that only exist
/// because a deeper header such as `[a.b]` referred to them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Table {
    pub(crate) entries: BTreeMap<String, Item>,
    pub(crate) line: usize,
    pub(crate) explicit: bool,
}

/// Upper bound on nesting depth, far above what the schema uses.
const MAX_DEPTH: usize = 8;

/// Parses a document into its root table.
pub(crate) fn parse(text: &str) -> Result<Table, ConfigError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut root = Table {
        entries: BTreeMap::new(),
        line: 0,
        explicit: true,
    };
    let mut current: Vec<String> = Vec::new();

    for (index, raw) in text.split('\n').enumerate() {
        let line_no = index + 1;
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let line = trim_ws(line);

        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        if let Some(rest) = line.strip_prefix("[[") {
            let (name, tail) = split_header(rest, "]]", line_no)?;
            let path = parse_key_path(name, line_no)?;
            ensure_only_comment(tail, line_no)?;
            push_table_array(&mut root, &path, line_no)?;
            current = path;
        } else if let Some(rest) = line.strip_prefix('[') {
            let (name, tail) = split_header(rest, "]", line_no)?;
            let path = parse_key_path(name, line_no)?;
            ensure_only_comment(tail, line_no)?;
            open_table(&mut root, &path, line_no)?;
            current = path;
        } else {
            let (key_text, value_text) = line.split_once('=').ok_or_else(|| {
                syntax(line_no, "expected a table header or a `key = value` pair")
            })?;
            let key = trim_ws(key_text);
            validate_bare_key(key, line_no)?;
            let value_src = trim_ws_start(value_text);
            let (value, consumed) = parse_value(value_src, line_no)?;
            ensure_only_comment(&value_src[consumed..], line_no)?;

            let table = navigate(&mut root, &current, line_no)?;
            if table.entries.contains_key(key) {
                return Err(ConfigError::new(
                    ConfigErrorKind::Syntax,
                    "duplicate key defined more than once",
                )
                .for_key(key)
                .at_line(line_no));
            }
            table.entries.insert(
                key.to_string(),
                Item::Value {
                    value,
                    line: line_no,
                },
            );
        }
    }

    Ok(root)
}

fn syntax(line: usize, message: &str) -> ConfigError {
    ConfigError::new(ConfigErrorKind::Syntax, message).at_line(line)
}

fn trim_ws(s: &str) -> &str {
    s.trim_matches([' ', '\t'])
}

fn trim_ws_start(s: &str) -> &str {
    s.trim_start_matches([' ', '\t'])
}

/// Splits `name]` or `name]]` from the remainder of a header line.
fn split_header<'a>(
    rest: &'a str,
    closer: &str,
    line: usize,
) -> Result<(&'a str, &'a str), ConfigError> {
    let end = rest
        .find(closer)
        .ok_or_else(|| syntax(line, "unterminated table header"))?;
    Ok((&rest[..end], &rest[end + closer.len()..]))
}

fn ensure_only_comment(rest: &str, line: usize) -> Result<(), ConfigError> {
    let rest = trim_ws(rest);
    if rest.is_empty() || rest.starts_with('#') {
        Ok(())
    } else {
        Err(syntax(line, "unexpected content after value or header"))
    }
}

fn validate_bare_key(key: &str, line: usize) -> Result<(), ConfigError> {
    if key.is_empty() {
        return Err(syntax(line, "missing key before `=`"));
    }
    if key.contains('"') || key.contains('\'') {
        return Err(syntax(line, "quoted keys are not supported"));
    }
    if key.contains('.') {
        return Err(syntax(
            line,
            "dotted keys are not supported; use a table header",
        ));
    }
    if !key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(syntax(line, "invalid character in key"));
    }
    Ok(())
}

fn parse_key_path(name: &str, line: usize) -> Result<Vec<String>, ConfigError> {
    let name = trim_ws(name);
    if name.is_empty() {
        return Err(syntax(line, "empty table name"));
    }
    let path: Vec<String> = name
        .split('.')
        .map(|segment| {
            let segment = trim_ws(segment);
            validate_bare_key(segment, line).map(|()| segment.to_string())
        })
        .collect::<Result<_, _>>()?;
    if path.len() > MAX_DEPTH {
        return Err(syntax(line, "table nesting is too deep"));
    }
    Ok(path)
}

/// Returns the table reached by one path segment, creating an implicit table
/// when the segment does not exist yet. Arrays of tables resolve to their last
/// element, which is the element the most recent header opened.
fn descend<'a>(table: &'a mut Table, key: &str, line: usize) -> Result<&'a mut Table, ConfigError> {
    let item = table.entries.entry(key.to_string()).or_insert_with(|| {
        Item::Table(Table {
            entries: BTreeMap::new(),
            line,
            explicit: false,
        })
    });
    match item {
        Item::Table(child) => Ok(child),
        Item::TableArray { tables, .. } => tables
            .last_mut()
            .ok_or_else(|| syntax(line, "empty array of tables")),
        Item::Value { .. } => Err(ConfigError::new(
            ConfigErrorKind::Syntax,
            "a value cannot also be used as a table",
        )
        .for_key(key)
        .at_line(line)),
    }
}

fn navigate<'a>(
    root: &'a mut Table,
    path: &[String],
    line: usize,
) -> Result<&'a mut Table, ConfigError> {
    let mut table = root;
    for segment in path {
        table = descend(table, segment, line)?;
    }
    Ok(table)
}

fn open_table(root: &mut Table, path: &[String], line: usize) -> Result<(), ConfigError> {
    let (last, prefix) = path
        .split_last()
        .ok_or_else(|| syntax(line, "empty table name"))?;
    let parent = navigate(root, prefix, line)?;
    match parent.entries.get_mut(last) {
        None => {
            parent.entries.insert(
                last.clone(),
                Item::Table(Table {
                    entries: BTreeMap::new(),
                    line,
                    explicit: true,
                }),
            );
            Ok(())
        }
        Some(Item::Table(table)) if !table.explicit => {
            table.explicit = true;
            table.line = line;
            Ok(())
        }
        Some(Item::Table(_)) => Err(ConfigError::new(
            ConfigErrorKind::Syntax,
            "table defined more than once",
        )
        .for_key(last.as_str())
        .at_line(line)),
        Some(_) => Err(ConfigError::new(
            ConfigErrorKind::Syntax,
            "name already used for a value or an array of tables",
        )
        .for_key(last.as_str())
        .at_line(line)),
    }
}

fn push_table_array(root: &mut Table, path: &[String], line: usize) -> Result<(), ConfigError> {
    let (last, prefix) = path
        .split_last()
        .ok_or_else(|| syntax(line, "empty table name"))?;
    let parent = navigate(root, prefix, line)?;
    let fresh = Table {
        entries: BTreeMap::new(),
        line,
        explicit: true,
    };
    match parent.entries.get_mut(last) {
        None => {
            parent.entries.insert(
                last.clone(),
                Item::TableArray {
                    tables: vec![fresh],
                    line,
                },
            );
            Ok(())
        }
        Some(Item::TableArray { tables, .. }) => {
            tables.push(fresh);
            Ok(())
        }
        Some(_) => Err(ConfigError::new(
            ConfigErrorKind::Syntax,
            "name already used for a table or a value",
        )
        .for_key(last.as_str())
        .at_line(line)),
    }
}

/// Parses one value at the start of `text`. Returns the value and the number
/// of bytes consumed.
fn parse_value(text: &str, line: usize) -> Result<(Value, usize), ConfigError> {
    match text.as_bytes().first() {
        None => Err(syntax(line, "missing value after `=`")),
        Some(b'"') => parse_basic_string(text, line),
        Some(b'\'') => parse_literal_string(text, line),
        Some(b'[') => parse_string_array(text, line),
        Some(b'{') => Err(syntax(line, "inline tables are not supported")),
        Some(_) => parse_scalar_token(text, line),
    }
}

/// Parses a single-line array of strings at the start of `text` (which
/// begins with `[`). Elements must be basic or literal strings; a trailing
/// comma is allowed. Multi-line arrays are rejected: the parser is
/// line-oriented, so an unterminated array here means the closing bracket
/// is not on this line.
fn parse_string_array(text: &str, line: usize) -> Result<(Value, usize), ConfigError> {
    let mut rest = &text[1..];
    let mut consumed = 1usize;
    let mut items = Vec::new();
    loop {
        let trimmed = rest.trim_start_matches([' ', '\t']);
        consumed += rest.len() - trimmed.len();
        rest = trimmed;
        if rest.starts_with(']') {
            return Ok((Value::StrList(items), consumed + 1));
        }
        if rest.is_empty() {
            return Err(syntax(
                line,
                "unterminated array (arrays must fit on one line)",
            ));
        }
        if rest.starts_with('#') {
            return Err(syntax(
                line,
                "comments inside arrays are not supported (arrays must fit on one line)",
            ));
        }
        let (value, used) = match rest.as_bytes().first() {
            Some(b'"') => parse_basic_string(rest, line)?,
            Some(b'\'') => parse_literal_string(rest, line)?,
            Some(_) => {
                return Err(syntax(
                    line,
                    "arrays in configuration schema v1 hold strings only",
                ))
            }
            None => {
                return Err(syntax(
                    line,
                    "unterminated array (arrays must fit on one line)",
                ))
            }
        };
        let Value::Str(item) = value else {
            return Err(syntax(
                line,
                "arrays in configuration schema v1 hold strings only",
            ));
        };
        items.push(item);
        consumed += used;
        rest = &rest[used..];
        let trimmed = rest.trim_start_matches([' ', '\t']);
        consumed += rest.len() - trimmed.len();
        rest = trimmed;
        if let Some(after) = rest.strip_prefix(',') {
            consumed += 1;
            rest = after;
            continue;
        }
        if let Some(_after) = rest.strip_prefix(']') {
            return Ok((Value::StrList(items), consumed + 1));
        }
        if rest.starts_with('#') {
            return Err(syntax(
                line,
                "comments inside arrays are not supported (arrays must fit on one line)",
            ));
        }
        return Err(syntax(line, "expected `,` or `]` in array"));
    }
}

fn parse_basic_string(text: &str, line: usize) -> Result<(Value, usize), ConfigError> {
    if text.starts_with("\"\"\"") {
        return Err(syntax(line, "multi-line strings are not supported"));
    }
    let mut out = String::new();
    let mut chars = text[1..].char_indices();
    while let Some((index, c)) = chars.next() {
        match c {
            '"' => return Ok((Value::Str(out), 1 + index + 1)),
            '\\' => {
                let (_, escape) = chars
                    .next()
                    .ok_or_else(|| syntax(line, "unterminated string"))?;
                match escape {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'u' => out.push(read_unicode_escape(&mut chars, 4, line)?),
                    'U' => out.push(read_unicode_escape(&mut chars, 8, line)?),
                    _ => return Err(syntax(line, "unsupported escape sequence in string")),
                }
            }
            c if is_disallowed_control(c) => {
                return Err(syntax(line, "control character in string"));
            }
            c => out.push(c),
        }
    }
    Err(syntax(line, "unterminated string"))
}

fn read_unicode_escape(
    chars: &mut std::str::CharIndices<'_>,
    digits: usize,
    line: usize,
) -> Result<char, ConfigError> {
    let mut code: u32 = 0;
    for _ in 0..digits {
        let (_, c) = chars
            .next()
            .ok_or_else(|| syntax(line, "truncated unicode escape"))?;
        let value = c
            .to_digit(16)
            .ok_or_else(|| syntax(line, "invalid unicode escape"))?;
        code = code * 16 + value;
    }
    char::from_u32(code).ok_or_else(|| syntax(line, "unicode escape is not a valid character"))
}

fn parse_literal_string(text: &str, line: usize) -> Result<(Value, usize), ConfigError> {
    if text.starts_with("'''") {
        return Err(syntax(line, "multi-line strings are not supported"));
    }
    let body = &text[1..];
    for (index, c) in body.char_indices() {
        match c {
            '\'' => return Ok((Value::Str(body[..index].to_string()), 1 + index + 1)),
            c if is_disallowed_control(c) => {
                return Err(syntax(line, "control character in string"));
            }
            _ => {}
        }
    }
    Err(syntax(line, "unterminated string"))
}

fn is_disallowed_control(c: char) -> bool {
    (c < ' ' && c != '\t') || c == '\u{7f}'
}

/// Parses booleans and integers. Anything that looks like a float, date, or
/// other unsupported form is rejected with a specific message.
fn parse_scalar_token(text: &str, line: usize) -> Result<(Value, usize), ConfigError> {
    let end = text.find([' ', '\t', '#']).unwrap_or(text.len());
    let token = &text[..end];

    match token {
        "true" => return Ok((Value::Bool(true), end)),
        "false" => return Ok((Value::Bool(false), end)),
        _ => {}
    }

    if token.contains(['.', 'e', 'E', ':']) {
        return Err(syntax(
            line,
            "floating-point numbers and dates are not supported in configuration schema v1",
        ));
    }
    parse_integer(token, line).map(|value| (value, end))
}

fn parse_integer(token: &str, line: usize) -> Result<Value, ConfigError> {
    let invalid = || syntax(line, "unsupported or invalid value");
    let (negative, digits) = match token.as_bytes().first() {
        Some(b'-') => (true, &token[1..]),
        Some(b'+') => (false, &token[1..]),
        _ => (false, token),
    };
    if digits.is_empty()
        || digits.starts_with('_')
        || digits.ends_with('_')
        || digits.contains("__")
        || !digits.chars().all(|c| c.is_ascii_digit() || c == '_')
    {
        return Err(invalid());
    }
    let clean: String = digits.chars().filter(|c| *c != '_').collect();
    if clean.len() > 1 && clean.starts_with('0') {
        return Err(syntax(line, "leading zeros are not allowed in integers"));
    }
    let magnitude: i64 = clean
        .parse()
        .map_err(|_| syntax(line, "integer is out of the supported range"))?;
    Ok(Value::Int(if negative { -magnitude } else { magnitude }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root_value(doc: &str, key: &str) -> Value {
        match parse(doc).unwrap().entries.remove(key) {
            Some(Item::Value { value, .. }) => value,
            other => panic!("unexpected item for {key}: {other:?}"),
        }
    }

    fn error_message(doc: &str) -> String {
        parse(doc).unwrap_err().message().to_string()
    }

    #[test]
    fn parses_scalars() {
        assert_eq!(root_value("a = 1_000", "a"), Value::Int(1000));
        assert_eq!(root_value("a = -5", "a"), Value::Int(-5));
        assert_eq!(root_value("a = +7", "a"), Value::Int(7));
        assert_eq!(root_value("a = 0", "a"), Value::Int(0));
        assert_eq!(root_value("a = true", "a"), Value::Bool(true));
        assert_eq!(root_value("a = false # note", "a"), Value::Bool(false));
        assert_eq!(root_value("a = \"x\" # note", "a"), Value::Str("x".into()));
    }

    #[test]
    fn parses_string_arrays() {
        assert_eq!(
            root_value("a = []", "a"),
            Value::StrList(Vec::new()),
            "empty array"
        );
        assert_eq!(
            root_value(r#"a = ["one", 'two']"#, "a"),
            Value::StrList(vec!["one".into(), "two".into()]),
            "mixed basic and literal strings"
        );
        assert_eq!(
            root_value(r#"a = [ "spaced" , "out" , ]"#, "a"),
            Value::StrList(vec!["spaced".into(), "out".into()]),
            "whitespace and a trailing comma"
        );
        assert_eq!(
            root_value(r#"a = ["x"] # note"#, "a"),
            Value::StrList(vec!["x".into()]),
            "a comment may follow the array"
        );
        for doc in [
            "a = [1, 2]",
            "a = [true]",
            "a = [[\"nested\"]]",
            "a = [\"unterminated\"",
            "a = [\"x\" \"y\"]",
            "a = [\"x\", # comment\n]",
        ] {
            assert!(parse(doc).is_err(), "must be rejected: {doc}");
        }
    }

    #[test]
    fn parses_string_escapes_and_literal_strings() {
        assert_eq!(
            root_value(r#"a = "tab\there \"quoted\" \\ \u00e9""#, "a"),
            Value::Str("tab\there \"quoted\" \\ é".into())
        );
        assert_eq!(
            root_value(r"a = 'C:\raw'", "a"),
            Value::Str(r"C:\raw".into())
        );
        assert_eq!(root_value("a = \"héllo\"", "a"), Value::Str("héllo".into()));
    }

    #[test]
    fn parses_tables_and_arrays_of_tables() {
        let doc = "x = 1\n[t.u]\ny = true\n[[list]]\nid = \"a\"\n[[list]]\nid = \"b\"\n";
        let mut root = parse(doc).unwrap();
        assert!(matches!(root.entries.get("x"), Some(Item::Value { .. })));
        let t = match root.entries.remove("t") {
            Some(Item::Table(t)) => t,
            other => panic!("table t missing: {other:?}"),
        };
        assert!(matches!(t.entries.get("u"), Some(Item::Table(_))));
        let tables = match root.entries.remove("list") {
            Some(Item::TableArray { tables, .. }) => tables,
            other => panic!("array list missing: {other:?}"),
        };
        assert_eq!(tables.len(), 2);
        assert_eq!(tables[1].line, 6);
    }

    #[test]
    fn rejects_unsupported_constructs_with_specific_messages() {
        assert!(error_message("a.b = 1").contains("dotted keys"));
        assert!(error_message("\"a\" = 1").contains("quoted keys"));
        assert!(error_message("a = [1, 2]").contains("arrays"));
        assert!(error_message("a = { b = 1 }").contains("inline tables"));
        assert!(error_message("a = 1.5").contains("floating-point"));
        assert!(error_message("a = 1e3").contains("floating-point"));
        assert!(error_message("a = 1979-05-27").contains("unsupported or invalid"));
        assert!(error_message("a = \"\"\"x\"\"\"").contains("multi-line"));
        assert!(error_message("a = 'x").contains("unterminated"));
        assert!(error_message("a = \"x").contains("unterminated"));
        assert!(error_message("a = \"\\q\"").contains("escape"));
        assert!(error_message("a = 01").contains("leading zeros"));
        assert!(error_message("a = 1__0").contains("unsupported or invalid"));
        assert!(error_message("a = 99999999999999999999").contains("out of the supported range"));
        assert!(error_message("a =").contains("missing value"));
        assert!(error_message("a = 1 2").contains("unexpected content"));
        assert!(error_message("just words").contains("expected a table header"));
        assert!(error_message("[]").contains("empty table name"));
    }

    #[test]
    fn rejects_control_characters_inside_strings() {
        assert!(error_message("a = \"x\u{1}y\"").contains("control character"));
    }

    #[test]
    fn rejects_duplicate_keys_and_tables() {
        assert!(error_message("a = 1\na = 2").contains("duplicate key"));
        assert!(error_message("[t]\n[t]").contains("defined more than once"));
        assert!(error_message("[t]\nx = 1\n[t.x]").contains("already used"));
        assert!(error_message("t = 1\n[t]").contains("already used"));
        assert!(error_message("[[a]]\n[a]").contains("already used"));
    }

    #[test]
    fn implicit_parent_tables_may_be_defined_later() {
        let doc = "[a.b]\nx = 1\n[a]\ny = 2\n";
        let mut root = parse(doc).unwrap();
        let a = match root.entries.remove("a") {
            Some(Item::Table(a)) => a,
            other => panic!("table a missing: {other:?}"),
        };
        assert!(a.explicit);
        assert!(a.entries.contains_key("b"));
        assert!(a.entries.contains_key("y"));
    }

    #[test]
    fn tolerates_crlf_bom_and_comments() {
        let doc = "\u{feff}# header\r\na = 1 # trailing\r\n\r\n[t] # table\r\nb = \"x\"\r\n";
        let root = parse(doc).unwrap();
        assert!(root.entries.contains_key("a"));
        assert!(root.entries.contains_key("t"));
    }

    #[test]
    fn error_messages_never_contain_values() {
        let secret = "hunter2-SECRET-VALUE";
        for doc in [
            format!("a = \"{secret}\" extra"),
            format!("a = {secret}x.5"),
            format!("a = \"{secret}\\q\""),
        ] {
            if let Err(err) = parse(&doc) {
                assert!(!err.to_string().contains(secret), "leaked: {err}");
            }
        }
    }
}
