//! Centralized redaction.
//!
//! Every value that leaves the process as a log field, report field, or free
//! text is passed through this module. Redaction is conservative: when in
//! doubt, a value is replaced, because a false positive only hides a value
//! while a false negative leaks a credential.
//!
//! Covered: passwords, tokens, secrets, credentials, private keys (PEM
//! blocks), cookies, `Authorization` / proxy-authentication headers, URL
//! userinfo, transport bridge lines, and host or IP addresses.

/// Placeholder that replaces a redacted value.
pub const REDACTED: &str = "[REDACTED]";

/// Placeholder for a whole PEM private-key block.
pub const REDACTED_KEY_BLOCK: &str = "[REDACTED PRIVATE KEY BLOCK]";

/// Placeholder for a transport bridge line.
pub const REDACTED_BRIDGE_LINE: &str = "[REDACTED BRIDGE LINE]";

/// Key names matched exactly, after normalization.
const EXACT_SENSITIVE_KEYS: &[&str] = &[
    "key",
    "pass",
    "pw",
    "psk",
    "auth",
    "host",
    "hostname",
    "address",
    "addr",
    "ip",
    "destination",
    "dest",
    "target",
    "peer",
    "remote",
    "endpoint",
];

/// Substrings that mark a normalized key as sensitive.
const SENSITIVE_KEY_PARTS: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "credential",
    "privatekey",
    "apikey",
    "sessionkey",
    "authorization",
    "proxyauth",
    "cookie",
    "bridge",
    "ipaddress",
];

/// Lowercase transport bridge-line introducers.
const BRIDGE_PREFIXES: &[&str] = &["webtunnel ", "snowflake ", "obfs4 ", "bridge "];

fn normalize_key(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Returns true when a field or key name indicates secret or private data.
pub fn is_sensitive_key(key: &str) -> bool {
    let normalized = normalize_key(key);
    if normalized.is_empty() {
        return false;
    }
    EXACT_SENSITIVE_KEYS.contains(&normalized.as_str())
        || SENSITIVE_KEY_PARTS
            .iter()
            .any(|part| normalized.contains(part))
}

/// Redacts a structured field: sensitive keys lose their whole value, and
/// other values are scanned for embedded secrets.
pub fn redact_field(key: &str, value: &str) -> String {
    if is_sensitive_key(key) {
        REDACTED.to_string()
    } else {
        redact_text(value)
    }
}

/// Redacts free text line by line.
pub fn redact_text(text: &str) -> String {
    if text.contains("-----BEGIN") {
        return REDACTED_KEY_BLOCK.to_string();
    }
    text.split('\n')
        .map(redact_line)
        .collect::<Vec<_>>()
        .join("\n")
}

fn redact_line(line: &str) -> String {
    let trimmed = line.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    if BRIDGE_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        let indent = &line[..line.len() - trimmed.len()];
        let keyword = trimmed.split(' ').next().unwrap_or_default();
        return format!("{indent}{keyword} {REDACTED_BRIDGE_LINE}");
    }

    let mut out: Vec<String> = Vec::new();
    let mut redact_next = false;
    let mut redact_rest = false;

    for token in line.split(' ') {
        if redact_rest || redact_next {
            redact_next = false;
            if !token.is_empty() {
                out.push(REDACTED.to_string());
            } else {
                out.push(String::new());
            }
            continue;
        }

        if token.eq_ignore_ascii_case("bearer") {
            out.push(token.to_string());
            redact_next = true;
            continue;
        }

        if let Some(name) = token.strip_suffix(':') {
            if is_sensitive_key(name) {
                out.push(token.to_string());
                redact_rest = true;
                continue;
            }
        }

        if let Some((key, _)) = token.split_once('=') {
            let key = key.trim_start_matches(['"', '\'', '(', '[', '{']);
            if is_sensitive_key(key) {
                let prefix_len =
                    token.len() - token.trim_start_matches(['"', '\'', '(', '[', '{']).len();
                let prefix = &token[..prefix_len];
                out.push(format!("{prefix}{key}={REDACTED}"));
                continue;
            }
        }

        out.push(redact_url_userinfo(token));
    }

    out.join(" ")
}

/// Replaces `user:password@` in `scheme://user:password@host` URLs.
fn redact_url_userinfo(token: &str) -> String {
    let scheme_end = match token.find("://") {
        Some(index) => index,
        None => return token.to_string(),
    };
    let after = scheme_end + 3;
    let rest = &token[after..];
    let authority_end = rest.find('/').unwrap_or(rest.len());
    match rest[..authority_end].rfind('@') {
        Some(at) => format!("{}{REDACTED}{}", &token[..after], &rest[at..]),
        None => token.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_key_names_are_detected() {
        for key in [
            "password",
            "DB_PASSWORD",
            "api-key",
            "apiKey",
            "access_token",
            "client_secret",
            "private_key",
            "proxy_auth",
            "Proxy-Authorization",
            "session_cookie",
            "bridge_line",
            "credentials",
            "host",
            "ip_address",
            "auth",
            "destination",
            "Peer",
            "target",
            "remote",
            "endpoint",
        ] {
            assert!(is_sensitive_key(key), "{key} should be sensitive");
        }
        for key in [
            "level",
            "format",
            "config_version",
            "run_id",
            "event",
            "max_events",
            "id",
            "reason",
            "bytes_up",
            "strategy",
        ] {
            assert!(!is_sensitive_key(key), "{key} should not be sensitive");
        }
    }

    #[test]
    fn sensitive_fields_lose_their_value() {
        assert_eq!(redact_field("password", "hunter2"), REDACTED);
        assert_eq!(redact_field("bridge_line", "webtunnel x"), REDACTED);
        assert_eq!(redact_field("level", "info"), "info");
    }

    #[test]
    fn key_value_pairs_inside_text_are_redacted() {
        assert_eq!(redact_text("password=hunter2"), "password=[REDACTED]");
        assert_eq!(
            redact_text("connect token=abc123 ok"),
            "connect token=[REDACTED] ok"
        );
        assert_eq!(redact_text("level=debug"), "level=debug");
        assert_eq!(redact_text("(secret=x)"), "(secret=[REDACTED]");
    }

    #[test]
    fn header_style_values_redact_the_remainder_of_the_line() {
        assert_eq!(
            redact_text("Proxy-Authorization: Basic dXNlcjpwYXNz"),
            "Proxy-Authorization: [REDACTED] [REDACTED]"
        );
        assert_eq!(
            redact_text("token: abc def"),
            "token: [REDACTED] [REDACTED]"
        );
        assert_eq!(redact_text("Bearer abc.def"), "Bearer [REDACTED]");
    }

    #[test]
    fn url_userinfo_is_removed_but_host_path_is_kept() {
        assert_eq!(
            redact_text("GET https://alice:s3cret@proxy.example:8080/path"),
            "GET https://[REDACTED]@proxy.example:8080/path"
        );
        assert_eq!(
            redact_text("see https://example.org/a@b"),
            "see https://example.org/a@b"
        );
    }

    #[test]
    fn pem_private_keys_are_replaced_entirely() {
        let pem = "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkq\n-----END PRIVATE KEY-----";
        assert_eq!(redact_text(pem), REDACTED_KEY_BLOCK);
        assert!(!redact_text(pem).contains("MIIE"));
    }

    #[test]
    fn bridge_lines_are_replaced_and_indentation_kept() {
        let line = "webtunnel 192.0.2.7:443 0123456789ABCDEF url=https://bridge.example/x";
        assert_eq!(
            redact_text(line),
            format!("webtunnel {REDACTED_BRIDGE_LINE}")
        );
        assert_eq!(
            redact_text("  obfs4 192.0.2.1:9001 cert=abc"),
            format!("  obfs4 {REDACTED_BRIDGE_LINE}")
        );
        assert_eq!(
            redact_text("the webtunnel transport starts"),
            "the webtunnel transport starts"
        );
    }

    #[test]
    fn ordinary_text_is_unchanged() {
        let text = "configuration valid: piyazche.toml (config_version 1)";
        assert_eq!(redact_text(text), text);
    }

    #[test]
    fn multi_line_text_is_redacted_per_line() {
        assert_eq!(
            redact_text("ok\npassword=x\nfine"),
            "ok\npassword=[REDACTED]\nfine"
        );
    }

    #[test]
    fn redaction_is_idempotent() {
        let once = redact_text("token=abc https://u:p@h/x webtunnel a b");
        assert_eq!(redact_text(&once), once);
    }
}
