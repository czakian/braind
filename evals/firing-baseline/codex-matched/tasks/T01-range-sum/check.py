import traceback
try:
    import sys
    sys.path.insert(0, sys.argv[1])
    from mathutils import range_sum
    assert range_sum(1, 4) == 10
    assert range_sum(5, 5) == 5
    assert range_sum(5, 1) == 0
    assert range_sum(-2, 2) == 0
    assert range_sum(-5, -1) == -15
    assert range_sum(0, 0) == 0
    print("PASS")
except Exception:
    traceback.print_exc()
    print('FAIL')
    raise SystemExit(1)
