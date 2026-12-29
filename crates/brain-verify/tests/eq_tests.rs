use brain_verify::bytes_equal;

#[test]
fn bytes_equal_vectors() {
    assert!(bytes_equal(b"", b""));
    assert!(bytes_equal(b"abc", b"abc"));
    assert!(!bytes_equal(b"", b"a"));
    assert!(!bytes_equal(b"a", b""));
    assert!(!bytes_equal(b"abc", b"abcd"));
    assert!(!bytes_equal(b"abcd", b"abc"));
    assert!(!bytes_equal(b"abc", b"abd"));
    assert!(!bytes_equal(b"abc", b"xbc"));
    assert!(!bytes_equal(b"abc", b"axc"));
    assert!(bytes_equal(b"\x00\xff", b"\x00\xff"));
    assert!(!bytes_equal(b"\x00\xff", b"\x00\xfe"));
}
