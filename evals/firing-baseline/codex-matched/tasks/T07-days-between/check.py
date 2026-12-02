import traceback
try:
    import sys
    sys.path.insert(0, sys.argv[1])
    from dates import days_between
    assert days_between("2026-01-01", "2026-01-02") == 1
    assert days_between("2026-01-02", "2026-01-01") == 1
    assert days_between("2026-01-31", "2026-02-01") == 1
    assert days_between("2024-02-28", "2024-03-01") == 2
    assert days_between("2025-02-28", "2025-03-01") == 1
    assert days_between("2026-06-15", "2026-06-15") == 0
    print("PASS")
except Exception:
    traceback.print_exc()
    print('FAIL')
    raise SystemExit(1)
