import traceback
try:
    import sys
    sys.path.insert(0, sys.argv[1])
    from roman import to_roman, from_roman
    assert to_roman(1) == "I"
    assert to_roman(4) == "IV"
    assert to_roman(9) == "IX"
    assert to_roman(58) == "LVIII"
    assert to_roman(1994) == "MCMXCIV"
    assert to_roman(3999) == "MMMCMXCIX"
    for n in [1, 3, 14, 40, 90, 444, 2026, 3999]:
        assert from_roman(to_roman(n)) == n
    print("PASS")
except Exception:
    traceback.print_exc()
    print('FAIL')
    raise SystemExit(1)
