import traceback
try:
    import sys
    sys.path.insert(0, sys.argv[1])
    from wordfreq import top_words
    assert top_words("b a b a b", 2) == [("b", 3), ("a", 2)]
    assert top_words("Dog dog CAT", 5) == [("dog", 2), ("cat", 1)]
    assert top_words("x y", 5) == [("x", 1), ("y", 1)]
    assert top_words("", 3) == []
    assert top_words("it's it's done", 1) == [("it's", 2)]
    print("PASS")
except Exception:
    traceback.print_exc()
    print('FAIL')
    raise SystemExit(1)
