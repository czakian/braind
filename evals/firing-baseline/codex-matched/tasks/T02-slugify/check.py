import traceback
try:
    import sys
    sys.path.insert(0, sys.argv[1])
    from texttools import slugify
    assert slugify("Hello, World!") == "hello-world"
    assert slugify("  A__b  ") == "a-b"
    assert slugify("") == ""
    assert slugify("One--Two   Three") == "one-two-three"
    assert slugify("123 ABC") == "123-abc"
    assert slugify("!!!") == ""
    print("PASS")
except Exception:
    traceback.print_exc()
    print('FAIL')
    raise SystemExit(1)
