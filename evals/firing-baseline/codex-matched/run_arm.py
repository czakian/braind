#!/usr/bin/env python3
"""Run one arm of the Codex matched-task protocol (item 21) in scratch.

Builds an isolated HOME + CODEX_HOME under --scratch, runs every frozen
task headless with `codex exec`, grades each with the task's check.py and
writes results.json. NEVER writes the live ~/.codex: the live home is only
read (auth.json, AGENTS.md content, skills tree when --live-skills).

Arms differ only by what the caller layers into the prepared CODEX_HOME
after --prepare-only, or by --extra-config fragments; the BEFORE arm is
brains MCP only, no braind skills, no hooks.
"""
import argparse, json, os, shutil, subprocess, sys, time
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
USAGE_KEYS = ("input_tokens", "cached_input_tokens", "output_tokens",
              "reasoning_output_tokens")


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
                 live_skills, task_repos):
    home = os.path.join(scratch, "home")
    codex_home = os.path.join(home, ".codex")
    if os.path.realpath(codex_home) == os.path.realpath(live_codex):
        raise SystemExit("refusing: scratch CODEX_HOME resolves to live ~/.codex")
    os.makedirs(codex_home, mode=0o700, exist_ok=True)
    auth = os.path.join(live_codex, "auth.json")
    if os.path.exists(auth):
        shutil.copyfile(auth, os.path.join(codex_home, "auth.json"))
        os.chmod(os.path.join(codex_home, "auth.json"), 0o600)
    agents = os.path.join(live_codex, "AGENTS.md")
    if os.path.exists(agents):
        with open(os.path.realpath(agents)) as f, \
             open(os.path.join(codex_home, "AGENTS.md"), "w") as g:
            g.write(f.read())
    if live_skills:
        src = os.path.join(live_codex, "skills")
        if os.path.isdir(src):
            shutil.copytree(src, os.path.join(codex_home, "skills"),
                            dirs_exist_ok=True, symlinks=True,
                            ignore_dangling_symlinks=True)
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
    with open(os.path.join(codex_home, "config.toml"), "w") as f:
        f.write("\n".join(lines))
    return home, codex_home


def run_one(task, repo, home, codex_home, model, effort, timeout, run_dir):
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
    chk = subprocess.run(
        [sys.executable, os.path.join(task["_dir"], "check.py"), repo],
        capture_output=True, text=True, timeout=120)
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
    ap.add_argument("--arm", default="before")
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
                    help="copy the live (non-braind) skills tree into scratch")
    ap.add_argument("--prepare-only", action="store_true")
    args = ap.parse_args()

    tasks = list_tasks(set(args.only) or None)
    repos = {t["id"]: os.path.join(args.scratch, "repos", t["id"] + "-" + t["slug"])
             for t in tasks}
    home, codex_home = prepare_home(
        args.scratch, args.live_codex_home, args.braind_home, args.braind_bin,
        args.model, args.effort, args.live_skills, list(repos.values()))
    print(f"prepared HOME={home} CODEX_HOME={codex_home}", flush=True)
    if args.prepare_only:
        return 0

    results = {"arm": args.arm, "model": args.model, "effort": args.effort,
               "scratch": os.path.abspath(args.scratch),
               "live_skills": bool(args.live_skills),
               "started": datetime.now(timezone.utc).isoformat(), "tasks": []}
    for t in tasks:
        print(f"== {t['id']} {t['slug']} ({t['stratum']})", flush=True)
        row = run_one(t, repos[t["id"]], home, codex_home, args.model,
                      args.effort, args.timeout,
                      os.path.join(args.scratch, "runs", t["id"]))
        print(f"   exit={row['codex_exit']} check_pass={row['check_pass']} "
              f"thread={row['thread_id']} {row['seconds']}s", flush=True)
        results["tasks"].append(row)
    results["finished"] = datetime.now(timezone.utc).isoformat()
    results["task_success"] = sum(1 for r in results["tasks"] if r["check_pass"])
    out = os.path.join(args.scratch, "results.json")
    with open(out, "w") as f:
        json.dump(results, f, indent=1)
    print(f"wrote {out}: {results['task_success']}/{len(results['tasks'])} passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
