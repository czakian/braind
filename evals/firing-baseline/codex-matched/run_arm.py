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
import argparse, hashlib, json, os, shutil, subprocess, sys, tempfile, time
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


def safe_write_bytes(path, data, live_codex):
    """Write `path` without ever following a planted file symlink.

    The destination's parent must resolve outside the live tree; an
    existing symlink AT the destination is unlinked (the link, never
    its target) and the write lands through a same-directory temp file
    + os.replace, so a scratch output name cannot redirect content
    into live ~/.codex (4139 turn-2 F5).
    """
    ap = os.path.abspath(path)
    parent = os.path.dirname(ap)
    if parent:
        os.makedirs(parent, exist_ok=True)
        assert_outside_live(parent, live_codex)
    if os.path.islink(ap):
        os.unlink(ap)
    assert_outside_live(ap, live_codex)
    fd, tmp = tempfile.mkstemp(dir=parent or ".", prefix=".run_arm-")
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(data)
        os.replace(tmp, ap)
    except BaseException:
        if os.path.exists(tmp):
            os.unlink(tmp)
        raise
    return ap


def safe_write_text(path, text, live_codex):
    return safe_write_bytes(path, text.encode("utf-8"), live_codex)


def safe_write_json(path, obj, live_codex):
    return safe_write_text(path, json.dumps(obj, indent=1), live_codex)


def resolve_execute_settings(manifest, arm=None, model=None, effort=None,
                             pin=None):
    """Effective arm/model/effort for execute: the PREPARED values.

    A CLI value that disagrees with prepared.json refuses (4139 turn-2
    F3: execute once relabelled a prepared stage1 arm as "before" and
    ran --effort low while still reporting pin_verified). When the pin
    names model/effort, the prepared settings must match it too.
    """
    out = {}
    for key, cli in (("arm", arm), ("model", model), ("effort", effort)):
        prepared = (manifest or {}).get(key)
        if prepared is None:
            raise SystemExit(
                f"refusing: prepared manifest has no {key}; re-run "
                "--prepare-only so execute can inherit its settings.")
        if cli is not None and cli != prepared:
            raise SystemExit(
                f"refusing: --execute {key} {cli!r} disagrees with the "
                f"prepared {key} {prepared!r} in prepared.json; execute "
                "inherits the prepared settings so the measured arm is "
                "the prepared one. Re-prepare to change them.")
        out[key] = prepared
    if pin:
        for key in ("model", "effort"):
            if pin.get(key) and out[key] != pin[key]:
                raise SystemExit(
                    f"refusing: prepared {key} {out[key]!r} disagrees "
                    f"with the pin {key} {pin[key]!r} in "
                    "pinned-before-inputs.json; a pin-verified run must "
                    "measure the pinned model/effort.")
    return out


def _fingerprint_value(v):
    if isinstance(v, dict):
        return v.get("fingerprint_sha256")
    return v


def _inputs_aggregate(files, prefix):
    rows = [f"{rel}\0{files[rel]}" for rel in sorted(files)
            if rel.startswith(prefix)]
    return sha256_bytes("\n".join(rows).encode())


def attempt_config_fingerprint(pin_verified, snapshot, arm, model, effort):
    """Pin + effective-stage-input fingerprint of one attempt (4139 t4).

    Effective inputs are read from the execute snapshot: config,
    AGENTS(+override), hooks, the skills and agents trees. Mutable
    runtime state Codex itself writes into CODEX_HOME during tasks
    (sqlite state, caches, logs) is recorded in the snapshot but must
    NOT move the fingerprint, or every same-config partial retry
    would refuse. The whole-layer snapshot aggregate is kept for
    provenance; it feeds the fingerprint only when no per-file
    snapshot is available."""
    files = (snapshot or {}).get("files")
    if isinstance(files, dict):
        inputs = {
            "config_sha256": files.get("config.toml"),
            "agents_sha256": files.get("AGENTS.md"),
            "agents_override_sha256": files.get("AGENTS.override.md"),
            "hooks_json_sha256": files.get("hooks.json"),
            "skills_aggregate_sha256": _inputs_aggregate(files, "skills/"),
            "agents_aggregate_sha256": _inputs_aggregate(files, "agents/"),
        }
    else:
        inputs = {"snapshot_aggregate_sha256":
                      (snapshot or {}).get("aggregate_sha256"),
                  "snapshot_file_count":
                      (snapshot or {}).get("file_count")}
    core = {"pin_verified": bool(pin_verified),
            "snapshot_aggregate_sha256":
                (snapshot or {}).get("aggregate_sha256"),
            "snapshot_file_count": (snapshot or {}).get("file_count"),
            "effective_inputs": inputs,
            "arm": arm, "model": model, "effort": effort}
    hashed = {"pin_verified": core["pin_verified"],
              "effective_inputs": inputs,
              "arm": arm, "model": model, "effort": effort}
    core["fingerprint_sha256"] = sha256_bytes(
        json.dumps(hashed, sort_keys=True).encode())
    return core


def row_is_binding(row):
    """A known observation in the binding cohort (4139 turn-4).

    Binding = known check result plus a thread/rollout identity, and
    not explicitly marked missing/unknown/ineligible. Real runner
    rows always carry a `rollout` key (None when none was found);
    rows without the key (synthetic/legacy) are taken at their
    thread id. Anything else is missing/unknown/ineligible and may
    be replaced by a retry."""
    if row.get("eligible") is False:
        return False
    if row.get("probe_status") in ("missing", "unknown", "ineligible"):
        return False
    return (isinstance(row.get("check_pass"), bool)
            and bool(row.get("thread_id"))
            and bool(row.get("rollout", True)))


def merge_attempt_rows(prior_rows, new_rows, order,
                       prior_fingerprint=None, new_fingerprint=None,
                       replaceable_ids=None):
    """Final task selection across attempts (4139 turn-2 F4, turn-4).

    A retry replaces ONLY tasks previously missing, unknown or
    ineligible (non-binding rows, or ids in `replaceable_ids` — e.g.
    a binding row whose rollout file no longer validates). A new row
    for a binding task is returned as `rejected` and the prior
    observation stays selected, so a full retry cannot erase a known
    failure. Replaced prior rows are `superseded`.

    Pin/layer guard: if any new row is selected alongside retained
    binding rows, every binding selected row must carry the same
    config fingerprint (per-row `config_fingerprint`, falling back
    to the attempt-level fingerprints); a mismatch — including a
    legacy row with no fingerprint next to a fingerprinted retry —
    refuses instead of relabelling earlier observations with the
    retry's configuration."""
    by_id, superseded, rejected = {}, [], []
    for row in (prior_rows or []):
        by_id[row["id"]] = row
    replaceable = set(replaceable_ids or ())
    for row in (new_rows or []):
        prev = by_id.get(row["id"])
        if prev is not None:
            if row["id"] not in replaceable and row_is_binding(prev):
                rejected.append(row)
                continue
            superseded.append(prev)
        by_id[row["id"]] = row
    selected = [by_id[i] for i in order if i in by_id]
    selected += [by_id[i] for i in sorted(by_id) if i not in order]
    new_selected = [r for r in selected
                    if any(r is n for n in (new_rows or []))]
    if new_selected:
        fps = {}
        for r in selected:
            if not row_is_binding(r):
                continue
            fp = _fingerprint_value(r.get("config_fingerprint"))
            if fp is None:
                fp = _fingerprint_value(
                    new_fingerprint
                    if any(r is n for n in (new_rows or []))
                    else prior_fingerprint)
            fps[r["id"]] = fp
        if len(set(fps.values())) > 1:
            detail = ", ".join(
                f"{i}={str(fps[i])[:12]}" for i in order if i in fps)
            raise SystemExit(
                "refusing: retry config fingerprint does not match "
                "the fingerprint of retained binding observations "
                f"({detail}); combining them would assign the "
                "retry's pin/layer configuration to earlier "
                "observations. Re-run the arm in a fresh scratch "
                "under one configuration, or restore the prepared "
                "layer so its fingerprint matches.")
    return {"selected": selected, "superseded": superseded,
            "rejected": rejected}


def validate_rollout_mapping(selected_rows, order):
    """Validate task/thread/file together (4139 turn-4).

    Per frozen task: a selected row must exist (once), carry a
    thread id unique across tasks, and resolve to an existing
    rollout file whose basename names that thread and which no
    other task shares (by real path or by basename — probe-home is
    a flat sessions dir). Returns {"valid": {id: abspath},
    "invalid_ids": [...in order...], "issues": [...], and per-kind
    id lists}; never raises on bad mappings."""
    rows_by_id, duplicate_row_ids = {}, []
    for row in (selected_rows or []):
        if row["id"] in rows_by_id:
            duplicate_row_ids.append(row["id"])
        else:
            rows_by_id[row["id"]] = row
    ids = list(order) + [i for i in rows_by_id if i not in order]
    issues = []

    def owners(keyfn):
        out = {}
        for i in ids:
            row = rows_by_id.get(i)
            if row is None:
                continue
            k = keyfn(row)
            if k:
                out.setdefault(k, []).append(i)
        return out

    thread_owners = owners(lambda r: r.get("thread_id"))
    file_owners = owners(
        lambda r: os.path.realpath(r["rollout"])
        if r.get("rollout") and os.path.isfile(r["rollout"]) else None)
    base_owners = owners(
        lambda r: os.path.basename(r["rollout"])
        if r.get("rollout") and os.path.isfile(r["rollout"]) else None)
    dup_threads = {i for v in thread_owners.values() if len(v) > 1
                   for i in v}
    dup_files = {i for v in file_owners.values() if len(v) > 1
                 for i in v}
    dup_basenames = {i for v in base_owners.values() if len(v) > 1
                     for i in v}
    missing_threads, missing_files, mismatched = [], [], []
    invalid = set(duplicate_row_ids) | dup_threads | dup_files \
        | dup_basenames
    for i in duplicate_row_ids:
        issues.append({"id": i, "reason": "duplicate_selected_row"})
    for i in ids:
        row = rows_by_id.get(i)
        if row is None:
            invalid.add(i)
            issues.append({"id": i, "reason": "missing_selected_row"})
            continue
        thread, src = row.get("thread_id"), row.get("rollout")
        if not thread:
            missing_threads.append(i)
            invalid.add(i)
            issues.append({"id": i, "reason": "missing_thread_id"})
        if not src or not os.path.isfile(src):
            missing_files.append(i)
            invalid.add(i)
            issues.append({"id": i, "reason": "missing_rollout_file",
                           "rollout": src})
        elif thread and thread not in os.path.basename(src):
            mismatched.append(i)
            invalid.add(i)
            issues.append({"id": i,
                           "reason": "thread_not_in_rollout_filename",
                           "rollout": src})
    for kind, group in (("duplicate_thread_id", dup_threads),
                        ("duplicate_rollout_file", dup_files),
                        ("duplicate_rollout_basename", dup_basenames)):
        for i in ids:
            if i in group:
                issues.append({"id": i, "reason": kind})
    valid = {i: os.path.abspath(rows_by_id[i]["rollout"])
             for i in ids if i in rows_by_id and i not in invalid}
    in_order = lambda s: [i for i in ids if i in s]
    return {"valid": valid,
            "invalid_ids": [i for i in list(order) if i in invalid],
            "issues": issues,
            "missing_thread_ids": in_order(set(missing_threads)),
            "missing_rollout_files": in_order(set(missing_files)),
            "duplicate_thread_ids": in_order(dup_threads),
            "duplicate_rollout_files": in_order(dup_files),
            "duplicate_rollout_basenames": in_order(dup_basenames),
            "thread_rollout_mismatches": in_order(set(mismatched))}


def build_rollout_selection(selected_rows, order):
    """The `rollout_selection` manifest block (4139 turn-4).

    Counts only validated task/thread/file mappings, so the
    manifest and probe-home always agree; any frozen task without
    a valid mapping is named and the sample is reported
    insufficient-sample (the PROTOCOL sample rule's input)."""
    v = validate_rollout_mapping(selected_rows, order)
    thread_ids = [r.get("thread_id") for r in (selected_rows or [])]
    return {
        "rule": "thread.started thread_id per task in frozen order, "
                "binding-cohort selection across attempts; rollout "
                "= sessions/**/rollout-*<thread_id>.jsonl under this "
                "arm's CODEX_HOME (never date-window alone), "
                "validated task/thread/file together; measure via "
                "probe-home below, which links exactly the valid "
                "mappings",
        "thread_ids": thread_ids,
        "unique_thread_ids": len({t for t in thread_ids if t}),
        "missing_thread_ids": [
            r["id"] for r in (selected_rows or [])
            if not r.get("thread_id")],
        "missing_rollout_files": v["missing_rollout_files"],
        "duplicate_thread_ids": v["duplicate_thread_ids"],
        "duplicate_rollout_files": v["duplicate_rollout_files"],
        "duplicate_rollout_basenames":
            v["duplicate_rollout_basenames"],
        "thread_rollout_mismatches": v["thread_rollout_mismatches"],
        "rollout_issues": v["issues"],
        "valid_rollout_tasks": [i for i in order if i in v["valid"]],
        "valid_rollout_count": sum(1 for i in order if i in v["valid"]),
        "valid_rollout_files": {i: v["valid"][i] for i in order
                                if i in v["valid"]},
        "tasks_without_selected_rollout": v["invalid_ids"],
        "sample_status": ("complete" if not v["invalid_ids"]
                          else "insufficient-sample"),
    }


def build_probe_home(scratch, selected_rows, live_codex, order=None):
    """A HOME whose sessions tree holds ONLY the valid selected rollouts.

    The frozen probe selects by HOME + date window, so pointing it at
    this probe-home (`HOME=<probe-home> python3 ../probe.py --harness
    codex ...`) measures exactly the final task-to-rollout selection,
    never both attempts of a retried task (4139 turn-2 F4).

    Task/thread/file mappings are validated BEFORE the existing
    probe-home is touched (4139 turn-4): the new tree is built in a
    staging sibling with only valid mappings — missing or duplicate
    files are excluded, never a crash mid-rebuild — then swapped
    in, so a previous manifest never points at a partial tree."""
    if order is None:
        order = [r["id"] for r in (selected_rows or [])]
    valid = validate_rollout_mapping(selected_rows, order)["valid"]
    scratch_abs = os.path.abspath(scratch)
    probe_home = os.path.join(scratch_abs, "probe-home")
    assert_outside_live(probe_home, live_codex)
    os.makedirs(scratch_abs, exist_ok=True)
    staging = tempfile.mkdtemp(dir=scratch_abs, prefix=".probe-home-")
    try:
        sessions = os.path.join(staging, ".codex", "sessions")
        os.makedirs(sessions)
        assert_outside_live(sessions, live_codex)
        for i in order:
            if i in valid:
                os.symlink(valid[i],
                           os.path.join(sessions,
                                        os.path.basename(valid[i])))
    except BaseException:
        shutil.rmtree(staging, ignore_errors=True)
        raise
    backup = None
    if os.path.lexists(probe_home):
        backup = staging + "-old"
        os.rename(probe_home, backup)
    try:
        os.rename(staging, probe_home)
    except BaseException:
        if backup is not None:
            os.rename(backup, probe_home)
        raise
    if backup is not None:
        if os.path.islink(backup) or os.path.isfile(backup):
            os.unlink(backup)
        else:
            shutil.rmtree(backup)
    return probe_home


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
    # Codex gives a global AGENTS.override.md precedence over AGENTS.md
    # (instruction-loading record plan/braind-hooks:01M8DARWJF...), so
    # ANY override in the prepared home — even empty — means the
    # effective instructions are not the pinned AGENTS.md (4139 F2).
    override = os.path.join(codex_home, "AGENTS.override.md")
    if os.path.lexists(override):
        raise SystemExit(
            "refusing: AGENTS.override.md is present in the prepared "
            f"home ({override}); Codex loads it INSTEAD of the pinned "
            "AGENTS.md, so a pin-verified execute would measure "
            "different instructions than BEFORE. Remove it (no stage "
            "owns the instruction layer) or run --no-pin for a "
            "non-comparable diagnostic.")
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
    # Prepare requires a FRESH destination (4139 turn-2 F5): in a
    # reused scratch tree a planted file-level symlink (config.toml,
    # prepared.json, ...) could redirect a prepare write into live.
    if os.path.lexists(codex_home) or os.path.lexists(
            os.path.join(scratch, "prepared.json")):
        raise SystemExit(
            "refusing: scratch destination is not fresh "
            f"({scratch} already contains a prepared home); prepare "
            "requires a fresh scratch so reused files or symlinks "
            "cannot redirect writes. Use a new --scratch, or remove "
            "the old scratch tree explicitly outside this tool.")
    os.makedirs(codex_home, mode=0o700)
    auth = os.path.join(live_codex, "auth.json")
    if os.path.exists(auth):
        shutil.copyfile(auth, os.path.join(codex_home, "auth.json"))
        os.chmod(os.path.join(codex_home, "auth.json"), 0o600)
    if agents_bytes is not None:
        safe_write_bytes(os.path.join(codex_home, "AGENTS.md"),
                         agents_bytes, live_codex)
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
    safe_write_text(os.path.join(codex_home, "config.toml"), config_text,
                    live_codex)
    manifest = {
        "arm": arm, "model": model, "effort": effort,
        "live_skills": bool(live_skills),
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
    safe_write_json(os.path.join(scratch, "prepared.json"), manifest,
                    live_codex)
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
    if live_codex:
        safe_write_text(os.path.join(run_dir, "events.jsonl"), out or "",
                        live_codex)
        safe_write_text(os.path.join(run_dir, "stderr.txt"), err or "",
                        live_codex)
    else:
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
    ap.add_argument("--arm", default=None,
                    help="prepare: arm label recorded in prepared.json "
                         "(default before). --execute inherits the "
                         "prepared label and refuses a different one. "
                         "The measured configuration is whatever the "
                         "prepared home contains (snapshotted)")
    ap.add_argument("--model", default=None,
                    help="prepare: model (default gpt-6.2-sol); "
                         "--execute inherits the prepared model")
    ap.add_argument("--effort", default=None,
                    help="prepare: reasoning effort (default xhigh); "
                         "--execute inherits the prepared effort")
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
        # Execute measures the PREPARED arm/model/effort (4139 F3);
        # disagreeing CLI values or pin settings refuse pre-launch.
        settings = resolve_execute_settings(
            manifest, arm=args.arm, model=args.model, effort=args.effort,
            pin=load_pin(pin_file))
        print(f"executing prepared HOME={home} CODEX_HOME={codex_home} "
              f"arm={settings['arm']} model={settings['model']} "
              f"effort={settings['effort']}", flush=True)
    else:
        settings = {"arm": args.arm or "before",
                    "model": args.model or "gpt-6.2-sol",
                    "effort": args.effort or "xhigh"}
        if load_pin(pin_file):
            resolve_execute_settings(settings, pin=load_pin(pin_file))
        home, codex_home = prepare_home(
            args.scratch, args.live_codex_home, args.braind_home,
            args.braind_bin, settings["model"], settings["effort"],
            args.live_skills,
            list(repos.values()), pin_file=pin_file,
            extra_config=args.extra_config, agents_file=args.agents_file,
            skills_dir=args.skills_dir, arm=settings["arm"])
        with open(os.path.join(args.scratch, "prepared.json")) as f:
            manifest = json.load(f)
        print(f"prepared HOME={home} CODEX_HOME={codex_home}", flush=True)
        if args.prepare_only:
            return 0

    pin = load_pin(pin_file)
    additions = verify_pinned_in_home(codex_home, pin)
    snapshot = snapshot_codex_home(codex_home)
    safe_write_json(os.path.join(args.scratch, "execute-snapshot.json"),
                    snapshot, args.live_codex_home)
    # Prior attempts (partial retries, 4139 F4): results.json is the
    # FINAL selection manifest, merged below; never overwritten blind.
    prior = None
    prior_path = os.path.join(args.scratch, "results.json")
    if os.path.exists(prior_path) and not os.path.islink(prior_path):
        with open(prior_path) as f:
            prior = json.load(f)
    prior_attempts = []
    if prior and isinstance(prior.get("attempts"), list):
        prior_attempts = prior["attempts"]
    attempt_no = len(prior_attempts) + 1
    attempt_started = datetime.now(timezone.utc).isoformat()
    # This attempt's pin+layer fingerprint (4139 turn-4): recorded in
    # the attempt file, stamped on every new row, and required to
    # match retained binding observations before any merge.
    config_fp = attempt_config_fingerprint(
        pin is not None, snapshot, settings["arm"], settings["model"],
        settings["effort"])
    frozen_order = [t["id"] for t in list_tasks(None)]
    prior_tasks = (prior or {}).get("tasks") or []
    # Tasks a retry may replace: previously missing/unknown/
    # ineligible — non-binding rows, plus rows whose task/thread/
    # file mapping no longer validates (e.g. rollout file gone).
    prior_replaceable = {r["id"] for r in prior_tasks
                         if not row_is_binding(r)}
    if prior_tasks:
        prior_replaceable |= set(
            validate_rollout_mapping(prior_tasks, frozen_order)
            ["invalid_ids"])
    retained_binding = [r for r in prior_tasks
                        if row_is_binding(r)
                        and r["id"] not in prior_replaceable]
    if retained_binding and any(
            t["id"] not in {r["id"] for r in retained_binding}
            for t in tasks):
        prior_fp_top = _fingerprint_value(
            (prior or {}).get("config_fingerprint"))
        bad = [r["id"] for r in retained_binding
               if (_fingerprint_value(r.get("config_fingerprint"))
                   or prior_fp_top) != config_fp["fingerprint_sha256"]]
        if bad:
            raise SystemExit(
                "refusing: this attempt's config fingerprint "
                f"{config_fp['fingerprint_sha256'][:12]} (pin_verified="
                f"{config_fp['pin_verified']}, layer "
                f"{str(config_fp['snapshot_aggregate_sha256'])[:12]}) "
                "does not match the fingerprint of retained binding "
                f"observations for {', '.join(bad)}; running would "
                "assign this configuration to earlier observations. "
                "Restore the prepared layer/pin of the binding "
                "attempt, or use a fresh scratch.")
    results = {"arm": settings["arm"], "model": settings["model"],
               "effort": settings["effort"],
               "scratch": os.path.abspath(args.scratch),
               # Skill provenance comes from the manifest, not from
               # execute-phase flags (4139 F3).
               "live_skills": manifest.get(
                   "live_skills", bool(manifest.get("skills_source"))),
               "skills_source": manifest.get("skills_source"),
               "skills_fingerprint": manifest.get("skills_fingerprint"),
               "pin_verified": pin is not None,
               "config_fingerprint": config_fp,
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
                   "agents_override_sha256":
                       snapshot["files"].get("AGENTS.override.md"),
                   "skills_additions_vs_pin": additions,
               },
               "started": (prior or {}).get("started", attempt_started),
               "tasks": []}
    new_rows = []
    for t in tasks:
        print(f"== {t['id']} {t['slug']} ({t['stratum']})", flush=True)
        row = run_one(t, repos[t["id"]], home, codex_home,
                      settings["model"], settings["effort"], args.timeout,
                      os.path.join(args.scratch, "runs", t["id"]),
                      live_codex=args.live_codex_home)
        row["attempt"] = attempt_no
        row["config_fingerprint"] = config_fp["fingerprint_sha256"]
        row["pin_verified"] = pin is not None
        print(f"   exit={row['codex_exit']} check_pass={row['check_pass']} "
              f"thread={row['thread_id']} {row['seconds']}s", flush=True)
        new_rows.append(row)
    finished = datetime.now(timezone.utc).isoformat()
    attempt_rel = os.path.join("attempts", f"attempt-{attempt_no:03d}.json")
    safe_write_json(
        os.path.join(args.scratch, attempt_rel),
        {"attempt": attempt_no, "arm": settings["arm"],
         "model": settings["model"], "effort": settings["effort"],
         "pin_verified": pin is not None,
         "config_fingerprint": config_fp,
         "started": attempt_started, "finished": finished,
         "task_ids": [r["id"] for r in new_rows], "tasks": new_rows},
        args.live_codex_home)
    # Final selection: binding cohort preserved; a retry fills only
    # previously missing/unknown/ineligible tasks (4139 turn-4).
    merged = merge_attempt_rows(
        prior_tasks, new_rows, frozen_order,
        prior_fingerprint=(prior or {}).get("config_fingerprint"),
        new_fingerprint=config_fp["fingerprint_sha256"],
        replaceable_ids=prior_replaceable)
    selected = merged["selected"]
    if prior and not any(r is n for r in selected for n in new_rows):
        # No new observation entered the cohort (every retry row was
        # rejected): the manifest keeps describing the binding
        # attempt's configuration, never this attempt's.
        for key in ("pin_verified", "active_layer",
                    "config_fingerprint"):
            if prior.get(key) is not None:
                results[key] = prior[key]
    results["tasks"] = selected
    results["attempt"] = attempt_no
    results["attempts"] = prior_attempts + [
        {"attempt": attempt_no, "file": attempt_rel,
         "task_ids": [r["id"] for r in new_rows],
         "pin_verified": pin is not None,
         "config_fingerprint": config_fp,
         "started": attempt_started, "finished": finished}]
    results["superseded_attempts"] = (
        ((prior or {}).get("superseded_attempts") or []) + [
            {"id": r["id"], "thread_id": r.get("thread_id"),
             "attempt": r.get("attempt")} for r in merged["superseded"]])
    results["rejected_retry_rows"] = (
        ((prior or {}).get("rejected_retry_rows") or []) + [
            {"id": r["id"], "thread_id": r.get("thread_id"),
             "attempt": r.get("attempt"),
             "check_pass": r.get("check_pass"),
             "reason": "binding observation already selected; retry "
                       "may replace only missing/unknown/ineligible "
                       "tasks"} for r in merged["rejected"]])
    results["final_selection"] = [
        {"id": r["id"], "thread_id": r.get("thread_id"),
         "rollout": r.get("rollout"), "attempt": r.get("attempt"),
         "check_pass": r.get("check_pass")} for r in selected]
    results["rollout_selection"] = build_rollout_selection(
        selected, frozen_order)
    results["sample_status"] = \
        results["rollout_selection"]["sample_status"]
    results["insufficient_sample_tasks"] = (
        results["rollout_selection"]["tasks_without_selected_rollout"]
        if results["sample_status"] == "insufficient-sample" else [])
    results["probe_home"] = build_probe_home(
        args.scratch, selected, args.live_codex_home,
        order=frozen_order)
    results["probe_command"] = (
        f"HOME={results['probe_home']} python3 "
        f"{os.path.join(HERE, '..', 'probe.py')} --harness codex "
        "--start <window-start> --end <window-end> --out <outdir>")
    results["finished"] = finished
    results["task_success"] = sum(1 for r in selected if r["check_pass"])
    out = os.path.join(args.scratch, "results.json")
    safe_write_json(out, results, args.live_codex_home)
    print(f"wrote {out}: {results['task_success']}/{len(selected)} passed "
          f"(attempt {attempt_no}; final selection over "
          f"{len(results['attempts'])} attempt(s))")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
