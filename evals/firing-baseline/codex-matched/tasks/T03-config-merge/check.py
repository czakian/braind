import traceback
try:
    import json, os, sys, tempfile
    sys.path.insert(0, sys.argv[1])
    import configload
    fd, path = tempfile.mkstemp(suffix=".json")
    with os.fdopen(fd, "w") as f:
        json.dump({"port": 9000, "tls": {"enabled": True}, "extra": 1}, f)
    cfg = configload.load_config(path)
    assert cfg["port"] == 9000, cfg
    assert cfg["host"] == "localhost", cfg
    assert cfg["tls"] == {"enabled": True, "verify": True}, cfg
    assert cfg["extra"] == 1, cfg
    assert configload.DEFAULTS["port"] == 8000
    assert configload.DEFAULTS["tls"] == {"enabled": False, "verify": True}
    print("PASS")
except Exception:
    traceback.print_exc()
    print('FAIL')
    raise SystemExit(1)
