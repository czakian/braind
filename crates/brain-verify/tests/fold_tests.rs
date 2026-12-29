use brain_verify::count_true;

#[test]
fn count_true_vectors() {
    assert_eq!(count_true(&[]), 0);
    assert_eq!(count_true(&[false]), 0);
    assert_eq!(count_true(&[true]), 1);
    assert_eq!(count_true(&[false, false, false]), 0);
    assert_eq!(count_true(&[true, true, true]), 3);
    assert_eq!(count_true(&[true, false, true, false, true]), 3);
    assert_eq!(count_true(&[false, true]), 1);
}
