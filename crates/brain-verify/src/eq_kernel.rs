//! Pure deterministic byte-slice equality kernel.
//!
//! Baseline-compare primitive (item E): the spec-baseline checker compares
//! frozen definition bodies byte-for-byte, and the comparison itself is
//! verified rather than trusted. Early `return` on the first mismatch keeps
//! the extracted model a single loop with `done` exits.
//!
//! Overflow: `i < a.len() <= usize::MAX` is maintained, so `i + 1` cannot
//! overflow.

/// Returns `true` iff `a` and `b` have equal length and agree on every byte.
pub fn bytes_equal(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i: usize = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}
