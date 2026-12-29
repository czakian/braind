//! Pure deterministic prefix-count kernel over boolean slices.
//!
//! Fold-playbook demo (item D): an explicit-index accumulation loop in the
//! proven Charon/Aeneas idiom (no iterators or closures). `count_true`
//! returns the number of `true` entries in `haystack`.
//!
//! Overflow: `acc <= i < hlen <= usize::MAX` is maintained, so `acc + 1`
//! and `i + 1` cannot overflow (`i + 1 <= hlen <= usize::MAX`).

/// Counts the `true` entries in `haystack`.
pub fn count_true(haystack: &[bool]) -> usize {
    let hlen = haystack.len();
    let mut i: usize = 0;
    let mut acc: usize = 0;
    while i < hlen {
        if haystack[i] {
            acc += 1;
        }
        i += 1;
    }
    acc
}
