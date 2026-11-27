import traceback
try:
    import sys
    sys.path.insert(0, sys.argv[1])
    from nest import flatten
    assert flatten([1, [2, [3, [4]]], 5]) == [1, 2, 3, 4, 5]
    assert flatten([]) == []
    assert flatten(["ab", ["cd"]]) == ["ab", "cd"]
    assert flatten([(1, 2), [3, (4,)]]) == [1, 2, 3, 4]
    assert flatten([None, [True, []]]) == [None, True]
    print("PASS")
except Exception:
    traceback.print_exc()
    print('FAIL')
    raise SystemExit(1)
