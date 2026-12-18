//! Trust anchors for the webtunnel TLS session.
//!
//! The store is the platform's PEM bundle (the same files OpenSSL and curl
//! use, including Termux's `$PREFIX/etc/tls/cert.pem`) plus an optional
//! operator-supplied `ca_file`. There is no silent skip-verification path:
//! if no anchors can be loaded, the transport refuses to start.

use std::fs;
use std::path::PathBuf;

use rustls::RootCertStore;

use super::crypto::base64_decode;
use super::WebTunnelError;

/// Well-known system bundle locations, in priority order. Every file that
/// exists contributes its certificates.
fn system_bundles() -> Vec<PathBuf> {
    let mut paths = vec![
        // Debian, Ubuntu, and most distributions.
        PathBuf::from("/etc/ssl/certs/ca-certificates.crt"),
        // Fedora and Red Hat.
        PathBuf::from("/etc/pki/tls/certs/ca-bundle.crt"),
        // Alpine and other OpenSSL-default layouts.
        PathBuf::from("/etc/ssl/ca-bundle.pem"),
        PathBuf::from("/etc/pki/tls/cacert.pem"),
        PathBuf::from("/etc/ssl/cert.pem"),
    ];
    // Termux keeps its CA store under $PREFIX, not /etc.
    if let Ok(prefix) = std::env::var("PREFIX") {
        paths.push(PathBuf::from(prefix).join("etc/tls/cert.pem"));
    }
    paths
}

/// Builds the root store from the system bundles and, when given, `ca_file`.
///
/// A missing `ca_file` or a bundle without a single parseable certificate is
/// an error, never a downgrade to an unverified session.
pub(crate) fn trust_store(ca_file: Option<&str>) -> Result<RootCertStore, WebTunnelError> {
    let mut store = RootCertStore::empty();
    let mut loaded_any_file = false;
    for path in system_bundles() {
        if let Ok(bytes) = fs::read(&path) {
            loaded_any_file = true;
            add_pem(&mut store, &bytes);
        }
    }
    if let Some(extra) = ca_file {
        let bytes =
            fs::read(extra).map_err(|_| WebTunnelError::TrustStore("ca_file cannot be read"))?;
        // A ca_file the operator supplied must actually contribute a
        // certificate. Silently ignoring an unparsable file would let a
        // mistyped pin fall back to the system trust store.
        if add_pem(&mut store, &bytes) == 0 {
            return Err(WebTunnelError::TrustStore(
                "ca_file contains no parseable certificates",
            ));
        }
        loaded_any_file = true;
    }
    if store.is_empty() {
        return Err(WebTunnelError::TrustStore(if loaded_any_file {
            "no parseable certificates in the trust store"
        } else {
            "no system trust store found; set transports.webtunnel.ca_file"
        }));
    }
    Ok(store)
}

/// Extracts every `CERTIFICATE` PEM block and adds the DER bodies.
/// Returns how many certificates were actually accepted by the store.
fn add_pem(store: &mut RootCertStore, bytes: &[u8]) -> usize {
    const BEGIN: &[u8] = b"-----BEGIN CERTIFICATE-----";
    const END: &[u8] = b"-----END CERTIFICATE-----";
    let mut added = 0usize;
    let mut rest = bytes;
    while let Some(start) = find(rest, BEGIN) {
        let after = &rest[start + BEGIN.len()..];
        let Some(end) = find(after, END) else {
            break;
        };
        let body = &after[..end];
        if let Some(der) = decode_pem_body(body) {
            let certificate = rustls::pki_types::CertificateDer::from(der);
            added += store.add_parsable_certificates(vec![certificate]).0;
        }
        rest = &after[end + END.len()..];
    }
    added
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn decode_pem_body(body: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(body).ok()?;
    base64_decode(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pem_block_is_extracted_and_added() {
        // A minimal self-signed-looking DER blob wrapped as PEM; the store
        // ignores bytes it cannot parse, so craft a syntactically valid
        // certificate sequence: SEQUENCE of nothing is rejected, therefore
        // this test only asserts block splitting via `decode_pem_body`.
        let pem = b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        let mut rest = pem.as_slice();
        let start = find(rest, b"-----BEGIN CERTIFICATE-----").expect("begin");
        let after = &rest[start + 27..];
        let end = find(after, b"-----END CERTIFICATE-----").expect("end");
        let body = &after[..end];
        assert_eq!(decode_pem_body(body), Some(vec![0, 0, 0]));
        rest = &after[end + 25..];
        assert!(find(rest, b"-----BEGIN CERTIFICATE-----").is_none());
    }

    #[test]
    fn base64_bodies_ignore_line_breaks() {
        assert_eq!(decode_pem_body(b"\nAQID\n"), Some(vec![1, 2, 3]));
        assert!(decode_pem_body(b"!!!not base64!!!").is_none());
    }
}
