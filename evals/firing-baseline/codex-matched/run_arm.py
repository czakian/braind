#!/usr/bin/env python3
"""Run one arm of the Codex matched-task protocol (item 21) in scratch.

Two phases, deliberately separate (review codex-20261127-182803-4139):

  prepare  (--prepare-only) builds an isolated HOME + CODEX_HOME under
           --scratch from PINNED BEFORE inputs (pinned-before-inputs.json:
           AGENTS.md + live non-braind skills tree hashes of the 2026-11-27
           BEFORE arm, AGENTS sha256 4364f700...). If the live inputs (or
           --agents-file/--skills-dir overrides) differ from the pin,
           prepare REFUSES and reports the differing paths before writing
           anything. Writes <scratch>/prepared.json.
  execute  (--execute) runs the frozen tasks against an already prepared
           home WITHOUT re-preparing or overwriting config.toml, so a
           stage layer applied between the phases (installer, hooks.json,
           extra skills/agent) is what actually gets measured. Before the
           first task it snapshots the active CODEX_HOME layer and verifies
           the pinned base (AGENTS exact; every pinned skill file present
           and unchanged; stage additions are recorded, not refused).

With neither flag, prepare+execute run back to back in one process (no
layering is possible in that mode). --extra-config FILE (repeatable,
prepare phase only) appends a TOML fragment to the generated config.toml
and is recorded by hash in prepared.json.

NEVER writes the live ~/.codex: every resolved write destination (scratch
root, home, repos, runs, results) is validated to lie outside the live
tree before anything is created or removed, and the task checker runs
with the scratch HOME/CODEX_HOME and Python environment overrides
disabled (-E), so PYTHONOPTIMIZE in the parent cannot neuter check.py
asserts. The live home is only read (auth.json, AGENTS.md, skills).

For the item-36 live stages this runner is the scratch pre-flight only:
live measurement runs on the owner-trusted live config per item 36, and
because live ~/.agents/AGENTS.md has changed since BEFORE (79697dba...
vs pinned 4364f700...), a live stage needs a separately recorded matched
control under the changed instructions before it can be evaluated
against this BEFORE. See PROTOCOL.md Amendment 2.
"""
import argparse, hashlib, json, os, shutil, subprocess, sys, time
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
PIN_FILE = os.path.join(HERE, "pinned-before-inputs.json")
USAGE_KEYS = ("input_tokens", "cached_input_tokens", "output_tokens",
              "reasoning_output_tokens")


def sha256_bytes(data):
    return hashlib.sha256(data).hexdigest()


def sha256_file(path):
    with open(path, "rb") as f:
        return sha256_bytes(f.read())


def fingerprint_tree(root):
    """Content fingerprint of a tree, following symlinks.

    Returns {file_count, aggregate_sha256, files: {rel: sha256}} where the
    aggregate hashes the sorted "rel\\0sha" rows. Unreadable files get a
    stable UNREADABLE marker so they still participate in comparison.
    """
    files = {}
    for dirpath, dirnames, filenames in os.walk(root, followlinks=True):
        dirnames.sort()
        for fn in sorted(filenames):
            p = os.path.join(dirpath, fn)
            rel = os.path.relpath(p, root)
            try:
                files[rel] = sha256_file(p)
            except Exception as e:
                files[rel] = f"UNREADABLE:{type(e).__name__}"
    rows = [f"{rel}\0{files[rel]}" for rel in sorted(files)]
    return {"file_count": len(files),
            "aggregate_sha256": sha256_bytes("\n".join(rows).encode()),
            "files": files}


def assert_outside_live(path, live_codex):
    resolved = os.path.realpath(path)
    live = os.path.realpath(live_codex)
    if resolved == live or os.path.commonpath([resolved, live]) == live:
        raise SystemExit(
            f"refusing: write destination {resolved} is inside live "
            f"~/.codex tree {live}")


def assert_scratch_outside_live(scratch, live_codex):
    for p in (scratch,
              os.path.join(scratch, "home"),
              os.path.join(scratch, "home", ".codex"),
              os.path.join(scratch, "repos"),
              os.path.join(scratch, "runs"),
              os.path.join(scratch, "prepared.json"),
              os.path.join(scratch, "results.json")):
        assert_outside_live(p, live_codex)


def load_pin(pin_file):
    """None -> committed pin if present; False -> disabled; str -> that file."""
    if pin_file is False:
        return None
    path = pin_file or PIN_FILE
    if not os.path.exists(path):
        if pin_file:
            raise SystemExit(f"refusing: pin file not found: {path}")
        return None
    with open(path) as f:
        return json.load(f)


def _diff_names(expected, actual, limit=10):
    changed = sorted(r for r in expected
                     if r in actual and actual[r] != expected[r])
    missing = sorted(r for r in expected if r not in actual)
    extra = sorted(r for r in actual if r not in expected)
    parts = []
    if changed:
        parts.append("changed: " + ", ".join(changed[:limit]))
    if missing:
        parts.append("missing: " + ", ".join(missing[:limit]))
    if extra:
        parts.append("extra: " + ", ".join(extra[:limit]))
    return "; ".join(parts), extra


def verify_pinned_sources(agents_bytes, skills_dir, pin):
    """Prepare-time check: sources must equal the pin exactly (when present).

    A pin that names an input also REQUIRES it: an absent AGENTS or
    skills source refuses here, not only a changed one (item-21 F1
    residual) — skipping the check on a missing source prepared a
    home with no pinned base that still reported pin_verified."""
    if not pin:
        return
    if pin.get("agents_sha256"):
        if agents_bytes is None:
            raise SystemExit(
                "refusing: pinned BEFORE AGENTS.md input is missing "
                f"(pin requires sha256 {pin['agents_sha256']}, no AGENTS "
                "source found). Supply the pinned input via "
                "--agents-file, record a new matched control "
                "(PROTOCOL.md Amendment 2), or run --no-pin for a "
                "non-comparable diagnostic.")
        got = sha256_bytes(agents_bytes)
        if got != pin["agents_sha256"]:
            raise SystemExit(
                "refusing: AGENTS.md input does not match pinned BEFORE "
                f"instructions (pinned sha256 {pin['agents_sha256']}, "
                f"source sha256 {got}). A scratch arm under changed "
                "instructions is not comparable to BEFORE; supply the "
                "pinned input via --agents-file or record a new matched "
                "control (PROTOCOL.md Amendment 2).")
    if pin.get("skills", {}).get("files"):
        if not skills_dir or not os.path.isdir(skills_dir):
            missing = ", ".join(sorted(pin["skills"]["files"])[:10])
            raise SystemExit(
                "refusing: pinned BEFORE skills input is missing (pin "
                f"requires {len(pin['skills']['files'])} skill files: "
                f"{missing}; no skills source found). Supply pinned "
                "inputs via --skills-dir (or --live-skills), record a "
                "new matched control (PROTOCOL.md Amendment 2), or run "
                "--no-pin for a non-comparable diagnostic.")
        fp = fingerprint_tree(skills_dir)
        if fp["aggregate_sha256"] != pin["skills"]["aggregate_sha256"]:
            diff, _extra = _diff_names(pin["skills"]["files"], fp["files"])
            raise SystemExit(
                "refusing: skills input does not match pinned BEFORE "
                f"skills (pinned aggregate {pin['skills']['aggregate_sha256']}, "
                f"source aggregate {fp['aggregate_sha256']}; {diff}). "
                "Supply pinned inputs via --skills-dir or record a new "
                "matched control (PROTOCOL.md Amendment 2).")


def verify_pinned_in_home(codex_home, pin):
    """Execute-time check: pinned base intact; stage additions reported.

    AGENTS must match the pin exactly (no stage owns that layer). Every
    pinned skill file must be present and unchanged; additional skill
    files are the stage layer and are returned, not refused.
    """
    additions = []
    if not pin:
        return additions
    agents = os.path.join(codex_home, "AGENTS.md")
    if pin.get("agents_sha256"):
        if not os.path.isfile(agents):
            raise SystemExit(
                "refusing: pinned BEFORE AGENTS.md is missing in prepared "
                f"home ({agents}); a pin-verified execute requires the "
                "pinned base to be present, not only unchanged when "
                "present (item-21 F1 residual: an empty CODEX_HOME once "
                "verified clean). Re-prepare with the pinned input or "
                "run --no-pin for a non-comparable diagnostic.")
        got = sha256_file(agents)
        if got != pin["agents_sha256"]:
            raise SystemExit(
                "refusing: prepared AGENTS.md does not match pinned BEFORE "
                f"instructions (pinned {pin['agents_sha256']}, prepared "
                f"{got}); a stage layer must not change that input in a "
                "scratch matched comparison.")
    skills = os.path.join(codex_home, "skills")
    expected = pin.get("skills", {}).get("files") or {}
    if expected:
        if not os.path.isdir(skills):
            raise SystemExit(
                "refusing: pinned BEFORE skill files changed or missing "
                "in prepared home (no skills directory): "
                + ", ".join(sorted(expected)[:10]))
        fp = fingerprint_tree(skills)
        bad = sorted(r for r in expected
                     if fp["files"].get(r) != expected[r])
        if bad:
            raise SystemExit(
                "refusing: pinned BEFORE skill files changed or missing "
                "in prepared home: " + ", ".join(bad[:10]))
        additions = sorted(r for r in fp["files"] if r not in expected)
    return additions


def snapshot_codex_home(codex_home):
    """Active-layer snapshot: every file except auth + session output."""
    files = {}
    for dirpath, dirnames, filenames in os.walk(codex_home, followlinks=True):
        dirnames.sort()
        rel_dir = os.path.relpath(dirpath, codex_home)
        if rel_dir.split(os.sep)[0] in ("sessions", "__pycache__"):
            dirnames[:] = []
            continue
        dirnames[:] = [d for d in dirnames
                       if d not in ("sessions", "__pycache__")]
        for fn in sorted(filenames):
            if fn == "auth.json" and rel_dir == ".":
                continue
            p = os.path.join(dirpath, fn)
            rel = os.path.relpath(p, codex_home)
            try:
                files[rel] = sha256_file(p)
            except Exception as e:
                files[rel] = f"UNREADABLE:{type(e).__name__}"
    rows = [f"{rel}\0{files[rel]}" for rel in sorted(files)]
    return {"file_count": len(files),
            "aggregate_sha256": sha256_bytes("\n".join(rows).encode()),
            "files": files}


def parse_codex_events(text):
    """Extract thread id and summed token usage from `codex exec --json`."""
    thread_id, usage = None, {k: 0 for k in USAGE_KEYS}
    for line in (text or "").splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            ev = json.loads(line)
        except Exception:
            continue
        if ev.get("type") == "thread.started" and ev.get("thread_id"):
            thread_id = ev["thread_id"]
        u = ev.get("usage") or {}
        for k in USAGE_KEYS:
            if isinstance(u.get(k), int):
                usage[k] += u[k]
    return {"thread_id": thread_id, "usage": usage}


def list_tasks(only=None):
    base = os.path.join(HERE, "tasks")
    out = []
    for d in sorted(os.listdir(base)):
        td = os.path.join(base, d)
        if not os.path.isdir(td):
            continue
        meta = json.load(open(os.path.join(td, "task.json")))
        if only and meta["id"] not in only:
            continue
        meta["_dir"] = td
        out.append(meta)
    return out


def prepare_home(scratch, live_codex, braind_home, braind_bin, model, effort,
                 live_skills, task_repos, pin_file=None, extra_config=None,
                 agents_file=None, skills_dir=None, arm="before"):
    assert_scratch_outside_live(scratch, live_codex)
    for repo in task_repos:
        assert_outside_live(repo, live_codex)
    pin = load_pin(pin_file)
    # Resolve + verify ALL inputs before creating or writing anything.
    agents_src = agents_file or os.path.join(live_codex, "AGENTS.md")
    agents_bytes = None
    if os.path.exists(agents_src):
        with open(os.path.realpath(agents_src), "rb") as f:
            agents_bytes = f.read()
    skills_src = None
    if skills_dir:
        skills_src = skills_dir
    elif live_skills:
        candidate = os.path.join(live_codex, "skills")
        if os.path.isdir(candidate):
            skills_src = candidate
    extra = []
    for frag_path in (extra_config or []):
        with open(frag_path, "rb") as f:
            data = f.read()
        extra.append({"path": os.path.abspath(frag_path),
                      "sha256": sha256_bytes(data),
                      "text": data.decode("utf-8")})
    verify_pinned_sources(agents_bytes, skills_src, pin)

    home = os.path.join(scratch, "home")
    codex_home = os.path.join(home, ".codex")
    os.makedirs(codex_home, mode=0o700, exist_ok=True)
    auth = os.path.join(live_codex, "auth.json")
    if os.path.exists(auth):
        shutil.copyfile(auth, os.path.join(codex_home, "auth.json"))
        os.chmod(os.path.join(codex_home, "auth.json"), 0o600)
    if agents_bytes is not None:
        with open(os.path.join(codex_home, "AGENTS.md"), "wb") as g:
            g.write(agents_bytes)
    skills_fp = None
    if skills_src:
        shutil.copytree(skills_src, os.path.join(codex_home, "skills"),
                        dirs_exist_ok=True, symlinks=True,
                        ignore_dangling_symlinks=True)
        skills_fp = fingerprint_tree(os.path.join(codex_home, "skills"))
    lines = [
        f'model = "{model}"',
        f'model_reasoning_effort = "{effort}"',
        'approval_policy = "never"',
        # Live value. workspace-write makes MCP calls require approval,
        # which approval_policy=never then blocks (pilot invalidated).
        'sandbox_mode = "danger-full-access"',
        "",
    ]
    for repo in task_repos:
        lines += [f'[projects."{repo}"]', 'trust_level = "trusted"', ""]
    lines += [
        "[mcp_servers.brains]",
        f'command = "{braind_bin}"',
        'args = ["connect"]',
        "",
        "[mcp_servers.brains.env]",
        f'BRAIND_HOME = "{braind_home}"',
        "",
    ]
    config_text = "\n".join(lines)
    for frag in extra:
        config_text += "\n# --extra-config " + frag["path"] + "\n" + frag["text"]
        if not config_text.endswith("\n"):
            config_text += "\n"
    with open(os.path.join(codex_home, "config.toml"), "w") as f:
        f.write(config_text)
    manifest = {
        "arm": arm, "model": model, "effort": effort,
        "scratch": os.path.abspath(scratch), "home": home,
        "codex_home": codex_home,
        "config_sha256": sha256_bytes(config_text.encode()),
        "agents_sha256": sha256_bytes(agents_bytes) if agents_bytes else None,
        "agents_source": os.path.abspath(agents_src) if agents_bytes else None,
        "skills_source": os.path.abspath(skills_src) if skills_src else None,
        "skills_fingerprint": (
            {k: skills_fp[k] for k in ("file_count", "aggregate_sha256")}
            if skills_fp else None),
        "pin": ({"agents_sha256": pin.get("agents_sha256"),
                 "skills_aggregate_sha256":
                     (pin.get("skills") or {}).get("aggregate_sha256")}
                if pin else None),
        "extra_config": [{"path": e["path"], "sha256": e["sha256"]}
                         for e in extra],
        "task_repos": list(task_repos),
        "prepared_at": datetime.now(timezone.utc).isoformat(),
    }
    with open(os.path.join(scratch, "prepared.json"), "w") as f:
        json.dump(manifest, f, indent=1)
    return home, codex_home


def load_prepared(scratch, live_codex):
    """Execute phase entry: read prepared.json, touch nothing."""
    assert_scratch_outside_live(scratch, live_codex)
    manifest_path = os.path.join(scratch, "prepared.json")
    if not os.path.exists(manifest_path):
        raise SystemExit(
            f"refusing: no prepared home at {manifest_path}; run with "
            "--prepare-only first (execute never re-prepares).")
    with open(manifest_path) as f:
        manifest = json.load(f)
    home, codex_home = manifest["home"], manifest["codex_home"]
    assert_outside_live(home, live_codex)
    assert_outside_live(codex_home, live_codex)
    if not os.path.exists(os.path.join(codex_home, "config.toml")):
        raise SystemExit(
            f"refusing: prepared CODEX_HOME {codex_home} has no config.toml")
    return home, codex_home, manifest


def run_check(task_dir, repo, home, codex_home):
    """Grade one task: scratch HOME/CODEX_HOME, parent PYTHON* ignored."""
    env = dict(os.environ, HOME=home, CODEX_HOME=codex_home,
               PYTHONOPTIMIZE="0")
    return subprocess.run(
        [sys.executable, "-E", "-B",
         os.path.join(task_dir, "check.py"), repo],
        env=env, capture_output=True, text=True, timeout=120)


def run_one(task, repo, home, codex_home, model, effort, timeout, run_dir,
            live_codex=None):
    if live_codex:
        assert_outside_live(repo, live_codex)
        assert_outside_live(run_dir, live_codex)
    os.makedirs(run_dir, exist_ok=True)
    if os.path.exists(repo):
        shutil.rmtree(repo)
    shutil.copytree(os.path.join(task["_dir"], "fixture"), repo)
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
    prompt = open(os.path.join(task["_dir"], "prompt.txt")).read()
    env = dict(os.environ, HOME=home, CODEX_HOME=codex_home)
    cmd = ["codex", "exec", "--json", "--skip-git-repo-check",
           "-C", repo, "-m", model,
           "-c", f'model_reasoning_effort="{effort}"', prompt]
    t0 = time.time()
    try:
        r = subprocess.run(cmd, env=env, capture_output=True, text=True,
                           timeout=timeout)
        rc, out, err = r.returncode, r.stdout, r.stderr
    except subprocess.TimeoutExpired as e:
        rc = -9
        out = (e.stdout or b"").decode("utf-8", "replace") \
            if isinstance(e.stdout, bytes) else (e.stdout or "")
        err = (e.stderr or b"").decode("utf-8", "replace") \
            if isinstance(e.stderr, bytes) else (e.stderr or "")
    seconds = round(time.time() - t0, 1)
    open(os.path.join(run_dir, "events.jsonl"), "w").write(out or "")
    open(os.path.join(run_dir, "stderr.txt"), "w").write(err or "")
    parsed = parse_codex_events(out or "")
    chk = run_check(task["_dir"], repo, home, codex_home)
    rollout = None
    if parsed["thread_id"]:
        for root, _dirs, files in os.walk(os.path.join(codex_home, "sessions")):
            for fn in files:
                if parsed["thread_id"] in fn:
                    rollout = os.path.join(root, fn)
    return {
        "id": task["id"], "slug": task["slug"], "stratum": task["stratum"],
        "family": task["family"], "thread_id": parsed["thread_id"],
        "rollout": rollout, "codex_exit": rc, "seconds": seconds,
        "check_pass": chk.returncode == 0,
        "check_tail": (chk.stdout + chk.stderr).strip()[-300:],
        "usage": parsed["usage"],
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--scratch", required=True)
    ap.add_argument("--arm", default="before",
                    help="result label only; the measured configuration is "
                         "whatever the prepared home contains (snapshotted)")
    ap.add_argument("--model", default="gpt-6.2-sol")
    ap.add_argument("--effort", default="xhigh")
    ap.add_argument("--timeout", type=int, default=600)
    ap.add_argument("--only", action="append", default=[],
                    help="task id to run (repeatable); default all")
    ap.add_argument("--live-codex-home",
                    default=os.path.expanduser("~/.codex"))
    ap.add_argument("--braind-home", default=os.path.expanduser("~/.braind"))
    ap.add_argument("--braind-bin", default=os.path.expanduser("~/.local/bin/braind"))
    ap.add_argument("--live-skills", action="store_true",
                    help="prepare: copy the live (non-braind) skills tree")
    ap.add_argument("--agents-file",
                    help="prepare: AGENTS.md source (default live; pin-checked)")
    ap.add_argument("--skills-dir",
                    help="prepare: skills source tree (pin-checked)")
    ap.add_argument("--extra-config", action="append", default=[],
                    metavar="FILE",
                    help="prepare: append TOML fragment to config.toml "
                         "(repeatable; recorded by hash in prepared.json)")
    ap.add_argument("--pin-file", default=None,
                    help="pinned BEFORE inputs (default pinned-before-inputs.json)")
    ap.add_argument("--no-pin", action="store_true",
                    help="disable pin checks (diagnostics only; results are "
                         "NOT matched-comparable to BEFORE)")
    ap.add_argument("--prepare-only", action="store_true",
                    help="prepare the scratch home + prepared.json, then stop; "
                         "layer the stage, then run --execute")
    ap.add_argument("--execute", action="store_true",
                    help="run tasks against the prepared home without "
                         "re-preparing or overwriting its config")
    args = ap.parse_args()
    if args.prepare_only and args.execute:
        raise SystemExit("refusing: --prepare-only and --execute together")
    pin_file = False if args.no_pin else args.pin_file

    tasks = list_tasks(set(args.only) or None)
    repos = {t["id"]: os.path.join(args.scratch, "repos", t["id"] + "-" + t["slug"])
             for t in tasks}
    if args.execute:
        for flag, val in (("--live-skills", args.live_skills),
                          ("--extra-config", args.extra_config),
                          ("--agents-file", args.agents_file),
                          ("--skills-dir", args.skills_dir)):
            if val:
                raise SystemExit(
                    f"refusing: {flag} is a prepare-phase input; --execute "
                    "never re-prepares. Re-run --prepare-only with it, "
                    "re-layer the stage, then --execute.")
        home, codex_home, manifest = load_prepared(
            args.scratch, args.live_codex_home)
        print(f"executing prepared HOME={home} CODEX_HOME={codex_home}",
              flush=True)
    else:
        home, codex_home = prepare_home(
            args.scratch, args.live_codex_home, args.braind_home,
            args.braind_bin, args.model, args.effort, args.live_skills,
            list(repos.values()), pin_file=pin_file,
            extra_config=args.extra_config, agents_file=args.agents_file,
            skills_dir=args.skills_dir, arm=args.arm)
        with open(os.path.join(args.scratch, "prepared.json")) as f:
            manifest = json.load(f)
        print(f"prepared HOME={home} CODEX_HOME={codex_home}", flush=True)
        if args.prepare_only:
            return 0

    pin = load_pin(pin_file)
    additions = verify_pinned_in_home(codex_home, pin)
    snapshot = snapshot_codex_home(codex_home)
    with open(os.path.join(args.scratch, "execute-snapshot.json"), "w") as f:
        json.dump(snapshot, f, indent=1)
    results = {"arm": args.arm, "model": args.model, "effort": args.effort,
               "scratch": os.path.abspath(args.scratch),
               "live_skills": bool(args.live_skills),
               "pin_verified": pin is not None,
               "active_layer": {
                   "snapshot_aggregate_sha256": snapshot["aggregate_sha256"],
                   "snapshot_file_count": snapshot["file_count"],
                   "config_sha256": snapshot["files"].get("config.toml"),
                   "prepared_config_sha256": manifest.get("config_sha256"),
                   "config_changed_by_layer":
                       snapshot["files"].get("config.toml")
                       != manifest.get("config_sha256"),
                   "hooks_json_sha256": snapshot["files"].get("hooks.json"),
                   "agents_sha256": snapshot["files"].get("AGENTS.md"),
                   "skills_additions_vs_pin": additions,
               },
               "started": datetime.now(timezone.utc).isoformat(), "tasks": []}
    for t in tasks:
        print(f"== {t['id']} {t['slug']} ({t['stratum']})", flush=True)
        row = run_one(t, repos[t["id"]], home, codex_home, args.model,
                      args.effort, args.timeout,
                      os.path.join(args.scratch, "runs", t["id"]),
                      live_codex=args.live_codex_home)
        print(f"   exit={row['codex_exit']} check_pass={row['check_pass']} "
              f"thread={row['thread_id']} {row['seconds']}s", flush=True)
        results["tasks"].append(row)
    thread_ids = [r["thread_id"] for r in results["tasks"]]
    results["rollout_selection"] = {
        "rule": "thread.started thread_id per task in frozen order; "
                "rollout = sessions/**/rollout-*<thread_id>.jsonl under "
                "this arm's CODEX_HOME (never date-window alone)",
        "thread_ids": thread_ids,
        "unique_thread_ids": len({t for t in thread_ids if t}),
        "missing_thread_ids": [r["id"] for r in results["tasks"]
                               if not r["thread_id"]],
    }
    results["finished"] = datetime.now(timezone.utc).isoformat()
    results["task_success"] = sum(1 for r in results["tasks"] if r["check_pass"])
    out = os.path.join(args.scratch, "results.json")
    with open(out, "w") as f:
        json.dump(results, f, indent=1)
    print(f"wrote {out}: {results['task_success']}/{len(results['tasks'])} passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
