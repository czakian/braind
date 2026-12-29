//! Pure kernel-integrity byte scanner.
//!
//! Detects kernel-bypass tokens in captured Lean/Lake sources before the
//! replay build runs. A source-local `set_option debug.skipKernelTC` (or an
//! unchecked-declaration API) yields a clean `#print axioms` report, so the
//! axiom gate alone cannot see it: this scan is the textual defense layer.
//!
//! Kept free of external crate imports and written with explicit nested `if`
//! branches (avoiding `&&` Prop-tuple quirks in Charon/Aeneas).
//!
//! Specification (proved in `verification/ScanVerify.lean`):
//! `contains_token(h, n)` returns true iff `n` occurs in `h` as a contiguous
//! subsequence: there exists `i` with `i + n.len() <= h.len()` and
//! `h[i + j] == n[j]` for every `j < n.len()`. An empty needle matches
//! everything (vacuous occurrence at index 0); a needle longer than the
//! haystack never matches. Matching is exact bytes (case-sensitive, no
//! normalization): normalization would itself need a soundness proof.

pub fn contains_token(haystack: &[u8], needle: &[u8]) -> bool {
    let hlen = haystack.len();
    let nlen = needle.len();
    if nlen == 0 {
        return true;
    }
    if nlen > hlen {
        return false;
    }
    // From here: 1 <= nlen <= hlen, so `hlen - nlen` cannot underflow and
    // every `i + j` below satisfies `i + j < hlen` (no overflow: `hlen - 1
    // < usize::MAX`, and `i + 1 <= hlen - nlen + 1 <= hlen`).
    let last = hlen - nlen;
    let mut i: usize = 0;
    while i <= last {
        let mut j: usize = 0;
        let mut matches = true;
        while j < nlen {
            if haystack[i + j] != needle[j] {
                matches = false;
            }
            j += 1;
        }
        if matches {
            return true;
        }
        i += 1;
    }
    false
}
