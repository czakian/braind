//! Content hashing for projection staleness (DESIGN-v1 §6): a projection
//! stores the hash of the text it embedded; assembly and reconcile compare
//! it to the live text. One definition, so the two sides can never drift.

use sha2::{Digest, Sha256};

/// Lowercase hex SHA-256 of the text.
pub fn content_hash(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    format!("{:x}", h.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_and_distinct() {
        assert_eq!(content_hash("a"), content_hash("a"));
        assert_ne!(content_hash("a"), content_hash("b"));
        assert_eq!(content_hash("").len(), 64);
    }
}
