import traceback
try:
    import sys
    sys.path.insert(0, sys.argv[1])
    from validate import is_email
    for good in ["a@b.co", "first.last+tag@example.com", "x-y_z@sub.domain.org"]:
        assert is_email(good), good
    for bad in ["a@b", "a@@b.co", "@b.co", "a@.co", "a..b@c.co", ".a@c.co",
                "a.@c.co", "a@c.c", "a@c.123", "a@-c.co", "a@c-.co", "a b@c.co", ""]:
        assert not is_email(bad), bad
    print("PASS")
except Exception:
    traceback.print_exc()
    print('FAIL')
    raise SystemExit(1)
