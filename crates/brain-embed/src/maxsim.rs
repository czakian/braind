//! ColBERT late interaction. Keep the iteration order explicit so it can
//! be checked separately from the vectorized floating-point operations.

pub(super) trait Scores {
    type Value;
    fn initial_sum() -> Self::Value;
    fn zero() -> Self::Value;
    fn dot(&self, query: usize, doc: usize) -> Self::Value;
    fn maximum(a: Self::Value, b: Self::Value) -> Self::Value;
    fn add(a: Self::Value, b: Self::Value) -> Self::Value;
}

/// Each query token gets its own best document match, floored at zero.
#[inline]
pub(super) fn score<S: Scores>(s: &S, q: usize, d: usize) -> S::Value {
    let mut sum = S::initial_sum();
    let mut i = 0;
    while i < q {
        let mut best = S::zero();
        let mut j = 0;
        while j < d {
            best = S::maximum(best, s.dot(i, j));
            j += 1;
        }
        sum = S::add(sum, best);
        i += 1;
    }
    sum
}
