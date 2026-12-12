//! Contiguity of a single sorted per-source run. Identity, sent evidence
//! and the authority to skip slots are checked by the caller.

pub(super) trait Skips {
    fn contains_slot(&self, seq: i64) -> bool;
}

/// A replay leaves the cursor fixed. For a new sequence either return
/// its position or the first missing slot that was owed to the agent.
pub(super) fn advance(skip: &impl Skips, last: i64, seq: i64) -> Result<i64, i64> {
    if seq <= last {
        return Ok(last);
    }
    // Both increments are strictly below seq, even at i64::MAX.
    let mut expected = last + 1;
    while expected < seq {
        if !skip.contains_slot(expected) {
            return Err(expected);
        }
        expected += 1;
    }
    Ok(seq)
}
