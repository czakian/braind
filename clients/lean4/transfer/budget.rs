/// Can this next step fit, given what was already spent?
pub fn fits(capacity: u32, spent: u32, next: u32) -> bool {
    if spent > capacity {
        false
    } else {
        next <= capacity - spent
    }
}

#[cfg(test)]
mod tests {
    use super::fits;

    #[test]
    fn compare_against_widened_sum() {
        for cap in [0, 1, 5, u32::MAX] {
            for spent in [0, 1, 4, 5, 6, u32::MAX] {
                for next in [0, 1, 2, 5, u32::MAX] {
                    let expected = u64::from(spent) + u64::from(next) <= u64::from(cap);
                    assert_eq!(fits(cap, spent, next), expected);
                }
            }
        }
    }
}
