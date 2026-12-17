//! Run correlation identifiers.
//!
//! A run ID correlates the log lines and report of one invocation. It is
//! random, so it cannot encode a user name, host name, address, or path.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::time::{SystemTime, UNIX_EPOCH};

/// Creates a new run ID of the form `run-` followed by 16 lowercase hex digits.
///
/// Randomness comes from the standard library's per-instance hash keys, mixed
/// with the wall clock and process ID. No personal data is used.
pub fn new_run_id() -> String {
    let mut hasher = RandomState::new().build_hasher();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    hasher.write_u128(nanos);
    hasher.write_u32(std::process::id());
    format!("run-{:016x}", hasher.finish())
}

/// Returns true when `id` has the shape produced by [`new_run_id`].
pub fn is_valid_run_id(id: &str) -> bool {
    id.strip_prefix("run-").is_some_and(|hex| {
        hex.len() == 16
            && hex
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_ids_have_the_documented_shape() {
        let id = new_run_id();
        assert!(is_valid_run_id(&id), "bad id {id}");
    }

    #[test]
    fn consecutive_ids_differ() {
        let ids: std::collections::BTreeSet<String> = (0..64).map(|_| new_run_id()).collect();
        assert_eq!(ids.len(), 64);
    }

    #[test]
    fn validator_rejects_other_shapes() {
        assert!(!is_valid_run_id("run-XYZ"));
        assert!(!is_valid_run_id("abc-0123456789abcdef"));
        assert!(!is_valid_run_id("run-0123456789abcde"));
    }
}
