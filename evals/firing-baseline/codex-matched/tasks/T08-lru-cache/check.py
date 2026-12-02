import traceback
try:
    import sys
    sys.path.insert(0, sys.argv[1])
    from lru import LRUCache
    c = LRUCache(2)
    c.put(1, 10); c.put(2, 20)
    assert c.get(1) == 10
    c.put(3, 30)
    assert c.get(2) == -1
    assert c.get(3) == 30
    c.put(1, 11)
    assert c.get(1) == 11
    c.put(4, 40)
    assert c.get(3) == -1
    assert c.get(4) == 40
    print("PASS")
except Exception:
    traceback.print_exc()
    print('FAIL')
    raise SystemExit(1)
