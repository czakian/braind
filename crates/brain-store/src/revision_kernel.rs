//! Publication decisions shared with the extracted verification crate.
//! Record revisions are signed. Lance commits are unsigned, with zero
//! reserved for backends that cannot report their commit version.

pub fn next_revision(highest: i64) -> Option<i64> {
    if highest < 0 || highest == i64::MAX {
        return None;
    }
    Some(highest + 1)
}

pub fn contiguous_commit(previous: u64, current: u64) -> bool {
    if previous == 0 || previous >= current {
        return false;
    }
    current - previous == 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_boundaries_match_widened_arithmetic() {
        for n in [i64::MIN, -1, 0, 1, i64::MAX - 1, i64::MAX] {
            let successor = i128::from(n) + 1;
            assert_eq!(
                next_revision(n),
                i64::try_from(successor).ok().filter(|v| *v > 0)
            );
        }
        let limits = [0, 1, 2, 3, u64::MAX - 1, u64::MAX];
        for a in limits {
            for b in limits {
                assert_eq!(
                    contiguous_commit(a, b),
                    a != 0 && u128::from(a) + 1 == u128::from(b)
                );
            }
        }
    }
}
