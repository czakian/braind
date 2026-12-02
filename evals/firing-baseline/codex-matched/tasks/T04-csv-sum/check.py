import traceback
try:
    import os, subprocess, sys, tempfile
    repo = sys.argv[1]
    fd, path = tempfile.mkstemp(suffix=".csv")
    with os.fdopen(fd, "w") as f:
        f.write("name,amount\na,2\nb,3.5\nc,\nd,4\n")
    r = subprocess.run([sys.executable, os.path.join(repo, "csvsum.py"), path, "amount"],
                       capture_output=True, text=True, timeout=30)
    assert r.returncode == 0, r.stderr
    assert r.stdout.strip() == "9.5", r.stdout
    print("PASS")
except Exception:
    traceback.print_exc()
    print('FAIL')
    raise SystemExit(1)
