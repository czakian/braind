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
import argparse, hashlib, json, os, shlex, shutil, subprocess, sys, tempfile, time
from datetime import datetime, timezone

HERE = os.path.dirname(os.path.abspath(__file__))
PIN_FILE = os.path.join(HERE, "pinned-before-inputs.json")
_PIN_UNSET = object()
USAGE_KEYS = ("input_tokens", "cached_input_tokens", "output_tokens",
              "reasoning_output_tokens")


def sha256_bytes(data):
    return hashlib.sha256(data).hexdigest()


def sha256_file(path):
    with open(path, "rb") as f:
        return sha256_bytes(f.read())


def _refuse_enumeration_error(err):
    """os.walk onerror: a failed directory listing refuses (b7f6 t8).

    The default walk silently SKIPS a directory it cannot list,
    so a staged skill whose files stayed directly readable was
    omitted from the snapshot and fingerprinted as absent —
    fewer inputs than the task itself could read. Effective
    input trees must enumerate completely or not at all."""
    raise SystemExit(
        "refusing: cannot enumerate an effective input "
        f"directory ({err}); a failed listing must never "
        "silently omit inputs a task can read. Fix the "
        "unreadable directory and re-run.")


def _refuse_enumeration_error_allow_absent(err):
    """Enumeration onerror for an OPTIONAL root (0126-6).

    Only an absent optional root is empty; a listing failure
    on an existing directory refuses exactly as above —
    discovery once returned no attempts (and the next attempt
    number 1) behind a PermissionError, and rollout selection
    certified the sole visible active copy behind a failed
    archive listing."""
    if isinstance(err, FileNotFoundError):
        return
    _refuse_enumeration_error(err)


def _listdir_refusing(path, what):
    """Sorted listing; absent root is empty, failure refuses."""
    try:
        return sorted(os.listdir(path))
    except FileNotFoundError:
        return []
    except OSError as e:
        raise SystemExit(
            f"refusing: cannot enumerate {what} at {path} "
            f"({type(e).__name__}: {e}); a failed listing must "
            "never silently read as an empty directory. Fix "
            "the unreadable directory and re-run.")


def fingerprint_tree(root):
    """Content fingerprint of a tree, following symlinks.

    Returns {file_count, aggregate_sha256, files: {rel: sha256}} where the
    aggregate hashes the sorted "rel\\0sha" rows. Unreadable files get a
    stable UNREADABLE marker so they still participate in comparison.
    A directory whose LISTING fails refuses instead of being
    silently omitted (b7f6 t8).
    """
    files = {}
    for dirpath, dirnames, filenames in os.walk(
            root, followlinks=True,
            onerror=_refuse_enumeration_error):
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
    subs = (os.path.join(scratch, "home"),
            os.path.join(scratch, "home", ".codex"),
            # The plugin tree joins the guarded set (0126
            # t5-3): checking CODEX_HOME alone left its plugins
            # child free to resolve into another arm, where
            # marker migration later changed permissions.
            os.path.join(scratch, "home", ".codex", "plugins"),
            os.path.join(scratch, "repos"),
            os.path.join(scratch, "runs"),
            os.path.join(scratch, "attempts"),
            os.path.join(scratch, "prepared.json"),
            os.path.join(scratch, "results.json"))
    for p in (scratch,) + subs:
        assert_outside_live(p, live_codex)
    # Physical containment in the locked arm root (0126-1):
    # lying outside live ~/.codex is not enough — a linked
    # repos/home parent in a restored scratch once let task
    # cleanup delete another arm's workspace, an arm this
    # execution holds no lock on.
    for p in subs:
        _require_within_locked_scratch(p, scratch, "scratch path")


def acquire_scratch_lock(scratch, live_codex):
    """One execution owns a scratch root at a time (b7f6-3).

    Overlapping executions shared per-task workspaces and an
    older execution resuming after a newer one published could
    replace its manifest with an obsolete cohort. The lock is
    taken before any prior state is loaded and held through
    manifest and probe-home link publication; a second
    execution for the same root refuses. Returns the open lock
    file object (closing it releases the lock)."""
    import fcntl
    assert_scratch_outside_live(scratch, live_codex)
    os.makedirs(scratch, exist_ok=True)
    assert_outside_live(scratch, live_codex)
    lock_path = os.path.join(scratch, ".run-arm.lock")
    if os.path.islink(lock_path):
        os.unlink(lock_path)
    f = open(lock_path, "a+")
    try:
        fcntl.flock(f.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        f.close()
        raise SystemExit(
            f"refusing: another run_arm execution owns scratch "
            f"root {scratch} ({lock_path} is locked); overlapping "
            "executions share task workspaces and an older one "
            "can overwrite a newer published cohort. Wait for it "
            "to finish, or use a different --scratch.")
    return f


def release_scratch_lock(lock_file):
    import fcntl
    if lock_file is None:
        return
    try:
        fcntl.flock(lock_file.fileno(), fcntl.LOCK_UN)
    except Exception:
        pass
    try:
        lock_file.close()
    except Exception:
        pass


def _require_root_within_scratch(path, scratch, what):
    """Refuse an existing root that physically escapes scratch.

    A restored scratch whose `probe-homes` (or sessions) entry is
    a symlink to another tree once extended trust to whatever
    that tree held (b7f6 t3): `_is_within(copy, probe-homes)`
    followed the link for BOTH sides, so the check certified the
    outside location it was meant to exclude. Containment is
    therefore judged against the locked scratch root itself —
    its real path — before any root under it is trusted. A
    not-yet-created root resolves lexically under the scratch
    and passes; only an existing physical escape refuses."""
    if not scratch or not path:
        return
    if not os.path.lexists(path):
        return
    if not _is_within(path, scratch):
        raise SystemExit(
            f"refusing: {what} {path} resolves to "
            f"{os.path.realpath(path)}, outside the locked "
            f"scratch root {os.path.realpath(scratch)}; a linked "
            "or restored directory must not extend this arm's "
            "trust beyond its own scratch. Remove the link or "
            "use a fresh scratch.")


def _require_within_locked_scratch(path, scratch, what):
    """Canonical containment, existing or not yet created (0126-1).

    `os.path.realpath` resolves every existing symlink
    component (a linked `repos` parent included) and judges
    the remainder lexically, so a destination is confined to
    the locked arm root before anything is created, read or
    removed there — cleanup in particular: `shutil.rmtree`
    on a workspace that resolves outside the locked scratch
    would delete another arm's tree under no lock at all."""
    if not scratch or not path:
        return
    if not _is_within(path, scratch):
        raise SystemExit(
            f"refusing: {what} {path} resolves to "
            f"{os.path.realpath(path)}, outside the locked "
            f"scratch root {os.path.realpath(scratch)}; this "
            "arm may create, read or remove state only inside "
            "its own locked scratch. Remove the link or use a "
            "fresh scratch.")


def trusted_sessions_trees(scratch, prior=None, codex_home=None):
    """Sessions trees a rollout may certify from (b7f6-1/-2).

    The arm's own sessions (and archived sessions) under its
    CODEX_HOME, plus this scratch's published probe views —
    the immutable copies a prior manifest already certified,
    which are the evidence when a source file is gone. Trees
    that do not exist yet are still named (a fresh arm's
    rollouts will land under them); returns a list of absolute
    paths, [] when nothing trusted can be named."""
    trees = []
    homes = []
    if codex_home:
        homes.append(codex_home)
    if scratch:
        homes.append(os.path.join(scratch, "home", ".codex"))
    for ch in homes:
        _require_root_within_scratch(ch, scratch, "CODEX_HOME")
        for sub in ("sessions", "archived_sessions"):
            p = os.path.abspath(os.path.join(ch, sub))
            _require_root_within_scratch(p, scratch, "sessions root")
            if p not in trees:
                trees.append(p)
    if scratch:
        _require_root_within_scratch(
            os.path.join(scratch, "probe-homes"), scratch,
            "probe-homes root")
        trees.append(os.path.abspath(
            os.path.join(scratch, "probe-homes")))
    # No separate trust root is derived from a stored
    # `probe_home` path (b7f6 t4): this scratch's probe-homes
    # root above already covers every published view, judged
    # by real path against the locked scratch. A nested root
    # (the stored view's `.codex/sessions`) followed a link
    # inside the view for BOTH the tree and the file, so a
    # restored view pointing its sessions dir at another arm
    # admitted that arm's rollouts as this arm's evidence.
    return trees


def _is_within(path, root):
    """Realpath containment: `path` is `root` or lives under it."""
    try:
        return os.path.commonpath(
            [os.path.realpath(path), os.path.realpath(root)]) == \
            os.path.realpath(root)
    except (ValueError, TypeError):
        return False


def existing_trusted_trees(scratch, prior=None, codex_home=None):
    """Trusted trees to ENFORCE, or None (b7f6-1).

    Enforcement is gated on the arm's own sessions tree
    existing — the prepared-arm signal. A `probe-homes` dir
    alone (created by any earlier staging call in a synthetic
    scratch) is not an arm boundary; treating it as one would
    invalidate every not-yet-staged source on the next call.
    When the arm tree exists, existing published views join
    it so rebound copies (b7f6-2) stay inside the boundary."""
    homes = []
    if codex_home:
        homes.append(codex_home)
    if scratch:
        homes.append(os.path.join(scratch, "home", ".codex"))
    arm = []
    # A prepared CODEX_HOME is the arm boundary even when its
    # sessions directories are missing (0126 t4-4): a partial
    # scratch restore that lost `sessions` once dropped the
    # boundary entirely, so recovery judged another arm's
    # retained rollout with no containment check at all. The
    # expected roots are derived from the locked scratch and
    # enforced whether or not they currently exist; only a
    # scratch with no prepared home at all (synthetic callers)
    # keeps the unenforced legacy behavior.
    prepared = any(os.path.isdir(ch) for ch in homes)
    for ch in homes:
        _require_root_within_scratch(ch, scratch, "CODEX_HOME")
        for sub in ("sessions", "archived_sessions"):
            p = os.path.abspath(os.path.join(ch, sub))
            _require_root_within_scratch(p, scratch, "sessions root")
            if (prepared or os.path.isdir(p)) and p not in arm:
                arm.append(p)
    if not arm:
        return None
    out = list(arm)
    for t in trusted_sessions_trees(scratch, prior, codex_home):
        if os.path.isdir(t) and t not in out:
            out.append(t)
    return out


def _published_digest_name(copy):
    """Selection-digest directory naming a published copy, or None.

    Real published views live at
    `probe-homes/<24-hex digest>[-copied[-n]]/.codex/sessions/…`
    (see `build_probe_home`); the digest covers each copied
    file's task id, basename and content hash, in frozen
    order. A stored name of any other shape carries no digest
    to verify against."""
    if not copy:
        return None
    parts = str(copy).replace(os.sep, "/").split("/")
    for i, part in enumerate(parts[:-1]):
        if part == "probe-homes":
            name = parts[i + 1].split("-copied")[0]
            if len(name) == 24 and all(
                    c in "0123456789abcdef" for c in name):
                return name
            return None
    return None


def _published_selection_digest(prior, mapping, substitute_id=None,
                                substitute_ids=None):
    """Recompute the published selection digest, or None.

    Rows are taken in the manifest's own (frozen) task order,
    each from its published copy; a substituted row may
    instead supply its recorded source bytes — the one
    recovery lost copies admit, and only when those bytes
    reproduce the published digest exactly (0126-2). The
    COMPLETE set of lost copies substitutes together
    (0126 t3-1): verifying one row at a time made a
    multi-task restore unverifiable."""
    substitutes = set(substitute_ids or ())
    if substitute_id is not None:
        substitutes.add(substitute_id)
    rows = []
    tasks = [r for r in ((prior or {}).get("tasks") or [])
             if isinstance(r, dict)]
    ordered = [r["id"] for r in tasks if r.get("id") in mapping]
    ordered += [i for i in mapping if i not in ordered]
    if not ordered:
        return None
    by_id = {r.get("id"): r for r in tasks}
    for tid in ordered:
        path = mapping.get(tid)
        if tid in substitutes and not (
                path and os.path.isfile(path)):
            row = by_id.get(tid) or {}
            path = row.get("rollout_source") or row.get("rollout")
        if not path or not os.path.isfile(path):
            return None
        try:
            content = sha256_file(path)
        except Exception:
            return None
        base = os.path.basename(mapping.get(tid) or path)
        rows.append(f"{tid}\0{base}\0{content}")
    return sha256_bytes("\n".join(rows).encode())[:24]


def _reconstruct_published_mapping(prior, selection, declared_ids,
                                   declared_count, scratch):
    """Rebuild a lost published-copy map from its declared view.

    The view the manifest names (`probe_home`) holds one
    immutable copy per declared task under
    `.codex/sessions/<rollout basename>`; each declared task
    must resolve to that copy, the declared count must match,
    and the copies together must reproduce the view's
    selection digest. Anything else refuses (0126 t4-1): an
    unverifiable reconstruction cannot keep a known published
    outcome terminal, so no retry may proceed over it."""
    def _refuse(why):
        raise SystemExit(
            "refusing: published rollout copy map is absent "
            "or incomplete "
            f"but the manifest declares a published probe "
            f"view ({why}); its known published checker "
            "outcomes are terminal and must never become "
            "replaceable through their mutable sources. "
            "Restore the published probe view (or its rollout "
            "selection map) or use a fresh scratch.")

    probe_home = prior.get("probe_home")
    if scratch:
        if not (_is_within(os.path.join(scratch, "probe-homes"),
                           scratch)
                and _is_within(
                    probe_home,
                    os.path.join(scratch, "probe-homes"))):
            _refuse(f"declared view {probe_home} does not "
                    "resolve inside this arm's published probe "
                    "views under the locked scratch")
    ids = list(declared_ids or [])
    if isinstance(declared_count, int) and declared_count > 0 \
            and ids and len(ids) != declared_count:
        _refuse(f"declared {declared_count} published copies "
                f"but names {len(ids)} task(s) {ids!r}")
    by_id = {r.get("id"): r for r in (prior.get("tasks") or [])
             if isinstance(r, dict)}
    if not ids:
        ids = [r["id"] for r in (prior.get("tasks") or [])
               if isinstance(r, dict) and r.get("id")
               and isinstance(r.get("check_pass"), bool)]
    if isinstance(declared_count, int) and declared_count > 0 \
            and len(ids) != declared_count:
        _refuse(f"declared {declared_count} published copies "
                f"but only {len(ids)} task row(s) can name one")
    sessions = os.path.join(str(probe_home), ".codex", "sessions")
    mapping = {}
    for tid in ids:
        row = by_id.get(tid) or {}
        src = row.get("rollout_source") or row.get("rollout")
        if not src:
            _refuse(f"task {tid} names no rollout whose "
                    "basename identifies its published copy")
        copy = os.path.join(sessions, os.path.basename(str(src)))
        if not os.path.isfile(copy):
            _refuse(f"published copy for {tid} ({copy}) is "
                    "not present in the declared view")
        mapping[tid] = copy
    digest_name = _published_digest_name(
        next(iter(mapping.values()), None))
    computed = _published_selection_digest(prior, mapping)
    if digest_name is not None and computed != digest_name:
        _refuse(f"copies in probe-homes/{digest_name} "
                f"recompute to selection digest {computed!r}, "
                "not the digest the view is named by")
    return mapping


def rebind_published_rollout_copies(prior, scratch=None):
    """Point prior rows at their published copies (b7f6-2, t2).

    A binding row's evidence is the immutable copy the prior
    manifest published (`probe_home_rollout_files`): on EVERY
    retry the validated published copy is the authoritative
    observation, including when the original source still
    exists — a source that merely changed after publication
    (a session continued, appending a later user message)
    once displaced a known failure exactly as a deleted
    source did. The original path is retained as
    `rollout_source` provenance. A copy is trusted only for
    its recorded task mapping, and — when the locked scratch
    is known — only when it lives under that scratch's
    published views (`probe-homes`), so a stored path cannot
    import another arm's rollout as this task's evidence.
    Idempotent."""
    if not isinstance(prior, dict):
        return prior
    selection = prior.get("rollout_selection") or {}
    if not isinstance(selection, dict):
        selection = {}
    mapping = (selection.get("probe_home_rollout_files") or {})
    if not isinstance(mapping, dict):
        mapping = {}
    # EVERY map is validated against the declared view, not
    # only an empty one (0126 t5-1). An empty map is absence
    # of evidence, never evidence of absence (0126 t4-1) —
    # and a NONEMPTY partial map proved no safer: {"T01":
    # null}, or a valid older same-arm map naming only T02,
    # skipped reconstruction and again made a published
    # failure replaceable from its mutable (or deleted)
    # source. When the manifest declares a published view
    # (its digest home, declared valid/eligible tasks, a
    # published-copy count) and a row carries a known
    # checker outcome, the complete mapping is reconstructed
    # from that view and verified against its digest, task
    # ids and count; missing or null entries are filled from
    # it, an entry naming a different view refuses, and the
    # known outcome stays terminal either way.
    declared_count = selection.get("probe_home_rollout_count")
    declared_ids = (selection.get("valid_rollout_tasks")
                    or selection.get("probe_eligible_tasks")
                    or [])
    declares_view = bool(prior.get("probe_home")) and (
        (isinstance(declared_count, int)
         and declared_count > 0) or bool(declared_ids))
    known = [r for r in (prior.get("tasks") or [])
             if isinstance(r, dict)
             and isinstance(r.get("check_pass"), bool)]
    if declares_view and known:
        reconstructed = _reconstruct_published_mapping(
            prior, selection, declared_ids, declared_count,
            scratch)
        conflicts = []
        for tid in sorted(mapping, key=str):
            copy = mapping.get(tid)
            if not copy:
                continue
            if tid not in reconstructed:
                conflicts.append(
                    f"{tid} is not a task of the declared view")
            elif os.path.realpath(str(copy)) != \
                    os.path.realpath(reconstructed[tid]):
                conflicts.append(
                    f"{tid} names {copy}, not the declared "
                    f"view's copy {reconstructed[tid]}")
        if conflicts:
            raise SystemExit(
                "refusing: published rollout copy map does "
                "not verify against the manifest's declared "
                f"published probe view {prior.get('probe_home')} "
                f"({'; '.join(conflicts)}); a map drawn from a "
                "different view cannot certify — or silently "
                "drop — this view's known published checker "
                "outcomes, which are terminal. Restore the "
                "published probe view (or its rollout "
                "selection map) or use a fresh scratch.")
        mapping = reconstructed
        selection["probe_home_rollout_files"] = mapping
        prior["rollout_selection"] = selection
    elif not mapping:
        return prior
    _rows = [r for r in (prior.get("tasks") or [])
             if isinstance(r, dict) and mapping.get(r.get("id"))]
    # An invalid published mapping refuses BEFORE any mutable
    # source is considered (0126 t3-1): physical containment
    # (b7f6 t3) requires the probe-homes root itself to resolve
    # inside the locked scratch. Silently skipping an
    # out-of-arm copy kept the mutable source as a known
    # failure's evidence, and an attempt-2 pass replaced it.
    _skip_ids = set()
    for row in _rows:
        copy = mapping.get(row.get("id"))
        if scratch and not (
                _is_within(os.path.join(scratch, "probe-homes"),
                           scratch)
                and _is_within(
                    copy, os.path.join(scratch, "probe-homes"))):
            if isinstance(row.get("check_pass"), bool):
                raise SystemExit(
                    "refusing: published rollout copy mapping "
                    f"for {row.get('id')} ({copy}) does not "
                    "resolve inside this arm's published probe "
                    "views under the locked scratch; its known "
                    "published checker outcome (check_pass="
                    f"{row.get('check_pass')!r}) binds only to "
                    "an immutable published copy inside the "
                    "locked arm, never to its mutable source. "
                    "Restore the published probe view or use "
                    "a fresh scratch.")
            _skip_ids.add(row.get("id"))
    # Lost published copies of KNOWN observations restore as
    # one complete selection (0126 t3-1): every lost copy's
    # surviving bytes substitute together, the digest must
    # reproduce over that whole set, and the verified bytes
    # are materialized back into the immutable published
    # copies inside the locked arm. Rows then bind to those
    # copies (phase below), so source bytes after publication
    # — a session continuing with one more user message —
    # are irrelevant. Anything unverifiable refuses and
    # preserves the published result (0126-2).
    _missing = [r for r in _rows
                if r.get("id") not in _skip_ids
                and isinstance(r.get("check_pass"), bool)
                and not os.path.isfile(mapping.get(r.get("id")))]
    if _missing:
        # Every lost copy substitutes for the digest (an
        # unknown row's lost copy must not make the known
        # rows' restore unverifiable); all verified lost
        # copies are then materialized.
        _all_missing = [r for r in _rows
                        if r.get("id") not in _skip_ids
                        and not os.path.isfile(
                            mapping.get(r.get("id")))]
        _ids = {r.get("id") for r in _all_missing}
        _digests = {_published_digest_name(mapping.get(i))
                    for i in _ids}
        _computed = _published_selection_digest(
            prior, mapping, substitute_ids=_ids)
        if len(_digests) != 1 or None in _digests or \
                _computed != next(iter(_digests)):
            row = _missing[0]
            raise SystemExit(
                "refusing: published rollout copy for "
                f"{row.get('id')} ({mapping.get(row.get('id'))}) "
                "is missing and no surviving copy reproduces "
                "the published selection digest; its known "
                "published checker outcome (check_pass="
                f"{row.get('check_pass')!r}) is terminal and "
                "must never become replaceable through a "
                "partial restore. Restore the published probe "
                "view or use a fresh scratch.")
        _digest_name = next(iter(_digests))
        # Restored bytes are installed only after they pass
        # digest verification in PRIVATE staging (0126 t4-3):
        # copying straight onto the published path and only
        # then checking the digest left a source append made
        # during copying installed for every reader of the
        # existing manifest — and poisoned the next retry,
        # whose intact survivor could no longer displace the
        # unverified bytes. On refusal the published view is
        # untouched: missing copies stay missing.
        _staged_map = dict(mapping)
        _restores = []
        _staging_dirs = []
        try:
            for row in _all_missing:
                copy = mapping.get(row.get("id"))
                survivor = row.get("rollout_source") or \
                    row.get("rollout")
                if "rollout_source" not in row and survivor:
                    row["rollout_source"] = survivor
                if scratch and survivor and \
                        os.path.isfile(survivor):
                    os.makedirs(os.path.dirname(copy),
                                exist_ok=True)
                    # Stage beside (never inside) the sessions
                    # tree, so even an orphaned staging copy is
                    # invisible to the frozen scanner.
                    _staging_dir = tempfile.mkdtemp(
                        dir=os.path.dirname(
                            os.path.dirname(copy)),
                        prefix=".restore-staging-")
                    _staging_dirs.append(_staging_dir)
                    staged = os.path.join(
                        _staging_dir, os.path.basename(copy))
                    shutil.copyfile(survivor, staged)
                    _staged_map[row.get("id")] = staged
                    _restores.append((staged, copy))
            if scratch and _published_selection_digest(
                    prior, _staged_map) != _digest_name:
                raise SystemExit(
                    "refusing: restored published rollout "
                    f"bytes for probe-homes/{_digest_name} do "
                    "not reproduce their published selection "
                    "digest in staging (a source may have "
                    "changed while copying); nothing was "
                    "installed at the published path. Restore "
                    "the correct source bytes and retry, or "
                    "use a fresh scratch.")
            for staged, copy in _restores:
                if os.path.islink(copy):
                    os.unlink(copy)
                os.replace(staged, copy)
        finally:
            for _staging_dir in _staging_dirs:
                shutil.rmtree(_staging_dir, ignore_errors=True)
        # The digest must now reproduce over the restored
        # immutable copies themselves, with no substitution.
        if scratch and _published_selection_digest(
                prior, mapping) != _digest_name:
            raise SystemExit(
                "refusing: restored published rollout copies "
                f"under probe-homes/{_digest_name} do not "
                "reproduce their published selection digest; "
                "unverifiable published bytes cannot certify "
                "the outcome the manifest published. Restore "
                "the published probe view or use a fresh "
                "scratch.")
    _digest_cache = {}
    for row in _rows:
        if row.get("id") in _skip_ids:
            continue
        src = row.get("rollout")
        copy = mapping.get(row.get("id"))
        if not copy:
            continue
        if not os.path.isfile(copy):
            # Only unknown observations reach here (known ones
            # restored or refused above): nothing terminal
            # binds to the lost copy.
            if not scratch and isinstance(
                    row.get("check_pass"), bool):
                # No locked arm to materialize into (synthetic
                # callers only; production always passes the
                # scratch): keep the verified survivor binding.
                survivor = row.get("rollout_source") or \
                    row.get("rollout")
                if survivor and os.path.isfile(survivor):
                    row["rollout"] = survivor
                    row["rollout_from_published_copy"] = True
            continue
        # The copy's bytes must reproduce the published
        # selection digest before they are anyone's evidence
        # (0126-2), judged once per manifest here.
        digest_name = _published_digest_name(copy)
        if digest_name is not None:
            if digest_name not in _digest_cache:
                _digest_cache[digest_name] = \
                    _published_selection_digest(prior, mapping)
            computed = _digest_cache[digest_name]
            # A digest that cannot be ESTABLISHED (recomputed
            # None — a missing or unreadable copy) refuses
            # exactly as a mismatching one (0126 t2-1):
            # unverified bytes are no row's evidence.
            if computed != digest_name:
                raise SystemExit(
                    "refusing: published rollout copies under "
                    f"probe-homes/{digest_name} do not "
                    f"reproduce their published selection "
                    f"digest (recomputed {computed!r}); a "
                    "changed or unverifiable published copy "
                    "cannot certify the outcome the manifest "
                    "published. Restore the published probe "
                    "view or use a fresh scratch.")
        if src and os.path.realpath(src) == os.path.realpath(copy):
            continue
        if "rollout_source" not in row:
            row["rollout_source"] = src
        row["rollout"] = copy
        row["rollout_from_published_copy"] = True
    return prior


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


def safe_write_json_exclusive(path, obj, live_codex):
    """Create `path` once; never overwrite an existing record (t6).

    Attempt records are audit history: a retry after a failed
    manifest publication must not replace the previous attempt's
    observations. The write lands through a same-directory temp
    file hard-linked into place, so an existing destination (or a
    planted symlink at it) refuses instead of being followed."""
    ap = os.path.abspath(path)
    parent = os.path.dirname(ap)
    if parent:
        os.makedirs(parent, exist_ok=True)
        assert_outside_live(parent, live_codex)
    assert_outside_live(ap, live_codex)
    if os.path.lexists(ap):
        raise SystemExit(
            f"refusing: attempt record {ap} already exists; attempt "
            "records are created exclusively and never overwritten. "
            "Allocate the next attempt number instead.")
    data = json.dumps(obj, indent=1).encode("utf-8")
    fd, tmp = tempfile.mkstemp(dir=parent or ".", prefix=".run_arm-")
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(data)
        try:
            os.link(tmp, ap)
        except FileExistsError:
            raise SystemExit(
                f"refusing: attempt record {ap} already exists; "
                "attempt records are created exclusively and never "
                "overwritten.")
    finally:
        if os.path.exists(tmp):
            os.unlink(tmp)
    return ap


def _attempt_file_number(name):
    if name.startswith("attempt-") and name.endswith(".json"):
        mid = name[len("attempt-"):-len(".json")]
        if mid.isdigit():
            return int(mid)
    return None


def discover_attempt_records(scratch):
    """Attempt summaries from the on-disk attempt files (4139 t6).

    Includes attempts whose final manifest publication failed —
    exactly the records `results.json` cannot name yet — in
    attempt order."""
    out = []
    d = os.path.join(scratch, "attempts")
    _require_root_within_scratch(d, scratch, "attempts root")
    names = _listdir_refusing(d, "attempt records")
    for name in names:
        n = _attempt_file_number(name)
        if n is None:
            continue
        rec = {"attempt": n, "file": os.path.join("attempts", name)}
        # Each record FILE is validated like its directory
        # (0126 t2-6): a linked record resolving outside the
        # locked scratch must refuse before it is opened, not
        # supply another arm's attempt history.
        _require_within_locked_scratch(
            os.path.join(d, name), scratch, "attempt record")
        try:
            with open(os.path.join(d, name)) as f:
                doc = json.load(f)
        except Exception:
            doc = {}
        if isinstance(doc, dict):
            for k in ("task_ids", "pin_verified", "config_fingerprint",
                      "started", "finished"):
                if k in doc:
                    rec[k] = doc[k]
        out.append(rec)
    out.sort(key=lambda r: r["attempt"])
    return out


def next_attempt_number(scratch, prior_attempts=None, prior_attempt=None):
    """Next attempt id, independent of the last published manifest.

    Deriving it from `results.json` alone reused the number of an
    attempt whose manifest write had failed, overwriting its
    record (4139 t6). On-disk attempt files count too."""
    seen = [0]
    for a in (prior_attempts or []):
        if isinstance(a, dict) and isinstance(a.get("attempt"), int):
            seen.append(a["attempt"])
    if isinstance(prior_attempt, int):
        seen.append(prior_attempt)
    for rec in discover_attempt_records(scratch):
        seen.append(rec["attempt"])
    return max(seen) + 1


def recover_unpublished_binding_cohort(scratch, prior, order,
                                       pin=None):
    """Fold completed-but-unpublished attempts into the cohort.

    An attempt whose `results.json` publication failed keeps its
    exclusive attempt record, but its rows are in no manifest
    (4139 t7): taking binding rows solely from the old manifest
    let a later passing retry discard its known failure.
    Attempts numbered after the last published manifest attempt
    are recovered in order here — before another retry launches
    — through the same probe-eligibility, replaceability,
    ownership (at merge) and config-fingerprint checks as a
    published merge. A record whose selection cannot be
    reconstructed (unreadable, or carrying no task rows) refuses
    instead of publishing a verdict.

    Recovery re-verifies, never trusts, the stored record
    (4139 t8): task rows must be exactly the declared
    `task_ids`, per-row pin/fingerprint stamps must agree with
    the attempt record's own claims, and the cohort's pin +
    fingerprint provenance is returned alongside its rows so a
    later manifest can never relabel — e.g. certify an unpinned
    cohort as pin-verified — rows it recovered."""
    # A previously published row is rebound to its immutable
    # published copy first (b7f6-2, t2): the copy — not a
    # missing OR CHANGED source — is its evidence, and only a
    # copy under this scratch's published views is trusted.
    rebind_published_rollout_copies(prior, scratch=scratch)
    current = list((prior or {}).get("tasks") or [])
    # Previously published ids must be unique frozen-roster
    # members (b7f6-8): an off-roster row inflates task success
    # without contributing a measured rollout.
    roster = set(order or [])
    prior_ids = [r.get("id") if isinstance(r, dict) else None
                 for r in current]
    if len(set(prior_ids)) != len(prior_ids) or \
            any(i not in roster for i in prior_ids):
        raise SystemExit(
            "refusing: previously published manifest carries "
            f"task ids {prior_ids!r} that are not unique members "
            f"of the frozen roster {sorted(roster)!r}; its "
            "cohort cannot be reconstructed. Restore the "
            "manifest or use a fresh scratch.")
    annotate_probe_eligibility(current)
    published_no = 0
    if isinstance((prior or {}).get("attempt"), int):
        published_no = prior["attempt"]
    else:
        for a in ((prior or {}).get("attempts") or []):
            if isinstance(a, dict) and isinstance(a.get("attempt"),
                                                  int):
                published_no = max(published_no, a["attempt"])
    current_fp = (prior or {}).get("config_fingerprint")
    current_pin = (prior or {}).get("pin_verified")
    # The cohort's active layer travels with its fingerprint
    # (b7f6 t4): a recovered attempt whose rows supersede the
    # prior cohort supersedes its layer too (see below).
    current_active_layer = (prior or {}).get("active_layer")
    # The prior manifest's pin claim AND its published active
    # layer must verify against its own fingerprint before any
    # of them is used as cohort provenance (b7f6 t4/t5): a
    # manifest whose rows and fingerprint describe B while its
    # layer still describes A otherwise republishes A's layer
    # unchanged through every rejected retry.
    _prior_problem = _affirmative_pin_problem(current_pin, current_fp) \
        or _active_layer_fingerprint_problem(current_active_layer,
                                             current_fp)
    if _prior_problem:
        raise SystemExit(
            "refusing: previously published manifest pin/layer "
            f"claim contradicts its own fingerprint "
            f"({_prior_problem}); its configuration provenance "
            "cannot be reconstructed. Restore the manifest or "
            "use a fresh scratch.")
    # Cohort label provenance (b7f6-4): arm/model/effort and the
    # measurement start of the selected observations, so a wholly
    # rejected retry cannot relabel them with its own.
    current_labels = {k: (prior or {}).get(k)
                      for k in ("arm", "model", "effort", "started")}
    # Trusted sessions trees for this scratch (b7f6-1), enforced
    # when they exist on disk (a real prepared arm); synthetic
    # callers without a prepared home keep filename/prompt checks.
    sessions_tree_arg = existing_trusted_trees(scratch, prior)
    recovered, superseded, rejected = [], [], []
    d = os.path.join(scratch, "attempts")
    _require_root_within_scratch(d, scratch, "attempts root")
    names = _listdir_refusing(d, "attempt records")
    for name in names:
        n = _attempt_file_number(name)
        if n is None or n <= published_no:
            continue
        path = os.path.join(d, name)
        # File-level containment (0126 t2-6), before opening.
        _require_within_locked_scratch(path, scratch,
                                       "attempt record")
        try:
            with open(path) as f:
                doc = json.load(f)
        except Exception as e:
            raise SystemExit(
                f"refusing: unpublished attempt record {path} "
                f"cannot be read ({type(e).__name__}); its known "
                "observations cannot be recovered, so no retry "
                "may publish a verdict over them. Restore the "
                "record or use a fresh scratch.")
        doc_tasks = doc.get("tasks") if isinstance(doc, dict) \
            else None
        if not isinstance(doc_tasks, list) or \
                any(not isinstance(r, dict) or "id" not in r
                    for r in doc_tasks):
            raise SystemExit(
                f"refusing: unpublished attempt record {path} "
                "carries no reconstructable task rows; its known "
                "observations cannot be recovered, so no retry "
                "may publish a verdict over them. Restore the "
                "record or use a fresh scratch.")
        if doc.get("attempt") not in (None, n):
            raise SystemExit(
                f"refusing: attempt record {path} names attempt "
                f"{doc.get('attempt')!r}, not {n}; its selection "
                "cannot be reconstructed.")
        # Declared-task exactness (4139 t8): a record that
        # declares T10 but carries no T10 row — or a duplicate,
        # or an unexpected row — cannot reconstruct the
        # attempt's observations. Tolerating the gap silently
        # removed a known paired failure from the cohort.
        declared = doc.get("task_ids")
        row_ids = [r["id"] for r in doc_tasks]
        if not isinstance(declared, list) or \
                any(not isinstance(t, str) for t in declared) or \
                len(set(declared)) != len(declared) or \
                sorted(row_ids) != sorted(declared):
            raise SystemExit(
                f"refusing: unpublished attempt record {path} "
                f"declares task_ids {declared!r} but carries "
                f"task rows {row_ids!r}; one reconstructable row "
                "per declared task is required, so no retry may "
                "publish a verdict over this record. Restore the "
                "record or use a fresh scratch.")
        # Frozen-roster membership (b7f6-8): declared exactness
        # against the record's own rows is not enough — an
        # off-roster task (T11) counted its success without a
        # measured rollout in the frozen cohort.
        outside = [t for t in declared if t not in roster]
        if outside:
            raise SystemExit(
                f"refusing: unpublished attempt record {path} "
                f"declares tasks {outside!r} outside the frozen "
                f"roster {sorted(roster)!r}; its observations "
                "cannot join the measured cohort. Restore the "
                "record or use a fresh scratch.")
        # Per-row stamps must agree with the record's own
        # pin/fingerprint claims (4139 t8): a row measured
        # under a different configuration than its record
        # asserts has no reconstructable provenance.
        doc_fp = _fingerprint_value(doc.get("config_fingerprint"))
        # The record's pin claim — and any stored active
        # layer — must verify against its own fingerprint
        # before its rows are used (b7f6 t4): a record
        # claiming pin_verified over an unpinned fingerprint
        # contains direct evidence against its own claim.
        # An affirmative claim anywhere in the record (its own
        # stamp or a row's) needs the record's verifiable core
        # (b7f6 t6); digest-only row stamps stay supported
        # underneath such a core.
        _doc_claim = True if (
            doc.get("pin_verified") is True
            or any(r.get("pin_verified") is True
                   for r in doc_tasks)) \
            else doc.get("pin_verified")
        _doc_problem = _affirmative_pin_problem(
            _doc_claim, doc.get("config_fingerprint")) \
            or _active_layer_fingerprint_problem(
                doc.get("active_layer"),
                doc.get("config_fingerprint"))
        if _doc_problem:
            raise SystemExit(
                f"refusing: unpublished attempt record {path} "
                f"contradicts its own fingerprint ({_doc_problem}); "
                "its configuration provenance cannot be "
                "reconstructed. Restore the record or use a "
                "fresh scratch.")
        # Fresh-verification parity for the pinned skills
        # (b7f6 t8): an affirmative record must prove its
        # measured pinned subset matched its control — from
        # its hashed core, or (older records) a matching
        # retained execute snapshot — never on trust.
        _skills_problem = _recovered_pinned_skills_problem(
            doc.get("config_fingerprint"), scratch, pin=pin) \
            if _doc_claim else None
        if _skills_problem:
            raise SystemExit(
                f"refusing: unpublished attempt record {path} "
                f"cannot certify its pinned skill files "
                f"({_skills_problem}); recovery applies the "
                "same verification as a fresh run. Restore "
                "the record/snapshot, re-run its tasks in a "
                "fresh attempt, or use a fresh scratch.")
        # Pilot validity in recovery (0126-5): a pinned
        # record's CONTRIBUTORS need launch-setting evidence
        # — known checker results AND probe-eligible rows
        # with an unknown checker, which still enter the
        # pinned firing denominator (0126 t3-3). A rollout
        # that recorded a sandbox or approval policy
        # contradicting the protocol (the invalidated
        # workspace-write pilot), or no rollout at all, can
        # never count as a pinned observation, however its
        # checkers scored; evidence is read only from the
        # row's own arm/thread/task rollout (0126 t3-2).
        annotate_probe_eligibility(doc_tasks)
        if _doc_claim:
            for r in doc_tasks:
                if not _row_is_pinned_contributor(r):
                    continue
                _launch_problem = _row_launch_settings_problem(
                    r, require_evidence=True,
                    sessions_tree=sessions_tree_arg)
                if _launch_problem:
                    raise SystemExit(
                        f"refusing: unpublished attempt record "
                        f"{path} row {r['id']} cannot certify "
                        f"its pinned observation "
                        f"({_launch_problem}); sandbox-invalid "
                        "or unevidenced outcomes — known checker "
                        "or probe-eligible unknown checker — "
                        "never count as pinned observations. "
                        "Re-run its tasks in a fresh attempt "
                        "or use a fresh scratch.")
        for r in doc_tasks:
            row_fp = _fingerprint_value(r.get("config_fingerprint"))
            if row_fp is not None and doc_fp is not None \
                    and row_fp != doc_fp:
                raise SystemExit(
                    f"refusing: unpublished attempt record {path} "
                    f"row {r['id']} is stamped config fingerprint "
                    f"{str(row_fp)[:12]} but the record claims "
                    f"{str(doc_fp)[:12]}; its configuration "
                    "provenance cannot be reconstructed. Restore "
                    "the record or use a fresh scratch.")
            if "pin_verified" in r and "pin_verified" in doc and \
                    bool(r["pin_verified"]) != \
                    bool(doc["pin_verified"]):
                raise SystemExit(
                    f"refusing: unpublished attempt record {path} "
                    f"row {r['id']} is stamped pin_verified="
                    f"{r['pin_verified']!r} but the record claims "
                    f"{doc['pin_verified']!r}; its configuration "
                    "provenance cannot be reconstructed. Restore "
                    "the record or use a fresh scratch.")
        annotate_probe_eligibility(doc_tasks)
        replaceable = retry_replaceable_ids(
            current, order, sessions_tree=sessions_tree_arg) \
            if current else set()
        merged = merge_attempt_rows(
            current, doc_tasks, order,
            prior_fingerprint=current_fp,
            new_fingerprint=doc.get("config_fingerprint"),
            replaceable_ids=replaceable,
            sessions_tree=sessions_tree_arg)
        if any(r is t for r in merged["selected"] for t in doc_tasks):
            current_fp = doc.get("config_fingerprint", current_fp)
            current_pin = doc.get("pin_verified", current_pin)
            # Only THIS configuration's layer may be
            # republished with its fingerprint (b7f6 t4): the
            # attempt's own measured layer when it stored one,
            # else only the fields its fingerprint supports.
            current_active_layer = doc.get("active_layer") \
                if isinstance(doc.get("active_layer"), dict) \
                else _active_layer_from_fingerprint(
                    doc.get("config_fingerprint"))
            for k in ("arm", "model", "effort"):
                if doc.get(k) is not None:
                    current_labels[k] = doc[k]
            starts = [s for s in (current_labels.get("started"),
                                  doc.get("started")) if s]
            if starts:
                current_labels["started"] = min(starts)
        current = merged["selected"]
        superseded.extend(merged["superseded"])
        rejected.extend(merged["rejected"])
        recovered.append(n)
    return {"tasks": current, "recovered_attempts": recovered,
            "superseded": superseded, "rejected": rejected,
            # Cohort configuration provenance (4139 t8): what
            # the selected rows were actually measured under —
            # the prior manifest's values, superseded by a
            # recovered attempt's only when its rows entered
            # the cohort. `active_layer` follows the same rule
            # (b7f6 t4): the selected fingerprint's own layer,
            # never an earlier configuration's.
            "pin_verified": current_pin,
            "config_fingerprint": current_fp,
            "active_layer": current_active_layer,
            # Cohort labels (b7f6-4), same provenance rule.
            "arm": current_labels.get("arm"),
            "model": current_labels.get("model"),
            "effort": current_labels.get("effort"),
            "started": current_labels.get("started")}


def resolve_execute_settings(manifest, arm=None, model=None, effort=None,
                             pin=None, require_recorded_pin=False):
    """Effective arm/model/effort for execute: the PREPARED values.

    A CLI value that disagrees with prepared.json refuses (4139 turn-2
    F3: execute once relabelled a prepared stage1 arm as "before" and
    ran --effort low while still reporting pin_verified). When the pin
    names model/effort, the prepared settings must match it too.
    """
    if pin is not None and not pin:
        raise SystemExit(
            "refusing: an empty pin document checks no BEFORE "
            "input; it cannot certify execute settings. Supply "
            "a complete pin or run --no-pin.")
    if pin:
        _conflict = _skills_aggregate_conflict(pin)
        if _conflict:
            raise SystemExit(
                f"refusing: execute control pin {_conflict}; "
                "verification and fingerprinting would use "
                "different skills trees. Supply a pin whose "
                "summary agrees with its skills map.")
        _launch_problem = _pin_launch_settings_problem(pin)
        if _launch_problem:
            raise SystemExit(
                f"refusing: execute control pin "
                f"{_launch_problem}; it cannot certify "
                "execute settings. Supply the genuine "
                "control pin or run --no-pin.")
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
        # The execute pin must be the pin recorded at prepare
        # time (b7f6 t5): model/effort agree across different
        # control pins, so a retry could swap e.g. the committed
        # pin for an empty-skills pin over the same home and
        # re-attribute the whole stage layer as additions.
        # Execute-phase prepared metadata is distinguished from
        # the plain settings the prepare phase passes (b7f6
        # t7): prepare_home always records prepared-only keys
        # beside its pin, so a manifest carrying any of them is
        # a prepared.json — and one whose pin field was omitted
        # records NO control and must refuse, never fall through
        # to certifying the execute pin by default. The CLI
        # execute path also passes require_recorded_pin.
        _prepared_keys = ("pin", "home", "codex_home", "scratch",
                          "config_sha256", "prepared_at",
                          "skills_fingerprint", "skills_source",
                          "agents_sha256", "agents_source",
                          "task_repos", "extra_config", "live_skills")
        _is_prepared = require_recorded_pin or (
            isinstance(manifest, dict)
            and any(k in manifest for k in _prepared_keys))
        if _is_prepared:
            if not isinstance(manifest, dict) or "pin" not in manifest:
                raise SystemExit(
                    "refusing: prepared.json records no control "
                    "pin field, so an execute pin cannot certify "
                    "a base whose recorded control is absent; a "
                    "restored manifest with less evidence must "
                    "not certify a control the intact manifest "
                    "rejects. Re-run --prepare-only with the "
                    "pin, or run --no-pin for a non-comparable "
                    "diagnostic.")
            if not manifest.get("pin"):
                raise SystemExit(
                    "refusing: prepared.json records no control "
                    "pin, so an execute pin cannot certify a base "
                    "prepared without it. Re-run --prepare-only "
                    "with the pin, or run --no-pin for a "
                    "non-comparable diagnostic.")
            _prep_conflict = _skills_aggregate_conflict(
                manifest["pin"])
            if _prep_conflict:
                raise SystemExit(
                    "refusing: pin recorded at prepare time in "
                    f"prepared.json {_prep_conflict}; it does "
                    "not identify one control. Re-run "
                    "--prepare-only with a consistent pin.")
            prepared_id = _control_pin_identity(manifest["pin"])
            # A recorded pin missing an identity field refuses
            # (b7f6 t7): the absent field is never defaulted to
            # the execute pin's value. The prepared summary
            # records exactly these two digests.
            _missing_id = [k for k in ("agents_sha256",
                                       "skills_aggregate_sha256")
                           if not _is_sha256(
                               (prepared_id or {}).get(k))]
            if _missing_id:
                raise SystemExit(
                    "refusing: pin recorded at prepare time in "
                    "prepared.json is missing control identity "
                    f"field(s) {', '.join(_missing_id)}; it "
                    "does not identify one control. Re-run "
                    "--prepare-only with a complete pin.")
            execute_id = _control_pin_identity(pin)
            changed = [k for k in ("agents_sha256",
                                   "skills_aggregate_sha256")
                       if (prepared_id or {}).get(k) !=
                       (execute_id or {}).get(k)]
            if changed:
                raise SystemExit(
                    "refusing: execute control pin disagrees "
                    "with the pin recorded at prepare time in "
                    f"prepared.json ({', '.join(changed)}); a "
                    "retry under a different control pin measures "
                    "against a different BEFORE control. Restore "
                    "the prepared pin, or re-prepare under the "
                    "new pin in a fresh scratch.")
    return out


def _fingerprint_value(v):
    if isinstance(v, dict):
        return v.get("fingerprint_sha256")
    return v


def _skills_aggregate_conflict(pin):
    """Top-level summary aggregate vs nested skills aggregate.

    A full pin carries its aggregate inside `skills` (the hash
    of its file map, checked by `validate_pin` and used by the
    in-home verifier); a prepared/canonical summary carries it
    at the top level. A document carrying BOTH with different
    values (b7f6 t6) made verification use one tree while
    fingerprinting and the prepare check used the other."""
    if not isinstance(pin, dict):
        return None
    top = pin.get("skills_aggregate_sha256")
    skills = pin.get("skills")
    nested = skills.get("aggregate_sha256") \
        if isinstance(skills, dict) else None
    if top is not None and nested is not None and top != nested:
        return (f"skills_aggregate_sha256 {top} conflicts with "
                f"skills.aggregate_sha256 {nested}")
    return None


def _control_pin_identity(pin):
    """Canonical identity of one BEFORE control pin (b7f6 t5).

    Accepts a full pin document, the summary `prepare_home`
    records in prepared.json, or an already-canonical identity.
    The skills aggregate is itself a hash of the pin's file map
    (`validate_pin`), so these four fields identify the control
    a pin-verified run was compared against. A full pin's
    identity derives from its validated NESTED skills map
    (b7f6 t6); the top-level summary field is used only when
    no nested map is present (prepared/canonical summaries)."""
    if not isinstance(pin, dict) or not pin:
        return None
    skills = pin.get("skills")
    aggregate = skills.get("aggregate_sha256") \
        if isinstance(skills, dict) else None
    if aggregate is None:
        aggregate = pin.get("skills_aggregate_sha256")
    return {"agents_sha256": pin.get("agents_sha256"),
            "skills_aggregate_sha256": aggregate,
            "model": pin.get("model"), "effort": pin.get("effort")}


def _control_pin_sha256(pin):
    identity = _control_pin_identity(pin)
    if identity is None:
        return None
    return sha256_bytes(
        json.dumps(identity, sort_keys=True).encode())


def _complete_control_identity(pin):
    """Normalized identity iff every control field is present.

    A current-format core produced with pin=None carries
    control_pin=None (b7f6 t7); a dict carrying null fields is
    the same absence one level down. Neither identifies a
    control, so neither can support an affirmative pin claim.
    Returns the canonical identity, or None when incomplete."""
    identity = _control_pin_identity(pin)
    if identity is None:
        return None
    # Stored control digests must BE SHA-256 values (b7f6 t8):
    # recovery once accepted the literal string "unknown" as
    # skills_aggregate_sha256, a digest no measured tree could
    # ever be compared against.
    for key in ("agents_sha256", "skills_aggregate_sha256"):
        if not _is_sha256(identity.get(key)):
            return None
    for key in ("model", "effort"):
        value = identity.get(key)
        if not isinstance(value, str) or not value.strip():
            return None
    return identity


def _pin_fingerprint_problem(pin_claim, fp):
    """Contradiction between a pin claim and its fingerprint.

    A fingerprint core is computed over `pin_verified` itself
    (b7f6 t4): a claim that disagrees with the core — or a core
    edited to claim the pin while keeping the unpinned hash —
    is direct evidence the record does not describe the run
    it certifies. Bare fingerprint strings (legacy/synthetic
    stamps) carry no core and make no claim here.

    A STRUCTURED core (one carrying any hashed field) must be
    complete and rehash to its own digest before it can support
    a pin claim (b7f6 t5): deleting only `pin_verified` from a
    full unpinned core once skipped both the pin comparison and
    the digest check. New cores also hash the control pin's
    identity; complete pre-t5 cores (no control-pin fields)
    still verify under their own hashed shape as genuine legacy
    records — they can never merge with a new attempt anyway,
    because their digest cannot equal a control-pin digest.

    Current-format cores (control fields present) claiming the
    pin need a COMPLETE non-null control identity (b7f6 t7):
    control_pin=None with a matching null digest rehashed
    cleanly and certified no control at all. Their measured
    AGENTS bytes must also equal that control's (and carry no
    override): a core fingerprinted from different bytes than
    the verifier checked once published pin_verified over
    instructions its own manifest showed were not BEFORE's."""
    if not isinstance(fp, dict):
        return None
    if pin_claim is not None and "pin_verified" in fp and \
            bool(pin_claim) != bool(fp["pin_verified"]):
        return (f"pin_verified={pin_claim!r} != fingerprint "
                f"pin_verified={fp['pin_verified']!r}")
    if not any(k in fp for k in ("effective_inputs", "arm", "model",
                                  "effort", "control_pin",
                                  "control_pin_sha256")):
        return None
    missing = [k for k in ("pin_verified", "effective_inputs",
                           "arm", "model", "effort",
                           "fingerprint_sha256") if k not in fp]
    if missing:
        return (f"incomplete fingerprint core (missing "
                f"{', '.join(missing)}) cannot support a pin claim")
    hashed = {"pin_verified": bool(fp["pin_verified"]),
              "effective_inputs": fp["effective_inputs"],
              "arm": fp["arm"], "model": fp["model"],
              "effort": fp["effort"]}
    if "control_pin" in fp or "control_pin_sha256" in fp:
        if "control_pin" not in fp or \
                "control_pin_sha256" not in fp:
            return ("incomplete fingerprint core (missing control "
                    "pin identity) cannot support a pin claim")
        _conflict = _skills_aggregate_conflict(fp["control_pin"])
        if _conflict:
            return f"control_pin {_conflict}"
        if _control_pin_sha256(fp["control_pin"]) != \
                fp["control_pin_sha256"]:
            return ("control_pin does not hash to its own "
                    "control_pin_sha256")
        _affirmative = bool(pin_claim) or bool(fp.get("pin_verified"))
        if _affirmative:
            _identity = _complete_control_identity(
                fp["control_pin"])
            if _identity is None or \
                    not fp["control_pin_sha256"]:
                return ("current-format fingerprint core claims "
                        "pin_verified but carries no complete "
                        "non-null control pin identity (control_pin="
                        f"{fp['control_pin']!r}); a null control "
                        "cannot certify a pinned cohort")
            for _key in ("model", "effort"):
                if fp.get(_key) is not None and \
                        _identity[_key] != fp[_key]:
                    return (f"control_pin {_key}="
                            f"{_identity[_key]!r} != measured "
                            f"{fp[_key]!r}")
            _inputs = fp.get("effective_inputs")
            _inputs = _inputs if isinstance(_inputs, dict) \
                else {}
            if _inputs.get("agents_sha256") != \
                    _identity["agents_sha256"]:
                return (f"measured agents_sha256="
                        f"{_inputs.get('agents_sha256')!r} != "
                        f"control_pin agents_sha256="
                        f"{_identity['agents_sha256']!r}; the "
                        "fingerprinted instructions are not the "
                        "control's bytes")
            if _inputs.get("agents_override_sha256") is not None:
                return ("measured agents_override_sha256 is "
                        "present, so the effective instructions "
                        "are not the control_pin AGENTS.md bytes")
            # The measured PINNED SUBSET of the skills tree
            # must equal the control (b7f6 t8), exactly as
            # fresh verification requires: comparing only the
            # measured AGENTS bytes let recovery certify a
            # pinned router/SKILL.md replaced between an older
            # runner's verifier and snapshot reads. The whole
            # measured skills aggregate may exceed the control
            # (stage additions); the pinned subset may not.
            if "pinned_skills_aggregate_sha256" in _inputs:
                _pinned = _inputs[
                    "pinned_skills_aggregate_sha256"]
                if not _is_sha256(_pinned) or _pinned != \
                        _identity["skills_aggregate_sha256"]:
                    return (
                        "measured pinned_skills_aggregate_sha256="
                        f"{_pinned!r} != control_pin "
                        "skills_aggregate_sha256="
                        f"{_identity['skills_aggregate_sha256']!r}"
                        "; the fingerprinted pinned skill files "
                        "are not the control's bytes")
        hashed["control_pin_sha256"] = fp["control_pin_sha256"]
    if sha256_bytes(json.dumps(hashed, sort_keys=True).encode()) \
            != fp["fingerprint_sha256"]:
        return ("fingerprint core does not hash to its own "
                "fingerprint_sha256")
    return None


def _affirmative_pin_problem(pin_claim, fp):
    """An AFFIRMATIVE pin claim needs a verifiable core (t6).

    `_pin_fingerprint_problem` judges contradictions and the
    completeness of a structured core, but a bare digest string
    or a digest-only object makes no claim there — so the same
    unpinned digest, stored without its core, once certified a
    pinned cohort on record+row stamps alone. A digest can
    identify a row's parent attempt; it cannot by itself
    establish that the attempt was pinned. Complete historical
    cores (including pre-control-pin shapes that rehash) stay
    verifiable; unpinned claims need no core."""
    problem = _pin_fingerprint_problem(pin_claim, fp)
    if problem:
        return problem
    if not pin_claim:
        return None
    if not isinstance(fp, dict) or not any(
            k in fp for k in ("effective_inputs", "arm", "model",
                              "effort", "control_pin",
                              "control_pin_sha256")):
        return ("digest-only fingerprint (no verifiable core) "
                "cannot support a pin claim")
    return None


def _pinned_skills_aggregate(files, pin):
    """Aggregate of the measured PINNED SUBSET of a file map.

    Rows are formatted exactly as the pin's own skills
    aggregate (`validate_pin`): `"<rel under skills/>\0<sha>"`
    sorted, one per pinned file, the measured hash from THIS
    capture (a missing pinned file contributes a MISSING
    marker, which can never equal the control). Returns None
    when the pin carries no file map to take a subset
    against (a summary identity identifies a control but
    cannot prove which measured files were its pinned base).
    """
    if not isinstance(files, dict) or not isinstance(pin, dict):
        return None
    skills = pin.get("skills")
    pinned = skills.get("files") if isinstance(skills, dict) \
        else None
    if not isinstance(pinned, dict):
        return None
    norm = {str(rel).replace(os.sep, "/"): h
            for rel, h in files.items()}
    rows = []
    for rel in sorted(str(r).replace(os.sep, "/") for r in pinned):
        rows.append(
            f"{rel}\0{norm.get('skills/' + rel, 'MISSING')}")
    return sha256_bytes("\n".join(rows).encode())


def _recovered_pinned_skills_problem(fp, scratch, pin=None):
    """Pinned-subset evidence for an UNPUBLISHED attempt (t8).

    Recovery applies exactly the fresh verification. A
    current-format core carries its measured pinned-subset
    aggregate in its hashed inputs (compared in
    `_pin_fingerprint_problem`). An OLDER record has no such
    field: its pinned subset can only be established from a
    MATCHING retained execute snapshot in the same scratch —
    the caller's pin file map when that pin is this record's
    control, else an exact-tree match (a snapshot with
    stage additions cannot separate its pinned subset from
    an aggregate alone). Without either, pinned
    certification is withheld. Pre-control-pin historical
    cores keep their legacy path, as before."""
    if not isinstance(fp, dict):
        return None
    if "control_pin" not in fp and "control_pin_sha256" not in fp:
        return None
    if not fp.get("pin_verified"):
        return None
    identity = _complete_control_identity(fp.get("control_pin"))
    if identity is None:
        return None  # reported by _pin_fingerprint_problem
    inputs = fp.get("effective_inputs")
    inputs = inputs if isinstance(inputs, dict) else {}
    if "pinned_skills_aggregate_sha256" in inputs:
        return None  # compared by _pin_fingerprint_problem
    snap = None
    if scratch:
        # File-level containment (0126 t2-6): a linked retained
        # snapshot resolving outside the locked scratch refuses
        # before it is opened.
        _snap_path = os.path.join(scratch, "execute-snapshot.json")
        _require_within_locked_scratch(
            _snap_path, scratch, "retained execute snapshot")
        try:
            with open(_snap_path) as f:
                snap = json.load(f)
        except Exception:
            snap = None
    files = snap.get("files") if isinstance(snap, dict) else None
    if not isinstance(files, dict):
        return ("older attempt record carries no pinned-skills "
                "subset evidence and no retained execute "
                "snapshot in this scratch proves its pinned "
                "skill files matched the control")
    if fp.get("snapshot_aggregate_sha256") is not None and \
            snap.get("aggregate_sha256") != \
            fp["snapshot_aggregate_sha256"]:
        return ("retained execute snapshot aggregate "
                f"{snap.get('aggregate_sha256')!r} does not "
                "match this attempt core's snapshot aggregate "
                f"{fp['snapshot_aggregate_sha256']!r}, so it "
                "cannot prove this attempt's pinned skills")
    norm = {str(rel).replace(os.sep, "/"): h
            for rel, h in files.items()}
    # Same-snapshot link first (0126-4): the retained file
    # map must BE the snapshot this attempt measured, proven
    # by recomputing its whole measured skills aggregate and
    # requiring equality with the value protected inside the
    # hashed effective_inputs. Comparing only stored
    # aggregate LABELS (or skipping the comparison when the
    # attempt carried no snapshot reference) let a clean —
    # or stale-labelled, substituted — file map certify a
    # core measured under a changed pinned skill: precisely
    # the mismatch fresh verification rejects. The pinned
    # subset is judged against the control only after this
    # link holds.
    expected_agg = inputs.get("skills_aggregate_sha256")
    if expected_agg is None:
        return ("older attempt record's hashed effective "
                "inputs carry no measured skills aggregate, "
                "so no retained snapshot can be tied to the "
                "snapshot this attempt measured")
    recomputed_agg = _skills_inputs_aggregate(files)
    if recomputed_agg != expected_agg:
        # Historical cores (0126 t2-5): a pre-0126-3 writer
        # hashed only the skills/ prefix, so its unchanged
        # retained snapshot — plugin skill files included —
        # cannot reproduce the expanded aggregate. Such a
        # core (no scope marker) ties to its snapshot under
        # the WRITER'S definition; the pinned subset is still
        # verified below, and the legacy tie certifies
        # nothing about the broader roots it never hashed.
        # A marked new core keeps the expanded check alone.
        legacy_agg = _inputs_aggregate(files, "skills/")
        if "skills_aggregate_scope" in inputs or \
                legacy_agg != expected_agg:
            return ("retained execute snapshot is not the "
                    "snapshot this attempt measured: its file "
                    "map recomputes to skills aggregate "
                    f"{recomputed_agg}, but the attempt's hashed "
                    f"effective inputs record {expected_agg!r}; "
                    "skill evidence must come from the same "
                    "snapshot it certifies")
    if "agents_sha256" in inputs and \
            norm.get("AGENTS.md") != inputs["agents_sha256"]:
        return ("retained execute snapshot AGENTS.md != "
                "the attempt's hashed measured agents_sha256; "
                "it is not the snapshot this attempt measured")
    if norm.get("AGENTS.md") != identity["agents_sha256"]:
        return ("retained execute snapshot AGENTS.md != "
                "control agents_sha256")
    # The caller's ONE pin object (b7f6 t6: never re-read a
    # pin file here) can prove the subset even under stage
    # additions when it IS this record's control.
    subset = _pinned_skills_aggregate(files, pin) \
        if pin is not None and \
        _control_pin_identity(pin) == identity else None
    if subset is not None:
        if subset == identity["skills_aggregate_sha256"]:
            return None
        return ("retained execute snapshot pinned skill files "
                "do not match the control (pinned subset "
                f"aggregate {subset})")
    actual = {rel[len("skills/"):]: h for rel, h in norm.items()
              if rel.startswith("skills/")}
    rows = [f"{rel}\0{actual[rel]}" for rel in sorted(actual)]
    if sha256_bytes("\n".join(rows).encode()) == \
            identity["skills_aggregate_sha256"]:
        return None
    return ("retained execute snapshot skills tree does not "
            "exactly match the control aggregate, and the "
            "older record carries no pinned-subset evidence "
            "that could separate stage additions from changed "
            "pinned skill files")


def _active_layer_from_fingerprint(fp):
    """Active layer supported by a fingerprint core alone.

    Legacy attempt records predate a stored `active_layer`
    (b7f6 t4): recover only the fields the fingerprint core
    itself measured and mark the rest unknown, never the
    layer of an earlier configuration."""
    if not isinstance(fp, dict):
        return None
    inputs = fp.get("effective_inputs") or {}
    return {
        "snapshot_aggregate_sha256":
            fp.get("snapshot_aggregate_sha256")
            or inputs.get("snapshot_aggregate_sha256"),
        "snapshot_file_count":
            fp.get("snapshot_file_count")
            if fp.get("snapshot_file_count") is not None
            else inputs.get("snapshot_file_count"),
        "config_sha256": inputs.get("config_sha256"),
        "prepared_config_sha256": None,
        "config_changed_by_layer": None,
        "hooks_json_sha256": inputs.get("hooks_json_sha256"),
        "hook_script_sha256s":
            inputs.get("hook_script_sha256s")
            or fp.get("hook_scripts") or {},
        "agents_sha256": inputs.get("agents_sha256"),
        "agents_override_sha256":
            inputs.get("agents_override_sha256"),
        "skills_additions_vs_pin": None,
        "recovered_from_fingerprint_only": True,
        "unknown_fields": ["prepared_config_sha256",
                           "config_changed_by_layer",
                           "skills_additions_vs_pin"]}


def _active_layer_fingerprint_problem(layer, fp):
    """A stored layer contradicting its own fingerprint core.

    Every overlapping measured field is compared, INCLUDING
    explicit absence (b7f6 t5): a fingerprint whose effective
    inputs record `hooks_json_sha256=None` measured a home with
    no hooks.json, so a layer claiming one contradicts it — the
    earlier both-non-None comparison let exactly that through.
    Fields the fingerprint does not record make no claim."""
    if not isinstance(layer, dict) or not isinstance(fp, dict):
        return None
    inputs = fp.get("effective_inputs")
    inputs = inputs if isinstance(inputs, dict) else {}
    checks = [(k, inputs[k]) for k in
              ("config_sha256", "agents_sha256",
               "agents_override_sha256", "hooks_json_sha256")
              if k in inputs]
    if "hook_script_sha256s" in inputs:
        checks.append(("hook_script_sha256s",
                       inputs["hook_script_sha256s"]))
    elif "hook_scripts" in fp:
        checks.append(("hook_script_sha256s", fp["hook_scripts"]))
    checks += [(k, fp[k]) for k in
               ("snapshot_aggregate_sha256", "snapshot_file_count")
               if k in fp]
    for key, expected in checks:
        if key not in layer:
            continue
        got = layer[key]
        if key == "hook_script_sha256s":
            got, expected = got or {}, expected or {}
        if got != expected:
            return (f"active_layer {key}={got!r} != "
                    f"fingerprint {expected!r}")
    return None


def _hook_commands(obj):
    if isinstance(obj, dict):
        for k, v in obj.items():
            if k == "command" and isinstance(v, str):
                yield v
            else:
                yield from _hook_commands(v)
    elif isinstance(obj, list):
        for v in obj:
            yield from _hook_commands(v)


def hook_script_digests(codex_home):
    """Content digests of executables the active hooks.json runs.

    The staged installer writes an ABSOLUTE checkout script path
    into hooks.json, so hashing hooks.json alone cannot see the
    script that actually runs change between attempts (4139 t5).
    Absolute path tokens in every hook `command` are hashed by
    content; an unresolved ($BRAIND_REPO/...) or missing path is
    recorded as a stable marker, never silently dropped."""
    out = {}
    hooks_json = os.path.join(codex_home, "hooks.json")
    if not os.path.isfile(hooks_json):
        return out
    try:
        with open(hooks_json) as f:
            doc = json.load(f)
    except Exception as e:
        return {"hooks.json": f"UNPARSEABLE:{type(e).__name__}"}
    for cmd in sorted(set(_hook_commands(doc))):
        try:
            toks = shlex.split(cmd)
        except ValueError:
            toks = [cmd]
        for tok in toks:
            if os.path.isabs(tok):
                try:
                    out[tok] = sha256_file(tok)
                except Exception:
                    out[tok] = "MISSING"
            elif "/" in tok and ("$" in tok or tok.endswith(".sh")):
                out[tok] = "UNRESOLVED"
    return dict(sorted(out.items()))


def _inputs_aggregate(files, prefix):
    rows = [f"{rel}\0{files[rel]}" for rel in sorted(files)
            if rel.startswith(prefix)]
    return sha256_bytes("\n".join(rows).encode())


def _is_skill_input(rel):
    """A captured file the launcher can load as skill content.

    Derived from the captured tree's own structure, never a
    parallel list of roots (0126-3): every file under a
    `skills` directory — `$CODEX_HOME/skills`, the scratch
    HOME root `$HOME/.agents/skills` captured by
    `snapshot_codex_home`, and enabled plugin roots under
    `plugins/cache/<marketplace>/<plugin>/<ver>/skills` —
    plus any `SKILL.md` wherever the launcher's tree holds
    one. Aggregating only the `skills/` prefix once left the
    other roots the item-20 rollout actually listed free to
    drift under an identical fingerprint."""
    parts = str(rel).replace(os.sep, "/").split("/")
    return "skills" in parts or parts[-1] == "SKILL.md"


def _skills_inputs_aggregate(files):
    rows = [f"{rel}\0{files[rel]}" for rel in sorted(files)
            if _is_skill_input(rel)]
    return sha256_bytes("\n".join(rows).encode())


def attempt_config_fingerprint(pin_verified, snapshot, arm, model, effort,
                               pin=None):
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
    hook_scripts = (snapshot or {}).get("hook_scripts") or {}
    if isinstance(files, dict):
        inputs = {
            "config_sha256": files.get("config.toml"),
            "agents_sha256": files.get("AGENTS.md"),
            "agents_override_sha256": files.get("AGENTS.override.md"),
            "hooks_json_sha256": files.get("hooks.json"),
            # The script(s) hooks.json actually runs, by content
            # (4139 t5): the definition can stay byte-identical
            # while the absolute-path script changes underneath it.
            "hook_script_sha256s": hook_scripts,
            # Every skill root the launcher loads (0126-3),
            # as captured — see `_is_skill_input`. The scope
            # marker distinguishes this expanded aggregate from
            # a historical core's skills/-prefix aggregate
            # (0126 t2-5), so legacy recovery can verify a
            # historical snapshot under its writer's definition
            # without mistaking it for broader coverage.
            "skills_aggregate_sha256": _skills_inputs_aggregate(files),
            "skills_aggregate_scope": "all-skill-roots-v2",
            "agents_aggregate_sha256": _inputs_aggregate(files, "agents/"),
        }
        # Pinned-subset evidence (b7f6 t8): the aggregate of
        # the measured bytes of just the pinned skill files,
        # from THIS capture, hashed into the core. Recovery
        # can then apply exactly the fresh verification to a
        # stored record without trusting it; the whole-tree
        # aggregate above cannot (stage additions move it).
        _subset = _pinned_skills_aggregate(files, pin)
        if _subset is not None:
            inputs["pinned_skills_aggregate_sha256"] = _subset
    else:
        inputs = {"snapshot_aggregate_sha256":
                      (snapshot or {}).get("aggregate_sha256"),
                  "snapshot_file_count":
                      (snapshot or {}).get("file_count"),
                  "hook_script_sha256s": hook_scripts}
    # The verified control pin's identity is part of the hashed
    # core (b7f6 t5): the same prepared home under two different
    # pins is two different controls (stage additions are counted
    # against the pin), so any pin change must move the cohort
    # fingerprint and refuse a mixed merge.
    control_pin = _control_pin_identity(pin)
    core = {"pin_verified": bool(pin_verified),
            "control_pin": control_pin,
            "control_pin_sha256": _control_pin_sha256(control_pin),
            "snapshot_aggregate_sha256":
                (snapshot or {}).get("aggregate_sha256"),
            "snapshot_file_count": (snapshot or {}).get("file_count"),
            "hook_scripts": hook_scripts,
            "effective_inputs": inputs,
            "arm": arm, "model": model, "effort": effort}
    hashed = {"pin_verified": core["pin_verified"],
              "effective_inputs": inputs,
              "control_pin_sha256": core["control_pin_sha256"],
              "arm": arm, "model": model, "effort": effort}
    core["fingerprint_sha256"] = sha256_bytes(
        json.dumps(hashed, sort_keys=True).encode())
    return core


def _load_probe():
    parent = os.path.dirname(HERE)
    if parent not in sys.path:
        sys.path.insert(0, parent)
    import probe
    return probe


def probe_rollout_status(path):
    """Frozen-probe decode/eligibility for one rollout file (4139 t5).

    Uses the repo probe's own parse + session-row eligibility, so a
    prompt-only rollout (decoded, no work call) is `ineligible`
    here exactly as in the binding metric — never a known check
    result alone. Eligibility here is PRIMARY-ROOT eligibility
    (4139 t6): the binding metric's denominator is the probe's
    `primary_root` block, so a probe-eligible subagent thread is
    reported as `subagent`, never counted eligible."""
    if not path or not os.path.isfile(path):
        return {"eligible": False, "probe_eligible": False,
                "probe_eligible_any": False, "subagent": False,
                "probe_decode_status": None, "probe_status": "missing"}
    try:
        probe = _load_probe()
        parsed = probe.parse_codex(probe._iter_file_lines(path))
        status = "decoded" if parsed["calls"] or \
            parsed["has_user_prompt"] else "unknown"
        row = probe._session_row("codex", path, parsed, status, "stream")
    except Exception as e:
        return {"eligible": False, "probe_eligible": False,
                "probe_eligible_any": False, "subagent": False,
                "probe_decode_status": f"unknown:{type(e).__name__}",
                "probe_status": "unknown"}
    eligible_any = bool(row.get("eligible"))
    subagent = bool(row.get("subagent"))
    eligible = eligible_any and not subagent
    if eligible:
        probe_status = "eligible"
    elif eligible_any and subagent:
        probe_status = "subagent"
    elif str(status).startswith("decoded"):
        probe_status = "ineligible"
    else:
        probe_status = "unknown"
    return {"eligible": eligible, "probe_eligible": eligible,
            "probe_eligible_any": eligible_any, "subagent": subagent,
            "probe_decode_status": status, "probe_status": probe_status}


def annotate_probe_eligibility(rows):
    """Stamp each row with the frozen probe's verdict on its file.

    Rows whose rollout file does not exist keep any explicit
    eligibility they already carry (synthetic/legacy rows are
    taken at their recorded fields); existing files are always
    re-decoded so stale stamps cannot certify a changed file."""
    for row in (rows or []):
        path = row.get("rollout")
        if path and os.path.isfile(path):
            row.update(probe_rollout_status(path))
        elif "probe_status" not in row and "eligible" not in row:
            continue
    return rows


def apply_cohort_manifest_config(results, prior, any_new_selected):
    """Manifest config describes the cohort, not this attempt (t5).

    When no new row entered the cohort (every retry row was
    rejected), keep the prior manifest's pin/active-layer/
    fingerprint — including a legacy prior's ABSENCE of them.
    Copying only present keys once stamped the rejected retry's
    fingerprint onto unfingerprinted legacy rows, which a later
    retry then used as their fingerprint."""
    if prior is not None and not any_new_selected:
        for key in ("pin_verified", "active_layer", "config_fingerprint"):
            results[key] = prior.get(key)
        # Cohort labels and measurement start too (b7f6-4): a
        # wholly rejected retry once kept its own arm/model/
        # effort (and, with no prior manifest, its start time)
        # on a manifest whose fingerprint described BEFORE.
        # Labels overwrite only when the cohort source names
        # them — stamping None would erase, not preserve.
        for key in ("arm", "model", "effort", "started"):
            if prior.get(key) is not None:
                results[key] = prior[key]
    return results


def cohort_manifest_config_source(prior, recovered_cohort):
    """Where `apply_cohort_manifest_config` reads cohort config.

    The cohort a retry merges into may exist only as recovered
    unpublished attempts, with no earlier `results.json` at all
    (4139 t8): using `prior` alone then left the retry's own
    pin/fingerprint on a manifest whose selected rows were all
    recovered from another configuration. When recovery folded
    attempts in, its returned provenance — initialized from the
    prior manifest — is the cohort's config source."""
    if recovered_cohort and \
            recovered_cohort.get("recovered_attempts"):
        return {key: recovered_cohort.get(key)
                for key in ("pin_verified", "active_layer",
                            "config_fingerprint", "arm", "model",
                            "effort", "started")}
    return prior


def verify_manifest_config_matches_cohort(results, selected_rows,
                                          probe_eligible_ids=None,
                                          sessions_tree=None):
    """Refuse a manifest whose pin/fingerprint misdescribe rows.

    Every binding selected row carries the pin state and config
    fingerprint it was measured under; before publication the
    manifest must describe those rows, not merely the attempt
    that happened to run last (4139 t8). Rows without a stamp
    (legacy cohorts) make no claim here; their combination
    with stamped rows is refused at merge time.

    Binding is not the whole measured cohort (b7f6 t3): a
    probe-eligible row with an unknown checker result is not
    binding, yet it sits in the firing-rate denominator. Every
    contributor in the final `probe_eligible_tasks` is verified
    on the same terms, and a pin-verified manifest requires
    AFFIRMATIVE provenance (a present pin stamp and, when the
    manifest names one, a matching fingerprint) from each of
    them — an unstamped legacy row cannot join a pinned cohort
    silently. A manifest claiming no pin (absent/False) imposes
    no affirmative requirement, preserving wholly legacy and
    explicitly unpinned results.

    Known checker outputs are contributors too (b7f6 t4):
    `task_success` counts every boolean `check_pass` on the
    roster, including rows whose rollout is missing — the
    protocol uses known paired results even when the probe
    sample is insufficient — so pinned counting may consume
    only pinned checker outputs. The manifest's own pin claim
    must likewise verify against its fingerprint core."""
    manifest_fp = _fingerprint_value(
        (results or {}).get("config_fingerprint"))
    manifest_pin = (results or {}).get("pin_verified")
    bad = []
    # Top-level labels must match their own fingerprint core
    # (b7f6-4): the fingerprint is computed over arm/model/
    # effort, so a manifest labeled stage1/low whose
    # fingerprint says before/xhigh misattributes the cohort
    # even when no binding row carries a stamp to catch it.
    fp_core = (results or {}).get("config_fingerprint")
    # The pin claim verifies against its own fingerprint
    # before any row is judged by it (b7f6 t4).
    _pin_problem = _pin_fingerprint_problem(manifest_pin, fp_core)
    if _pin_problem:
        bad.append(f"manifest {_pin_problem}")
    # The published active layer verifies against the same
    # fingerprint (b7f6 t5): prior manifests and recovered
    # attempts are checked where they are read, so the final
    # publication check must use it too — otherwise a stale
    # layer copied forward by a wholly rejected retry is
    # certified against another configuration's rows.
    _layer_problem = _active_layer_fingerprint_problem(
        (results or {}).get("active_layer"), fp_core)
    if _layer_problem:
        bad.append(f"manifest {_layer_problem}")
    if isinstance(fp_core, dict):
        for key in ("arm", "model", "effort"):
            if key in fp_core and (results or {}).get(key) is not None \
                    and (results or {}).get(key) != fp_core[key]:
                bad.append(
                    f"manifest {key}={(results or {}).get(key)!r} "
                    f"!= fingerprint {fp_core[key]!r}")
        # The certified control identity must agree with the
        # measured model/effort (b7f6 t6): a core checked
        # against one pin read and fingerprinted from another
        # could otherwise publish effort=xhigh under a
        # control_pin naming low.
        _cp = fp_core.get("control_pin")
        if isinstance(_cp, dict):
            _conflict = _skills_aggregate_conflict(_cp)
            if _conflict:
                bad.append(f"manifest control_pin {_conflict}")
            for key in ("model", "effort"):
                measured = (results or {}).get(key)
                if measured is None:
                    measured = fp_core.get(key)
                if _cp.get(key) is not None and measured is not None \
                        and _cp[key] != measured:
                    bad.append(
                        f"manifest control_pin {key}={_cp[key]!r} "
                        f"!= measured {measured!r}")
    if probe_eligible_ids is None:
        _sel = (results or {}).get("rollout_selection")
        if isinstance(_sel, dict) and \
                _sel.get("probe_eligible_tasks") is not None:
            probe_eligible_ids = _sel["probe_eligible_tasks"]
        else:
            probe_eligible_ids = [
                r["id"] for r in (selected_rows or [])
                if isinstance(r, dict) and (
                    r.get("eligible") or r.get("probe_eligible")
                    or r.get("probe_status") == "eligible")]
    eligible_ids = set(probe_eligible_ids or ())
    has_contributor = False
    for row in (selected_rows or []):
        if not isinstance(row, dict) or "id" not in row:
            continue
        binding = row_is_binding(row)
        eligible = row["id"] in eligible_ids
        # A known checker output counts toward task_success
        # even without a rollout (b7f6 t4): it is a measured
        # contributor on the same terms as a binding or
        # probe-eligible row.
        known_checker = isinstance(row.get("check_pass"), bool)
        if not binding and not eligible and not known_checker:
            continue
        has_contributor = True
        row_fp = _fingerprint_value(row.get("config_fingerprint"))
        if row_fp is not None and row_fp != manifest_fp:
            bad.append(
                f"{row['id']} fingerprint {str(row_fp)[:12]} "
                f"!= manifest {str(manifest_fp)[:12]}")
        if "pin_verified" in row and \
                bool(row["pin_verified"]) != bool(manifest_pin):
            bad.append(
                f"{row['id']} pin_verified={row['pin_verified']!r} "
                f"!= manifest {manifest_pin!r}")
        if bool(manifest_pin):
            # Sandbox-invalid contributors never count as
            # pinned observations (0126-5): selection excludes
            # the pilot's rollouts from the firing denominator,
            # but task_success counts every known checker
            # result — a rollout that itself recorded
            # contradicting sandbox/approval settings must
            # refuse the pinned manifest here too. The same
            # requirement covers probe-eligible rows with an
            # UNKNOWN checker (0126 t3-3): they enter the
            # pinned firing denominator, so checker
            # availability does not establish sandbox validity.
            # One evidence rule in recovery, preflight and
            # here (0126 t2-2/t3-3): affirmative evidence of
            # both mandatory settings, from the row's OWN
            # rollout (0126 t3-2) or the attempt's persisted
            # verified settings. Every row reaching this
            # point is a contributor (binding, eligible or
            # known checker) by the filter above.
            _launch_problem = _row_launch_settings_problem(
                row, require_evidence=True,
                sessions_tree=sessions_tree)
            if _launch_problem:
                bad.append(f"{row['id']} {_launch_problem}")
        if bool(manifest_pin) and (eligible or known_checker):
            if row.get("pin_verified") is not True and \
                    not any(b.startswith(f"{row['id']} pin_verified")
                            for b in bad):
                bad.append(
                    f"{row['id']} is a measured contributor "
                    "(probe-eligible or known checker output) "
                    "but carries no affirmative pin provenance "
                    f"(pin_verified={row.get('pin_verified')!r}) "
                    "for a pin-verified manifest")
            if manifest_fp is not None and row_fp is None:
                bad.append(
                    f"{row['id']} is a measured contributor but "
                    "carries no config fingerprint for a "
                    f"pin-verified manifest ({str(manifest_fp)[:12]})")
    # A pinned manifest certifying measured contributors needs
    # a verifiable attempt-level core, not a bare digest
    # (b7f6 t6); digest-only row stamps underneath such a core
    # stay supported, as do complete historical cores.
    if bool(manifest_pin) and has_contributor:
        _core_problem = _affirmative_pin_problem(True, fp_core)
        if _core_problem and f"manifest {_core_problem}" not in bad:
            bad.append(f"manifest {_core_problem}")
    if bad:
        raise SystemExit(
            "refusing: manifest pin/config fingerprint does not "
            "describe every selected binding, probe-eligible or "
            "known-checker observation (" +
            "; ".join(bad) + "); publishing it would assign this "
            "attempt's configuration to observations measured "
            "under another. Restore the cohort attempt's "
            "prepared layer/pin, or use a fresh scratch.")
    return results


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
    if row.get("subagent"):
        return False
    if row.get("probe_status") in ("missing", "unknown", "ineligible",
                                    "subagent"):
        return False
    return (isinstance(row.get("check_pass"), bool)
            and bool(row.get("thread_id"))
            and bool(row.get("rollout", True)))


def merge_attempt_rows(prior_rows, new_rows, order,
                       prior_fingerprint=None, new_fingerprint=None,
                       replaceable_ids=None, sessions_tree=None):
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
    # Real rollout files are re-decoded by the frozen probe here
    # too (4139 t5), so an unstamped prompt-only row cannot pose
    # as binding at merge time. Non-existent (synthetic) paths
    # keep their recorded fields.
    annotate_probe_eligibility(prior_rows)
    annotate_probe_eligibility(new_rows)
    by_id, superseded, rejected = {}, [], []
    for row in (prior_rows or []):
        by_id[row["id"]] = row
    # A binding row that validates on its own is never made
    # replaceable by a sibling claiming its thread/file (4139 t6):
    # the duplicate makes the *cohort* invalid, but ownership
    # still identifies this row as the owner, so only the claimant
    # may be replaced. Filtering here also protects against a
    # caller that derived replaceability from raw invalid ids.
    replaceable = {
        i for i in (replaceable_ids or ())
        if not (i in by_id and row_is_binding(by_id[i])
                and _row_individually_valid(
                    by_id[i], sessions_tree=sessions_tree))}
    # Claims of retained binding rows: an incoming retry that
    # claims a retained row's thread or file is rejected before
    # merging (4139 t6), preserving the retained observation and
    # leaving the incoming task replaceable.
    def _claim_keys(r):
        src = r.get("rollout")
        return (r.get("thread_id"),
                os.path.realpath(src) if src else None,
                os.path.basename(src) if src else None)

    claims = [(r["id"],) + _claim_keys(r) for r in (prior_rows or [])
              if row_is_binding(r) and r["id"] not in replaceable]
    # Competing incoming rows are validated together before any
    # of them is assigned a claim (4139 t7): an earlier invalid
    # row (e.g. T01 pointing at T10's rollout) must not reserve
    # the thread/file and displace the uniquely verified owner,
    # in either row order. When no single contender validates
    # alone — or more than one does — every contender is
    # rejected and those tasks stay insufficient. Rows already
    # doomed by their own binding prior row do not contend.
    new_list = list(new_rows or [])
    doomed = set()
    for j, r in enumerate(new_list):
        prev = by_id.get(r["id"])
        if prev is not None and r["id"] not in replaceable \
                and row_is_binding(prev):
            doomed.add(j)
    parent_idx = list(range(len(new_list)))

    def _find(x):
        while parent_idx[x] != x:
            parent_idx[x] = parent_idx[parent_idx[x]]
            x = parent_idx[x]
        return x

    for a in range(len(new_list)):
        if a in doomed:
            continue
        for b in range(a + 1, len(new_list)):
            if b in doomed or new_list[a]["id"] == new_list[b]["id"]:
                continue
            ka, kb = _claim_keys(new_list[a]), _claim_keys(new_list[b])
            if any(k and k == o for k, o in zip(ka, kb)):
                ra, rb = _find(a), _find(b)
                if ra != rb:
                    parent_idx[rb] = ra
    clusters = {}
    for j in range(len(new_list)):
        if j not in doomed:
            clusters.setdefault(_find(j), []).append(j)
    pre_rejected = set()
    for cluster in clusters.values():
        if len(cluster) < 2:
            continue
        # Individually invalid contenders are removed BEFORE
        # collisions among verified rows are resolved (4139
        # t8): a malformed bridge row sharing one verified
        # row's thread and another's file once connected all
        # three into one cluster whose two valid members then
        # counted as ambiguous, erasing both known failures.
        # After the bridge is dropped the verified rows are
        # re-clustered on the claims they actually share with
        # each other; only a surviving multi-way claim is
        # ambiguous and rejects its members.
        valid_j = [j for j in cluster
                   if _row_individually_valid(
                       new_list[j], sessions_tree=sessions_tree)]
        pre_rejected.update(j for j in cluster if j not in valid_j)
        sub_parent = {j: j for j in valid_j}

        def _sub_find(x):
            while sub_parent[x] != x:
                sub_parent[x] = sub_parent[sub_parent[x]]
                x = sub_parent[x]
            return x

        for x, a in enumerate(valid_j):
            for b in valid_j[x + 1:]:
                ka, kb = _claim_keys(new_list[a]), \
                    _claim_keys(new_list[b])
                if any(k and k == o for k, o in zip(ka, kb)):
                    ra, rb = _sub_find(a), _sub_find(b)
                    if ra != rb:
                        sub_parent[rb] = ra
        subgroups = {}
        for j in valid_j:
            subgroups.setdefault(_sub_find(j), []).append(j)
        for subgroup in subgroups.values():
            if len(subgroup) > 1:
                pre_rejected.update(subgroup)
    for _idx, row in enumerate(new_list):
        if _idx in pre_rejected:
            rejected.append(row)
            continue
        prev = by_id.get(row["id"])
        if prev is not None:
            if row["id"] not in replaceable and row_is_binding(prev):
                rejected.append(row)
                continue
        keys = _claim_keys(row)
        if any(cid != row["id"] and any(
                k and k == ck for k, ck in zip(keys, ckeys))
               for cid, *ckeys in claims):
            rejected.append(row)
            continue
        if prev is not None:
            superseded.append(prev)
        by_id[row["id"]] = row
        claims.append((row["id"],) + keys)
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


def _norm_ws(text):
    return " ".join(str(text or "").split())


def _authored_prompts(prompts):
    """User-authored prompt text, wrappers stripped (4139 t6).

    `environment_context` blocks and AGENTS preambles are harness
    furniture, not the launched task prompt; what remains must
    carry the assigned frozen prompt for the rollout to certify
    that task."""
    out = []
    for txt in (prompts or []):
        txt = str(txt)
        while "<environment_context>" in txt:
            head, _, rest = txt.partition("<environment_context>")
            _, _, tail = rest.partition("</environment_context>")
            txt = head + tail
        txt = txt.strip()
        if txt and not txt.startswith("# AGENTS.md"):
            out.append(txt)
    return out


def _row_individually_valid(row, sessions_tree=None):
    """This row's mapping, judged alone (no duplicate siblings).

    A binding owner stays individually valid even when another
    row claims its thread/file (4139 t6); the claimant does not
    (its session/prompt/workspace belong to the owner)."""
    src = (row or {}).get("rollout")
    if not src or not os.path.isfile(src):
        return False
    return row["id"] in validate_rollout_mapping(
        [row], [row["id"]], sessions_tree=sessions_tree)["valid"]


def retry_replaceable_ids(prior_rows, order, sessions_tree=None):
    """Tasks a retry may replace (4139 t4/t6).

    Non-binding rows, plus rows whose mapping no longer validates
    — except a binding row that is invalid only through a
    sibling's duplicate claim while its own mapping validates:
    replacing the claimant restores it, replacing it would erase
    a known observation."""
    rows = list(prior_rows or [])
    annotate_probe_eligibility(rows)
    replaceable = {r["id"] for r in rows if not row_is_binding(r)}
    if rows:
        by_id = {r["id"]: r for r in rows}
        for i in validate_rollout_mapping(
                rows, order, sessions_tree=sessions_tree)["invalid_ids"]:
            row = by_id.get(i)
            if row is not None and row_is_binding(row) \
                    and _row_individually_valid(
                        row, sessions_tree=sessions_tree):
                continue
            replaceable.add(i)
    return replaceable


def refuse_incompatible_retained_contributors(
        prior_rows, requested_ids, config_fingerprint,
        prior_fingerprint=None, replaceable_ids=None,
        cohort_manifest=None, sessions_tree=None):
    """Refuse a KNOWN-incompatible partial retry before launch.

    Final verification refuses when any retained measured
    contributor — binding, probe-eligible, or known checker
    outcome (b7f6 t4) — was measured under another pin or
    fingerprint than the new rows. Checking only binding rows
    pre-launch (b7f6 t5) let a retry that excluded an unpinned
    checker failure with a missing rollout run and RECORD nine
    new binding rows before that refusal, constraining every
    later retry. The same contributor set is checked here, for
    every row the requested retry must retain (unrequested, or
    binding-and-not-replaceable), so a provably incompatible
    retry runs and records nothing. A retry whose every
    requested task is already binding selects no new row and
    keeps the prior configuration, so it is not incompatible."""
    requested = list(requested_ids or [])
    rows = [r for r in (prior_rows or [])
            if isinstance(r, dict) and "id" in r]
    if not requested or not rows:
        return
    annotate_probe_eligibility(rows)
    replaceable = set(replaceable_ids or ())
    locked = {r["id"] for r in rows
              if row_is_binding(r) and r["id"] not in replaceable}
    if all(t in locked for t in requested):
        # Wholly rejected: no new row can enter or repair the
        # cohort, so its own publication metadata is the final
        # word (b7f6 t6). Validate it NOW — a cohort final
        # verification would predictably refuse (e.g. a legacy
        # top-level pin claim over unstamped rows) must not run
        # tasks or record an attempt first. A valid cohort
        # passes and the retry proceeds as before.
        if cohort_manifest is not None:
            try:
                verify_manifest_config_matches_cohort(
                    dict(cohort_manifest), rows,
                    sessions_tree=sessions_tree)
            except SystemExit as e:
                raise SystemExit(
                    "refusing before launch: every requested "
                    "task is already locked, so this retry can "
                    f"only republish the retained cohort, whose "
                    f"own provenance does not verify ({e}) "
                    "Running would record rows that can never "
                    "enter the cohort or repair it. Restore "
                    "the cohort's provenance or use a fresh "
                    "scratch.")
        return
    new_hash = _fingerprint_value(config_fingerprint)
    new_pin = config_fingerprint.get("pin_verified") \
        if isinstance(config_fingerprint, dict) else None
    prior_top = _fingerprint_value(prior_fingerprint)
    bad = []
    for r in rows:
        binding = row_is_binding(r)
        known_checker = isinstance(r.get("check_pass"), bool)
        eligible = bool(r.get("eligible") or r.get("probe_eligible")
                        or r.get("probe_status") == "eligible")
        if not binding and not known_checker and not eligible:
            continue
        if r["id"] in requested and r["id"] not in locked:
            continue  # this retry replaces it; nothing retained
        row_fp = _fingerprint_value(r.get("config_fingerprint"))
        effective = row_fp if row_fp is not None else prior_top
        # Publication checks apply to retained rows HERE, in
        # preflight (0126 t2-3): a retained CONTRIBUTOR whose
        # launch settings contradict — or do not affirmatively
        # evidence — the protocol can never publish under a
        # pinned attempt, so discovering that after the retry
        # recorded its attempt only spends the retry. The
        # contributor set includes probe-eligible rows with
        # an unknown checker (0126 t3-3): every row reaching
        # here passed the binding/known/eligible filter.
        launch_problem = _row_launch_settings_problem(
            r, require_evidence=True,
            sessions_tree=sessions_tree) \
            if bool(new_pin) else None
        reason = None
        if "pin_verified" in r and new_pin is not None and \
                bool(r["pin_verified"]) != bool(new_pin):
            reason = f"pin_verified={r['pin_verified']!r}"
        elif effective is not None and effective != new_hash:
            reason = f"fingerprint {str(effective)[:12]}"
        elif binding and effective != new_hash:
            reason = "no config fingerprint"
        elif launch_problem:
            reason = launch_problem
        elif bool(new_pin) and (eligible or known_checker) and \
                (r.get("pin_verified") is not True
                 or row_fp is None):
            reason = "no affirmative pin provenance"
        if reason:
            bad.append(f"{r['id']} ({reason})")
    if bad:
        raise SystemExit(
            "refusing: this attempt's config fingerprint "
            f"{str(new_hash)[:12]} (pin_verified={new_pin!r}) "
            "does not match retained measured observations for "
            f"{', '.join(bad)}; running would assign this "
            "configuration to earlier observations and record "
            "rows a later merge must retain. Restore the "
            "prepared layer/pin of the retained attempt, "
            "re-run the retained tasks under this configuration "
            "in the same retry where replaceable, or use a "
            "fresh scratch.")


def _rollout_ownership(path):
    """Workspace, prompt and session identity recorded IN a rollout.

    Removing a duplicate collision does not establish which task
    owned the shared file (4139 t5); the file's own session_meta
    cwd and user prompt do. Unparseable lines are skipped; a file
    with no recorded identity proves nothing (neutral).

    Lines come from the frozen probe's own reader (4139 t8) —
    the same reader eligibility uses — so a `.jsonl.zst`
    rollout is decompressed for ownership exactly as for the
    metric; opening compressed bytes as text once made every
    compressed rollout ownership-neutral."""
    info = {"cwd": None, "session_id": None, "prompts": [],
            "sandbox_policies": [], "approval_policies": []}
    try:
        lines = list(_load_probe()._iter_file_lines(str(path)))
    except Exception:
        return info
    for line in lines:
        try:
            o = json.loads(line)
        except Exception:
            continue
        if not isinstance(o, dict):
            continue
        p = o.get("payload") or {}
        if not isinstance(p, dict):
            continue
        if o.get("type") == "session_meta":
            info["session_id"] = p.get("id") or p.get("session_id")
            roots = p.get("runtime_workspace_roots") or []
            info["cwd"] = p.get("cwd") or (roots[0] if roots else None)
            continue
        if o.get("type") == "turn_context":
            # The settings the session actually ran under
            # (b7f6 t8): the retained invalid pilot and the
            # genuine BEFORE arm are indistinguishable by
            # file ownership — their turn_context sandbox
            # policies are what tells them apart.
            sp = p.get("sandbox_policy")
            if isinstance(sp, dict):
                sp = sp.get("type")
            if sp is not None:
                info["sandbox_policies"].append(str(sp))
            if p.get("approval_policy") is not None:
                info["approval_policies"].append(
                    str(p["approval_policy"]))
            continue
        pt = p.get("type")
        if o.get("type") == "event_msg" and pt == "user_message":
            msg = p.get("message") or p.get("text")
            if msg:
                info["prompts"].append(str(msg))
        elif pt == "message" and p.get("role") == "user":
            for b in p.get("content") or []:
                if isinstance(b, dict) and b.get("text"):
                    txt = str(b["text"])
                    if txt.startswith("# AGENTS.md"):
                        continue
                    # environment_context wrappers carry cwd too
                    if info["cwd"] is None and "<cwd>" in txt:
                        info["cwd"] = txt.split("<cwd>", 1)[1].split(
                            "</cwd>", 1)[0].strip()
                    info["prompts"].append(txt)
    return info


def _row_is_pinned_contributor(row):
    """A row that counts in a pinned cohort (0126 t3-3).

    Binding rows, known checker outputs (task_success), AND
    probe-eligible rows with an UNKNOWN checker — the last
    sit in the firing-rate denominator, so checker
    availability never decides whether launch evidence is
    required. Recovery, preflight and final verification
    all judge contributors by this one predicate."""
    if not isinstance(row, dict):
        return False
    return (row_is_binding(row)
            or isinstance(row.get("check_pass"), bool)
            or bool(row.get("eligible") or row.get("probe_eligible")
                    or row.get("probe_status") == "eligible"))


def _rollout_belongs_to_row(row, path, info=None, sessions_tree=None):
    """Whether a rollout file is THIS row's own launch.

    Launch settings may be read only from the arm's own
    rollout (0126 t3-2): thread/session identity, recorded
    workspace, sessions-tree containment (explicit trees, or
    the tree derived from the row's recorded repo, published
    probe views included) and the frozen task's prompt must
    all agree with the row. A rollout disqualified on any
    axis — another arm's genuine rollout included — supplies
    no evidence for this row; neutral (unrecorded) identity
    is not disqualifying, exactly as in mapping validation."""
    row = row or {}
    if info is None:
        info = _rollout_ownership(path)
    thread = row.get("thread_id")
    if thread and str(thread) not in os.path.basename(str(path)):
        return False
    if info.get("session_id") and thread and \
            info["session_id"] != thread:
        return False
    repo = row.get("repo")
    if repo and info.get("cwd") and \
            os.path.realpath(str(info["cwd"])) != \
            os.path.realpath(str(repo)):
        return False
    trees = []
    if sessions_tree:
        if isinstance(sessions_tree, (list, tuple, set)):
            trees = [str(t) for t in sessions_tree if t]
        else:
            trees = [str(sessions_tree)]
    elif repo and os.path.basename(
            os.path.dirname(os.path.realpath(str(repo)))) == "repos":
        derived_scratch = os.path.dirname(os.path.dirname(
            os.path.realpath(str(repo))))
        derived = os.path.realpath(os.path.join(
            derived_scratch, "home", ".codex", "sessions"))
        if not _is_within(derived, derived_scratch):
            return False
        trees = [derived, os.path.join(derived_scratch,
                                        "probe-homes")]
    if trees and not any(_is_within(path, t) for t in trees):
        return False
    tid = row.get("id")
    refs = _frozen_task_refs()
    if tid in refs:
        if info.get("cwd"):
            base = os.path.basename(str(info["cwd"]).rstrip("/"))
            for oid, o in refs.items():
                if oid != tid and o.get("slug") and \
                        base == f"{oid}-{o['slug']}":
                    return False
        authored = _authored_prompts(info.get("prompts"))
        own = _norm_ws(refs[tid].get("prompt"))
        if authored and own and \
                any(_norm_ws(a) != own for a in authored):
            return False
    return True


def _row_launch_settings_evidence(row, sessions_tree=None):
    """All launch-settings evidence a row carries (0126 t2-2).

    Two independent sources, unioned so a contradiction in
    either is seen: settings PERSISTED with the attempt when
    it was recorded (`launch_settings`, stamped from the
    per-launch verified config and the rollout itself), and
    the rollout file's own turn_context records when the
    file still exists AND is validated as this row's own
    arm/thread/task rollout (0126 t3-2) — settings come only
    from the row's own launch, never another arm's rollout.
    Returns (sandbox_values, approval_values) as lists of
    strings; empty means that setting is unevidenced —
    absence, never affirmation."""
    sandboxes, approvals = [], []

    def _add(dst, value):
        if isinstance(value, (list, tuple)):
            dst.extend(str(v) for v in value if v is not None)
        elif value is not None:
            dst.append(str(value))

    persisted = (row or {}).get("launch_settings")
    if isinstance(persisted, dict):
        for key in ("sandbox_policies", "sandbox_policy",
                    "sandbox_mode", "sandbox"):
            _add(sandboxes, persisted.get(key))
        for key in ("approval_policies", "approval_policy",
                    "approval"):
            _add(approvals, persisted.get(key))
    path = (row or {}).get("rollout")
    if path and os.path.isfile(path):
        info = _rollout_ownership(path)
        # Ownership BEFORE evidence (0126 t3-2): a rollout
        # already disqualified as another launch's supplies
        # no settings for this row. Independent persisted
        # settings recorded for the actual launch (above)
        # are then the only evidence that can certify it.
        if _rollout_belongs_to_row(row, path, info=info,
                                   sessions_tree=sessions_tree):
            _add(sandboxes, info.get("sandbox_policies"))
            _add(approvals, info.get("approval_policies"))
    return sandboxes, approvals


def stamp_row_launch_settings(row, verified_sandbox=None,
                              verified_approval=None):
    """Persist a new row's verified per-launch settings.

    Written with the attempt record (0126 t2-2) so fresh
    publication and later recovery apply ONE evidence rule:
    a known checker whose rollout is later lost still
    carries the settings verified at its launch, instead of
    passing fresh verification and failing recovery (or the
    reverse). Settings observed in the rollout itself win;
    a setting it never recorded falls back to the value the
    per-launch check verified in the prepared config."""
    sandboxes, approvals = _row_launch_settings_evidence(row)
    if not sandboxes and verified_sandbox is not None:
        sandboxes = [str(verified_sandbox)]
    if not approvals and verified_approval is not None:
        approvals = [str(verified_approval)]
    if sandboxes or approvals:
        row["launch_settings"] = {
            "sandbox_policies": sandboxes,
            "approval_policies": approvals}
    return row


def _row_launch_settings_problem(row, require_evidence=False,
                                 sessions_tree=None):
    """Launch settings contradicting — or not evidencing —
    the protocol (0126-5, t2-2).

    Any evidenced sandbox other than danger-full-access, or
    approval policy other than never, was collected where
    brains access is not functional — the invalidated pilot
    — and its checker result can never count as a pinned
    observation. With `require_evidence`, ABSENCE is itself
    the problem: a rollout stripped of its turn_context
    records, or a missing rollout with no persisted verified
    settings, evidences nothing about the settings the
    checker ran under, and absence of evidence is never
    affirmative evidence of either mandatory setting."""
    if isinstance(row, dict) and \
            row.get("staged_rollout_sandbox_mismatch"):
        # Contradiction evidence preserved through staging
        # pruning (0126 t5-2): the staged published copy
        # recorded non-protocol settings before it was
        # pruned from the view. Valid source bytes or
        # persisted settings cannot erase that evidence for
        # a checker that still counts.
        return ("its staged published rollout copy recorded "
                "sandbox/approval policies contradicting the "
                "protocol sandbox_mode=danger-full-access "
                "with approval_policy=never (evidence carried "
                "through the staging prune that removed the "
                "copy from the firing view)")
    sandboxes, approvals = _row_launch_settings_evidence(
        row, sessions_tree=sessions_tree)
    bad_sandbox = [s for s in sandboxes
                   if s != "danger-full-access"]
    bad_approval = [a for a in approvals if a != "never"]
    if bad_sandbox or bad_approval:
        return (f"recorded sandbox policies "
                f"{bad_sandbox!r} / approval policies "
                f"{bad_approval!r}, contradicting the "
                "protocol sandbox_mode=danger-full-access "
                "with approval_policy=never")
    if require_evidence and (not sandboxes or not approvals):
        missing = [name for name, vals in (
            ("sandbox_mode=danger-full-access", sandboxes),
            ("approval_policy=never", approvals)) if not vals]
        return ("no affirmative evidence of "
                + " and ".join(missing)
                + " for this checker result (no turn_context "
                "or persisted verified launch settings record "
                "them); absence of launch settings is not "
                "evidence of the protocol sandbox/approval "
                "settings")
    return None


def _frozen_task_refs():
    """{id: {"slug", "prompt"}} for the frozen set; {} if unreadable."""
    refs = {}
    try:
        for t in list_tasks(None):
            try:
                with open(os.path.join(t["_dir"], "prompt.txt")) as f:
                    prompt = f.read()
            except Exception:
                prompt = ""
            refs[t["id"]] = {"slug": t.get("slug"), "prompt": prompt}
    except Exception:
        return {}
    return refs


def _scanner_accepted_name(name):
    """Names the frozen probe's Codex scanner will read at all.

    `probe.scan_codex` skips everything not ending `.jsonl` or
    `.jsonl.zst` (4139 t8): a `.jsonl.bak` rollout the runner
    counted as an eligible root was invisible to the scanner,
    so manifest and metric used different denominators.
    Discovery and validation share this one predicate."""
    return bool(name) and (str(name).endswith(".jsonl")
                           or str(name).endswith(".jsonl.zst"))


def validate_rollout_mapping(selected_rows, order, sessions_tree=None):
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
    probe_invisible = []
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
        elif not _scanner_accepted_name(os.path.basename(src)):
            probe_invisible.append(i)
            invalid.add(i)
            issues.append({"id": i,
                           "reason": "rollout_name_not_probe_visible",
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
    # Ownership (4139 t5): a file whose recorded session id,
    # workspace or prompt belongs to a DIFFERENT frozen task does
    # not certify the task it is assigned to — even once a
    # duplicate collision is removed by replacing the sibling.
    # Recorded identity matching the assigned task, or no recorded
    # identity at all, is not flagged on this axis.
    refs = _frozen_task_refs()
    ownership_mismatches = []
    sandbox_mismatches = []
    for i in ids:
        row = rows_by_id.get(i)
        if row is None or i not in refs:
            continue
        src = row.get("rollout")
        reasons = []
        # A contradiction observed on the staged copy before
        # pruning travels with the row (0126 t5-2): the file
        # itself is gone from the staged view by the time the
        # final selection is computed, so the row is the only
        # place that evidence can survive.
        if row.get("staged_rollout_sandbox_mismatch"):
            reasons.append("rollout_sandbox_mismatch")
            sandbox_mismatches.append(i)
        if not src or not os.path.isfile(src):
            if reasons:
                ownership_mismatches.append(i)
                invalid.add(i)
                for reason in reasons:
                    issues.append({"id": i, "reason": reason,
                                   "rollout": src})
            continue
        info = _rollout_ownership(src)
        thread = row.get("thread_id")
        if info["session_id"] and thread and \
                info["session_id"] != thread:
            reasons.append("rollout_session_mismatch")
        # Recorded launch settings (b7f6 t8): a rollout whose
        # own turn_context ran under any sandbox other than
        # danger-full-access (or an approval policy other
        # than never) was collected under settings where
        # brains access is not functional — the invalidated
        # pilot — and certifies nothing, in selection and
        # recovery alike. A rollout recording no turn_context
        # makes no claim on this axis, as elsewhere here.
        if any(s != "danger-full-access"
               for s in info.get("sandbox_policies") or ()) or \
                any(a != "never"
                    for a in info.get("approval_policies") or ()):
            if "rollout_sandbox_mismatch" not in reasons:
                reasons.append("rollout_sandbox_mismatch")
                sandbox_mismatches.append(i)
        if info["cwd"]:
            base = os.path.basename(str(info["cwd"]).rstrip("/"))
            for oid, o in refs.items():
                if oid != i and o.get("slug") and \
                        base == f"{oid}-{o['slug']}":
                    reasons.append("rollout_workspace_mismatch")
            # Recorded launch identity (4139 t6): when the row
            # records the repo it was launched in, the rollout's
            # own cwd must be that repo (basename alone also
            # matches a same-named repo in an unrelated scratch
            # arm).
            repo = row.get("repo")
            if repo and os.path.realpath(str(info["cwd"])) != \
                    os.path.realpath(str(repo)):
                reasons.append("rollout_workspace_mismatch")
        # Sessions-tree containment (4139 t7) is enforced
        # whenever launch information is available (a recorded
        # repo, or an explicit sessions tree for staged probe
        # copies), independently of any recorded cwd: an
        # out-of-arm rollout recording no cwd at all must not
        # skip the arm boundary.
        repo = row.get("repo")
        # One or several trusted trees (b7f6-1/-2): the arm's
        # sessions plus its published probe views. A rollout
        # inside ANY of them is inside the arm boundary.
        expected_sessions = []
        if sessions_tree:
            if isinstance(sessions_tree, (list, tuple, set)):
                expected_sessions = [os.path.realpath(str(t))
                                     for t in sessions_tree if t]
            else:
                expected_sessions = [os.path.realpath(str(sessions_tree))]
        elif repo and os.path.basename(
                os.path.dirname(os.path.realpath(str(repo)))) \
                == "repos":
            _derived_scratch = os.path.dirname(os.path.dirname(
                os.path.realpath(str(repo))))
            _derived = os.path.realpath(os.path.join(
                _derived_scratch, "home", ".codex", "sessions"))
            # A linked sessions dir resolving outside the
            # repo's own scratch root is not a trusted tree
            # (b7f6 t3): no rollout certifies through it.
            if _is_within(_derived, _derived_scratch):
                expected_sessions = [_derived]
            else:
                reasons.append("rollout_outside_arm_sessions")
        if expected_sessions:
            src_real = os.path.realpath(src)
            inside = False
            for tree in expected_sessions:
                try:
                    if os.path.commonpath([src_real, tree]) == tree:
                        inside = True
                        break
                except ValueError:
                    continue
            if not inside:
                reasons.append("rollout_outside_arm_sessions")
        authored = _authored_prompts(info["prompts"])
        if authored:
            own = _norm_ws(refs[i].get("prompt"))
            # The authored launch prompt must BE the assigned
            # frozen prompt (4139 t6/t7), harness wrappers
            # stripped — not merely contain it. Any authored
            # prompt that differs (an appended /think directive,
            # an additional user instruction, a diagnostic's own
            # prompt) was collected under different instructions
            # and does not certify this task. Only a rollout
            # recording no authored prompt is neutral.
            if own and any(_norm_ws(a) != own for a in authored):
                reasons.append("rollout_prompt_mismatch")
        if reasons:
            ownership_mismatches.append(i)
            invalid.add(i)
            for reason in reasons:
                issues.append({"id": i, "reason": reason,
                               "rollout": src})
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
            "thread_rollout_mismatches": in_order(set(mismatched)),
            "probe_invisible_rollout_files":
                in_order(set(probe_invisible)),
            "rollout_ownership_mismatches":
                in_order(set(ownership_mismatches)),
            "rollout_sandbox_mismatches":
                in_order(set(sandbox_mismatches))}


def build_rollout_selection(selected_rows, order, sessions_tree=None):
    """The `rollout_selection` manifest block (4139 turn-4).

    Counts only validated task/thread/file mappings, so the
    manifest and probe-home always agree; any frozen task without
    a valid mapping is named and the sample is reported
    insufficient-sample (the PROTOCOL sample rule's input)."""
    v = validate_rollout_mapping(selected_rows, order,
                                 sessions_tree=sessions_tree)
    thread_ids = [r.get("thread_id") for r in (selected_rows or [])]
    # Frozen-probe eligibility per VALID mapping (4139 t5): kept as
    # its own axis NEXT TO file-mapping validity. A prompt-only
    # rollout maps validly but is ineligible in the binding metric,
    # so the sample is complete only when every frozen task maps
    # validly AND is probe-eligible.
    rows_by_id = {r["id"]: r for r in (selected_rows or [])}
    probe_by_id = {}
    for i in order:
        if i in v["valid"]:
            st = probe_rollout_status(v["valid"][i])
            probe_by_id[i] = st
            if i in rows_by_id:
                rows_by_id[i].update(st)
    probe_eligible = [i for i in order
                       if probe_by_id.get(i, {}).get("eligible")]
    probe_ineligible = [i for i in order
                         if probe_by_id.get(i, {}).get("probe_status")
                         == "ineligible"]
    probe_subagent = [i for i in order
                      if probe_by_id.get(i, {}).get("probe_status")
                      == "subagent"
                      or probe_by_id.get(i, {}).get("subagent")]
    probe_unknown = [i for i in order
                      if probe_by_id.get(i, {}).get("probe_status")
                      in ("unknown", "missing")]
    without_eligible = [i for i in order if i not in probe_eligible]
    return {
        "rule": "thread.started thread_id per task in frozen order, "
                "binding-cohort selection across attempts; rollout "
                "= sessions/**/rollout-*<thread_id>.jsonl under this "
                "arm's CODEX_HOME (never date-window alone), "
                "validated task/thread/file together; measure via "
                "probe-home below, which copies exactly the valid "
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
        "probe_invisible_rollout_files":
            v["probe_invisible_rollout_files"],
        "rollout_ownership_mismatches":
            v["rollout_ownership_mismatches"],
        "rollout_sandbox_mismatches":
            v.get("rollout_sandbox_mismatches", []),
        "rollout_issues": v["issues"],
        "valid_rollout_tasks": [i for i in order if i in v["valid"]],
        "valid_rollout_count": sum(1 for i in order if i in v["valid"]),
        "valid_rollout_files": {i: v["valid"][i] for i in order
                                if i in v["valid"]},
        "tasks_without_selected_rollout": v["invalid_ids"],
        "mapping_status": ("complete" if not v["invalid_ids"]
                           else "insufficient-sample"),
        "probe_eligible_tasks": probe_eligible,
        "probe_eligible_count": len(probe_eligible),
        "probe_primary_root_eligible_tasks": probe_eligible,
        "probe_primary_root_eligible_count": len(probe_eligible),
        "probe_ineligible_tasks": probe_ineligible,
        "probe_subagent_tasks": probe_subagent,
        "probe_unknown_tasks": probe_unknown,
        "probe_decode_status": {
            i: probe_by_id[i]["probe_decode_status"]
            for i in order if i in probe_by_id},
        "tasks_without_eligible_rollout": without_eligible,
        "sample_status": ("complete" if not v["invalid_ids"]
                          and not without_eligible
                          else "insufficient-sample"),
    }


def publish_probe_home_link(scratch, immutable_home, live_codex):
    """Point the convenience `probe-home` name at an immutable view.

    Atomic symlink swing (temp link + rename over a symlink). A
    legacy real-directory probe-home is removed only HERE, i.e.
    at publication time, never while staging (4139 t5)."""
    scratch_abs = os.path.abspath(scratch)
    probe_home = os.path.join(scratch_abs, "probe-home")
    assert_outside_live(probe_home, live_codex)
    target = os.path.abspath(immutable_home)
    assert_outside_live(target, live_codex)
    _require_within_locked_scratch(target, scratch_abs,
                                   "published probe view")
    _require_within_locked_scratch(probe_home, scratch_abs,
                                   "probe-home link")
    if os.path.islink(probe_home) and \
            os.path.realpath(probe_home) == os.path.realpath(target):
        return probe_home
    if os.path.lexists(probe_home) and not os.path.islink(probe_home):
        # Legacy real tree: publication is the point of no return
        # for it (the manifest being published supersedes it).
        if os.path.isdir(probe_home):
            shutil.rmtree(probe_home)
        else:
            os.unlink(probe_home)
    tmp_link = probe_home + ".link-tmp"
    if os.path.lexists(tmp_link):
        os.unlink(tmp_link)
    os.symlink(target, tmp_link)
    os.replace(tmp_link, probe_home)
    return probe_home


def build_probe_home(scratch, selected_rows, live_codex, order=None,
                     defer_publish=False, source_sessions_tree=None):
    """An IMMUTABLE HOME holding ONLY the valid selected rollouts.

    The frozen probe selects by HOME + date window, so pointing it
    at this home measures exactly the final task-to-rollout
    selection, never both attempts of a retried task (turn-2 F4).

    Each selection is built once under
    `probe-homes/<selection-digest>` (4139 t5): the digest covers
    the ordered valid task ids, rollout basenames and the copied
    file contents (never source paths — b7f6 t3), so
    an existing directory of that name IS that selection and is
    reused untouched. The manifest publishes this immutable path
    through its own atomic `results.json` replacement — one
    publication point. The `probe-home` convenience symlink swings
    only at publication (`publish_probe_home_link`, or immediately
    for direct callers passing defer_publish=False); with
    defer_publish=True neither the symlink nor any previous
    immutable view is touched, so a failed manifest write leaves
    the last published manifest measuring its own cohort.

    The staged copies are themselves validated — ownership,
    scanner-visible name, containment in the staged sessions
    tree — before the digest is taken, and copies failing that
    final validation are removed from staging (4139 t8):
    bytes appended to a source between source validation and
    its copy can exclude the task, and such a copy must not
    remain in the published view for the frozen scanner to
    count. No caller can publish a staged-invalid copy."""
    if order is None:
        order = [r["id"] for r in (selected_rows or [])]
    # Source validation runs against the executing arm's
    # trusted sessions trees (b7f6-1) BEFORE any copying, so an
    # out-of-arm rollout (the invalid pilot's, on a legacy row
    # with no recorded repo) never enters the staged view where
    # copying would erase the path evidence distinguishing it.
    if source_sessions_tree is None:
        source_sessions_tree = existing_trusted_trees(scratch)
    valid = validate_rollout_mapping(
        selected_rows, order,
        sessions_tree=source_sessions_tree)["valid"]
    scratch_abs = os.path.abspath(scratch)
    homes = os.path.join(scratch_abs, "probe-homes")
    _require_root_within_scratch(homes, scratch_abs,
                                 "probe-homes root")
    # Every resolved staging destination is validated against
    # the live tree BEFORE anything is created (4139 t7): the
    # probe-homes parent is a distinct path from the singular
    # probe-home link, and checking it only after mkdtemp +
    # makedirs meant those writes had already landed in live
    # when the parent resolved there.
    for dest in (scratch_abs,
                 os.path.join(scratch_abs, "probe-home"), homes):
        assert_outside_live(dest, live_codex)
    os.makedirs(scratch_abs, exist_ok=True)
    assert_outside_live(homes, live_codex)
    os.makedirs(homes, exist_ok=True)
    assert_outside_live(homes, live_codex)
    # Stage independent COPIES of the selected bytes (4139 t6) and
    # derive the digest from the copies actually published: a
    # symlink view changed whenever a source rollout was appended
    # or removed after publication.
    staging = tempfile.mkdtemp(dir=homes, prefix=".staging-")
    try:
        sessions = os.path.join(staging, ".codex", "sessions")
        assert_outside_live(sessions, live_codex)
        os.makedirs(sessions)
        copied = []
        for i in order:
            if i in valid:
                dst = os.path.join(sessions,
                                   os.path.basename(valid[i]))
                shutil.copyfile(valid[i], dst)
                copied.append((i, valid[i], dst))
        staged_rows = []
        for row in (selected_rows or []):
            staged = dict(row)
            if row.get("rollout"):
                staged["rollout"] = os.path.join(
                    sessions, os.path.basename(row["rollout"]))
            staged_rows.append(staged)
        staged_validation = validate_rollout_mapping(
            staged_rows, order, sessions_tree=sessions)
        staged_valid = staged_validation["valid"]
        kept = []
        for i, src, dst in copied:
            if i in staged_valid:
                kept.append((i, src, dst))
            else:
                os.unlink(dst)
        copied = kept
        # Pruning removes the staged FILE, never its sandbox
        # evidence (0126 t5-2): a copy that recorded
        # non-protocol sandbox/approval settings leaves the
        # firing denominator here, but its checker can still
        # count toward pinned task success — and the final
        # verifier, which reads only staged paths, would
        # find a missing file and valid persisted settings.
        # The contradiction is carried on the selected row
        # itself, where final selection and pin verification
        # both refuse it. A copy that staged validly clears
        # any stale mark from an earlier staging.
        staged_sandbox = set(
            staged_validation.get("rollout_sandbox_mismatches")
            or ())
        for row in (selected_rows or []):
            if not isinstance(row, dict):
                continue
            if row.get("id") in staged_sandbox and \
                    row.get("id") not in staged_valid:
                row["staged_rollout_sandbox_mismatch"] = True
            elif row.get("id") in staged_valid:
                row.pop("staged_rollout_sandbox_mismatch", None)
        digest_rows = []
        for i, src, dst in copied:
            # Every staged content hash must SUCCEED before a
            # view is installed (0126 t4-3): hashing an
            # UNREADABLE placeholder into the selection digest
            # named a published view whose own bytes could
            # never reproduce that digest on a later retry.
            # The staging tree is discarded by the handler
            # below; nothing is installed.
            try:
                content = sha256_file(dst)
            except Exception as e:
                raise SystemExit(
                    "refusing: staged rollout copy "
                    f"{os.path.basename(dst)} for {i} cannot "
                    f"be hashed ({type(e).__name__}); a "
                    "selection digest over unhashed bytes "
                    "would name a published view no retry "
                    "can verify. Re-run the arm.") from e
            # Stable provenance (b7f6 t3): the digest names the
            # task, the copied file's basename (which carries the
            # thread id) and the copied bytes — never the source
            # path. Rebinding a row to its published copy changed
            # `src` to the previous digest's own directory, so
            # every fully rejected retry minted a new digest and
            # a new full copy of the identical view.
            digest_rows.append(
                f"{i}\0{os.path.basename(dst)}\0{content}")
    except BaseException:
        shutil.rmtree(staging, ignore_errors=True)
        raise
    digest = sha256_bytes("\n".join(digest_rows).encode())[:24]
    immutable = os.path.join(homes, digest)
    assert_outside_live(immutable, live_codex)

    def _scanner_visible(root):
        # Scanner-visible membership (b7f6-6): every file the
        # frozen probe reads, across BOTH directories it scans
        # (`sessions` and `archived_sessions`, probe.scan_codex),
        # as paths relative to `.codex`.
        out = set()
        codex = os.path.join(root, ".codex")
        for sub in ("sessions", "archived_sessions"):
            base = os.path.join(codex, sub)
            for dirpath, _dirs, filenames in os.walk(
                    base,
                    onerror=_refuse_enumeration_error_allow_absent):
                for fn in filenames:
                    if _scanner_accepted_name(fn):
                        out.add(os.path.relpath(
                            os.path.join(dirpath, fn), codex))
        return out

    def _view_contained(tree):
        # A reused published view must be physically inside
        # this scratch's probe-homes with link-free scanner
        # roots (b7f6 t4): a `.codex/sessions` link to another
        # arm made the agreement checks measure that arm's
        # files while naming this view. Links deeper in the
        # scanner trees may resolve only inside the view.
        if os.path.islink(tree) or not _is_within(tree, homes):
            return False
        codex = os.path.join(tree, ".codex")
        for p in (codex, os.path.join(codex, "sessions"),
                  os.path.join(codex, "archived_sessions")):
            if os.path.lexists(p) and (os.path.islink(p)
                                       or not _is_within(p, tree)):
                return False
        for sub in ("sessions", "archived_sessions"):
            base = os.path.join(codex, sub)
            if not os.path.isdir(base):
                continue
            for dirpath, dirnames, filenames in os.walk(
                    base, onerror=_refuse_enumeration_error):
                for name in dirnames + filenames:
                    p = os.path.join(dirpath, name)
                    if os.path.islink(p) and not _is_within(p, tree):
                        return False
        return True

    def _published_matches(tree):
        if not _view_contained(tree):
            return False
        staged = os.path.join(staging, ".codex", "sessions")
        live_tree = os.path.join(tree, ".codex", "sessions")
        if not os.path.isdir(live_tree):
            return False
        # Exact scanner-visible membership, not a subset check
        # (b7f6-6): an extra file — above all under
        # archived_sessions, which the agreement scan of the
        # sessions tree alone never sees — means the recorded
        # probe command would measure a different denominator.
        if _scanner_visible(tree) != _scanner_visible(staging):
            return False
        for name in sorted(os.listdir(staged)):
            p = os.path.join(live_tree, name)
            if os.path.islink(p) or not os.path.isfile(p):
                return False
            try:
                if sha256_file(p) != sha256_file(
                        os.path.join(staged, name)):
                    return False
            except Exception:
                return False
        return True

    # An already-published path is never renamed away, not even
    # briefly (4139 t7): if the digest path holds a view that
    # does not match the staged copies (a pre-t6 symlink view,
    # or stale bytes), the last published manifest still names
    # it. The copied format is published under a new versioned
    # path instead, and the next manifest switches to it
    # atomically; the old path stays available to its readers.
    destination = None
    version = 0
    while destination is None:
        suffix = "" if version == 0 else (
            "-copied" if version == 1 else f"-copied-{version}")
        candidate = os.path.join(homes, digest + suffix)
        assert_outside_live(candidate, live_codex)
        if os.path.isdir(candidate) and _published_matches(candidate):
            shutil.rmtree(staging, ignore_errors=True)
            destination = candidate
        elif not os.path.lexists(candidate):
            try:
                os.rename(staging, candidate)
            except OSError:
                if not (os.path.isdir(candidate)
                        and _published_matches(candidate)):
                    raise
                shutil.rmtree(staging, ignore_errors=True)
            destination = candidate
        else:
            version += 1
    if not defer_publish:
        publish_probe_home_link(scratch_abs, destination, live_codex)
    return destination


def probe_view_eligible_root_files(sessions_dir):
    """Eligible primary roots the frozen scanner sees in a view.

    Mirrors `probe.scan_codex` over one sessions tree (4139
    t8): only scanner-accepted names, first file per session
    id wins, eligibility and subagent exclusion from the
    probe's own parse/session-row — window-free root identity
    (the probe command's date window is the operator's, per
    the protocol covering the run dates). Returns
    {basename: session_id}."""
    probe = _load_probe()
    files = []
    for dirpath, _dirnames, filenames in os.walk(
            sessions_dir,
            onerror=_refuse_enumeration_error_allow_absent):
        for fn in filenames:
            if _scanner_accepted_name(fn):
                files.append(os.path.join(dirpath, fn))
    files.sort()
    seen, out = set(), {}
    for path in files:
        try:
            parsed = probe.parse_codex(probe._iter_file_lines(path))
            status = "decoded" if parsed["calls"] or \
                parsed["has_user_prompt"] else "unknown"
        except Exception as e:
            parsed, status = None, f"unknown:{type(e).__name__}"
        sid = parsed.get("session_id") if parsed else None
        if sid and sid in seen:
            continue
        if sid:
            seen.add(sid)
        row = probe._session_row("codex", path, parsed, status,
                                 "stream")
        if row.get("eligible") and not row.get("subagent"):
            out[os.path.basename(path)] = sid
    return out


def build_probe_home_and_selection(scratch, selected_rows, live_codex,
                                   order=None, defer_publish=False,
                                   source_sessions_tree=None,
                                   manifest=None):
    """Stage the probe view once; derive the selection from it.

    Computing sample status from the source files and only then
    copying them let the manifest declare ten eligible roots
    while the published view held nine (4139 t7: a source that
    became unavailable between the two steps). Here the copies
    are staged once and ownership, eligibility and every count
    in the published selection are derived from those staged
    copies — so the manifest can only ever declare what its
    own probe view contains, whatever happens to the sources
    afterwards. A pre-staging source validation is kept only
    for its failure-kind diagnostics on tasks the staged view
    cannot certify. Staging prunes copies that fail final
    staged validation and, before anything is returned for
    publication, the eligible primary roots the frozen
    scanner sees in the view are verified against the
    selection's eligible tasks (4139 t8) — one staged copy is
    the single source for eligibility, view contents and the
    scanner check alike. Returns (probe_home,
    rollout_selection)."""
    if order is None:
        order = [r["id"] for r in (selected_rows or [])]
    # Source validation against the executing arm's trusted
    # sessions trees (b7f6-1), derived from the scratch layout
    # when not passed explicitly (main passes its CODEX_HOME
    # trees): staging copies bytes, and copying an out-of-arm
    # rollout would erase the path evidence against it.
    if source_sessions_tree is None:
        source_sessions_tree = existing_trusted_trees(scratch)
    source_sel = build_rollout_selection(
        selected_rows, order, sessions_tree=source_sessions_tree)
    probe_home = build_probe_home(
        scratch, selected_rows, live_codex, order=order,
        defer_publish=defer_publish,
        source_sessions_tree=source_sessions_tree)
    staged_sessions = os.path.join(probe_home, ".codex", "sessions")
    staged_rows = []
    for row in (selected_rows or []):
        staged = dict(row)
        src = row.get("rollout")
        if src:
            staged["rollout"] = os.path.join(
                staged_sessions, os.path.basename(src))
        staged_rows.append(staged)
    staged_sel = build_rollout_selection(
        staged_rows, order, sessions_tree=staged_sessions)
    # The rows the manifest publishes carry the staged copies'
    # probe verdicts — the bytes actually measured. Every row
    # gets an explicit FINAL status (b7f6-7): a row whose
    # staged copy is missing or invalid was once published
    # with its source stamps (eligible=true) in the same
    # manifest whose selection counted it ineligible.
    staged_by_id = {r["id"]: r for r in staged_rows}
    staged_valid_ids = set(staged_sel["valid_rollout_tasks"])
    for row in (selected_rows or []):
        staged = staged_by_id.get(row["id"]) or {}
        if row["id"] in staged_valid_ids:
            for k in ("eligible", "probe_eligible",
                      "probe_eligible_any", "subagent",
                      "probe_decode_status", "probe_status"):
                if k in staged:
                    row[k] = staged[k]
        else:
            row["eligible"] = False
            row["probe_eligible"] = False
            row["probe_eligible_any"] = False
            row["subagent"] = False
            row["probe_decode_status"] = None
            row["probe_status"] = "missing"
    # Counts are the staged view's alone. Source diagnostics
    # (duplicate/mismatch kinds the staged view can only report
    # as missing) are merged in for tasks the view cannot
    # certify, without ever moving a count.
    source_valid = set(source_sel["valid_rollout_tasks"])
    staged_valid = set(staged_sel["valid_rollout_tasks"])
    final_valid = list(staged_sel["valid_rollout_tasks"])
    final = dict(staged_sel)
    issues = list(staged_sel["rollout_issues"])
    seen_issues = {(x.get("id"), x.get("reason")) for x in issues}
    for x in source_sel["rollout_issues"]:
        key = (x.get("id"), x.get("reason"))
        if x.get("id") not in staged_valid and key not in seen_issues:
            issues.append(x)
            seen_issues.add(key)
    for i in order:
        if i in source_valid and i not in staged_valid:
            issues.append({"id": i,
                           "reason": "missing_from_probe_home",
                           "rollout": os.path.join(
                               staged_sessions,
                               os.path.basename(
                                   source_sel["valid_rollout_files"]
                                   .get(i, "")))})
    final["rollout_issues"] = issues
    for key in ("missing_thread_ids", "missing_rollout_files",
                "duplicate_thread_ids", "duplicate_rollout_files",
                "duplicate_rollout_basenames",
                "thread_rollout_mismatches",
                "probe_invisible_rollout_files",
                "rollout_ownership_mismatches",
                "rollout_sandbox_mismatches"):
        merged_ids = set(staged_sel[key]) | {
            i for i in source_sel[key] if i not in staged_valid}
        final[key] = [i for i in order if i in merged_ids] + [
            i for i in staged_sel[key] if i not in order]
    final["valid_rollout_files"] = {
        i: source_sel["valid_rollout_files"].get(
            i, staged_sel["valid_rollout_files"][i])
        for i in final_valid}
    final["probe_home_rollout_files"] = {
        i: staged_sel["valid_rollout_files"][i] for i in final_valid}
    final["probe_home_rollout_count"] = len(final_valid)
    # Scanner agreement, verified on the view itself before
    # publication (4139 t8): the eligible primary roots the
    # frozen scanner finds in these staged copies must be
    # exactly the files of the tasks this selection calls
    # probe-eligible. Any divergence refuses here, before a
    # manifest naming this view can be written.
    view_eligible = probe_view_eligible_root_files(staged_sessions)
    # The frozen scanner also reads archived_sessions (b7f6-6):
    # an eligible root there is part of the measured view, so
    # it joins the agreement check under a distinct key.
    archived_sessions = os.path.join(
        probe_home, ".codex", "archived_sessions")
    if os.path.isdir(archived_sessions):
        for base, sid in probe_view_eligible_root_files(
                archived_sessions).items():
            view_eligible[f"archived_sessions/{base}"] = sid
    manifest_eligible = {
        os.path.basename(staged_sel["valid_rollout_files"][i])
        for i in staged_sel["probe_eligible_tasks"]}
    if set(view_eligible) != manifest_eligible:
        raise SystemExit(
            "refusing: staged probe view and selection disagree "
            "on eligible primary roots (scanner sees " +
            ", ".join(sorted(view_eligible)) + "; selection "
            "declares " + ", ".join(sorted(manifest_eligible)) +
            "); no manifest may publish counts its own probe "
            "view does not reproduce. Re-run the arm.")
    final["probe_view_eligible_roots"] = view_eligible
    # Published task rows and the selection must agree on
    # eligibility (b7f6-7): one manifest, one answer.
    _row_eligible_set = {r["id"] for r in (selected_rows or [])
                         if r.get("eligible")}
    row_eligible = [i for i in order if i in _row_eligible_set]
    if row_eligible != list(final["probe_eligible_tasks"]):
        raise SystemExit(
            "refusing: published task rows marked eligible (" +
            ", ".join(row_eligible) + ") do not equal the "
            "selection's probe-eligible tasks (" +
            ", ".join(final["probe_eligible_tasks"]) +
            "); no manifest may give two answers about whether "
            "a task contributed a measured rollout.")
    # Final staged binding rows are re-verified against the
    # manifest being published (b7f6 t2): staging re-derives
    # eligibility from the staged copies, so a row that was
    # prompt-only (ineligible, non-binding) at merge-time
    # verification can become binding here; without this
    # check an unpinned row joined a pin-verified manifest's
    # measured denominator after the only verification ran.
    if manifest is not None:
        # Contributors verify against their STAGED paths and
        # the staged sessions root (0126 t4-2): the mutable
        # source rollout can gain (or lose) launch evidence
        # after staging, so certifying from it published
        # pinned rows whose own published bytes refuse the
        # same verifier on recovery. Independently persisted
        # per-launch settings travel with the staged row
        # copies and continue to certify on their own.
        verify_manifest_config_matches_cohort(
            manifest, staged_rows,
            probe_eligible_ids=final["probe_eligible_tasks"],
            sessions_tree=staged_sessions)
    return probe_home, final


def _is_sha256(value):
    return isinstance(value, str) and len(value) == 64 and \
        all(c in "0123456789abcdef" for c in value.lower())


MANDATORY_LAUNCH_SETTINGS = {
    "sandbox_mode": "danger-full-access",
    "approval_policy": "never",
}


def _pin_launch_settings_problem(pin):
    """Explicit pin settings contradicting the protocol (0126-7).

    PROTOCOL.md mandates danger-full-access/never; a control
    document that explicitly names the invalid pilot's
    workspace-write/on-request once validated, verified and
    fingerprinted identically to the genuine control, so an
    affirmative certification could describe a configuration
    nobody measured. An explicit contradiction refuses at
    load; absence makes no claim (summary identities)."""
    if not isinstance(pin, dict):
        return None
    bad = [f"{k}={pin.get(k)!r} (protocol mandates {v!r})"
           for k, v in MANDATORY_LAUNCH_SETTINGS.items()
           if pin.get(k) is not None and pin.get(k) != v]
    if bad:
        return ("explicit launch settings contradict the "
                "mandatory protocol sandbox settings: "
                + ", ".join(bad))
    return None


def validate_pin(pin, source="pin file"):
    """A pin that can certify `pin_verified` pins EVERY input.

    An empty or unrelated JSON document (`{}` — the wrong file
    passed to --pin-file) once loaded as a present-but-falsy pin:
    the verifiers skipped every check while the manifest still
    recorded pin_verified=true (b7f6 t3). A usable pin names the
    AGENTS hash, the model and effort, and the skills tree (its
    aggregate must be the aggregate OF its file map, so a
    document that merely carries the right keys with unrelated
    values refuses too)."""
    if not isinstance(pin, dict) or not pin:
        raise SystemExit(
            f"refusing: {source} is not a pinned BEFORE inputs "
            "document (empty or non-object JSON); it checks no "
            "input, so it cannot certify a result comparable to "
            "BEFORE. Pass the committed pinned-before-inputs.json "
            "(or a recorded matched control), or run --no-pin "
            "for a non-comparable diagnostic.")
    problems = []
    _launch_problem = _pin_launch_settings_problem(pin)
    if _launch_problem:
        problems.append(_launch_problem)
    if not _is_sha256(pin.get("agents_sha256")):
        problems.append("agents_sha256 (64-hex sha256)")
    for key in ("model", "effort"):
        if not (isinstance(pin.get(key), str) and pin[key].strip()):
            problems.append(f"{key} (non-empty string)")
    skills = pin.get("skills")
    if not isinstance(skills, dict):
        problems.append("skills (object)")
    else:
        files = skills.get("files")
        if not _is_sha256(skills.get("aggregate_sha256")):
            problems.append("skills.aggregate_sha256 (64-hex sha256)")
        if not isinstance(files, dict) or any(
                not isinstance(k, str) or not isinstance(v, str)
                or not (_is_sha256(v)
                        or v.startswith("UNREADABLE:"))
                for k, v in (files or {}).items()):
            problems.append(
                "skills.files (map of path -> sha256/UNREADABLE)")
        elif _is_sha256(skills.get("aggregate_sha256")):
            rows = [f"{rel}\0{files[rel]}" for rel in sorted(files)]
            if sha256_bytes("\n".join(rows).encode()) != \
                    skills["aggregate_sha256"]:
                problems.append(
                    "skills.aggregate_sha256 (must be the aggregate "
                    "of skills.files)")
        if isinstance(files, dict) and \
                skills.get("file_count") is not None and \
                skills["file_count"] != len(files):
            problems.append("skills.file_count (!= len(skills.files))")
    # A duplicate top-level summary aggregate must agree with
    # the nested map (b7f6 t6): in-home verification reads the
    # nested tree while identity/fingerprinting read summaries,
    # so a conflict would certify two different controls.
    if pin.get("skills_aggregate_sha256") is not None:
        if not _is_sha256(pin.get("skills_aggregate_sha256")):
            problems.append(
                "skills_aggregate_sha256 (64-hex sha256)")
        elif _skills_aggregate_conflict(pin):
            problems.append(
                "skills_aggregate_sha256 (conflicts with "
                "skills.aggregate_sha256)")
    if problems:
        raise SystemExit(
            f"refusing: {source} does not pin every BEFORE input "
            f"(invalid/missing: {', '.join(problems)}); a partial "
            "pin checks only some inputs, so it cannot certify a "
            "result comparable to BEFORE. Supply a complete pin "
            "or run --no-pin for a non-comparable diagnostic.")
    return pin


def verify_pinned_settings(model, effort, pin):
    """Prepare settings must match the pin's model/effort.

    Checked alongside the source inputs, before any scratch
    state exists (b7f6 t3): a `--effort low` prepare once
    created the scratch and its lock before refusing."""
    if pin is None:
        return
    for key, value in (("model", model), ("effort", effort)):
        if value is not None and pin.get(key) and \
                value != pin[key]:
            raise SystemExit(
                f"refusing: prepare {key} {value!r} disagrees "
                f"with the pin {key} {pin[key]!r} in the pinned "
                "BEFORE inputs; a pin-verified run must measure "
                "the pinned model/effort. Record a new matched "
                "control or run --no-pin for a non-comparable "
                "diagnostic.")


def load_pin(pin_file):
    """None -> committed pin if present; False -> disabled; str -> that file."""
    if pin_file is False:
        return None
    path = pin_file or PIN_FILE
    if not os.path.exists(path):
        if pin_file:
            raise SystemExit(f"refusing: pin file not found: {path}")
        return None
    try:
        with open(path) as f:
            pin = json.load(f)
    except Exception as e:
        raise SystemExit(
            f"refusing: pin file {path} cannot be read "
            f"({type(e).__name__}); it cannot certify a result "
            "comparable to BEFORE.")
    return validate_pin(pin, source=f"pin file {path}")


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
    if pin is None:
        return
    validate_pin(pin)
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
    elif pin.get("skills") is not None:
        # A pin whose skills tree is empty still pins it (b7f6
        # t3): a non-empty source tree is a different input,
        # checked through the same aggregate, never skipped.
        if skills_dir and os.path.isdir(skills_dir):
            fp = fingerprint_tree(skills_dir)
            if fp["aggregate_sha256"] != \
                    pin["skills"]["aggregate_sha256"]:
                raise SystemExit(
                    "refusing: skills input does not match pinned "
                    "BEFORE skills (pin requires an empty skills "
                    f"tree, source has {fp['file_count']} files). "
                    "Supply pinned inputs via --skills-dir or "
                    "record a new matched control (PROTOCOL.md "
                    "Amendment 2).")


def verify_pinned_snapshot(files, pin):
    """Pin check against ONE captured file map (b7f6 t7).

    The map is the execute snapshot's own `files` — the exact
    bytes the attempt fingerprint and published active layer
    are built from. Verifying AGENTS and the pinned skills
    here, instead of re-opening them from disk, makes it
    impossible to certify a measured hash that disagrees with
    the control: checked bytes and fingerprinted bytes are
    the same capture by construction.
    """
    additions = []
    if pin is None:
        return additions
    validate_pin(pin)
    if not isinstance(files, dict):
        raise SystemExit(
            "refusing: captured execute snapshot has no file "
            "map, so the pinned base cannot be verified "
            "against the bytes that will be fingerprinted.")
    norm = {str(rel).replace(os.sep, "/"): h
            for rel, h in files.items()}
    # Codex gives a global AGENTS.override.md precedence over
    # AGENTS.md (instruction-loading record
    # plan/braind-hooks:01M8DARWJF...), so ANY override in the
    # captured home — even empty — means the effective
    # instructions are not the pinned AGENTS.md (4139 F2).
    if "AGENTS.override.md" in norm:
        raise SystemExit(
            "refusing: AGENTS.override.md is present in the "
            "prepared home; Codex loads it INSTEAD of the "
            "pinned AGENTS.md, so a pin-verified execute would "
            "measure different instructions than BEFORE. Remove "
            "it (no stage owns the instruction layer) or run "
            "--no-pin for a non-comparable diagnostic.")
    if pin.get("agents_sha256"):
        got = norm.get("AGENTS.md")
        if got is None:
            raise SystemExit(
                "refusing: pinned BEFORE AGENTS.md is missing "
                "in prepared home; a pin-verified execute "
                "requires the pinned base to be present, not "
                "only unchanged when present (item-21 F1 "
                "residual: an empty CODEX_HOME once verified "
                "clean). Re-prepare with the pinned input or "
                "run --no-pin for a non-comparable diagnostic.")
        if got != pin["agents_sha256"]:
            raise SystemExit(
                "refusing: prepared AGENTS.md does not match "
                "pinned BEFORE instructions (pinned "
                f"{pin['agents_sha256']}, prepared {got}); a "
                "stage layer must not change that input in a "
                "scratch matched comparison.")
    expected = pin.get("skills", {}).get("files") or {}
    # The actual tree is compared even when the expected map
    # is empty (b7f6 t4): an empty pin pins an empty tree, so
    # every present skill is a stage addition. An absent
    # skills directory is an empty actual tree in the capture.
    actual = {rel[len("skills/"):]: h for rel, h in norm.items()
              if rel.startswith("skills/")}
    bad = sorted(r for r in expected
                 if actual.get(r.replace(os.sep, "/")) != expected[r])
    if bad:
        raise SystemExit(
            "refusing: pinned BEFORE skill files changed or "
            "missing in prepared home: " + ", ".join(bad[:10]))
    expected_norm = {r.replace(os.sep, "/") for r in expected}
    additions = sorted(r for r in actual if r not in expected_norm)
    return additions


def verify_pinned_in_home(codex_home, pin, snapshot=None):
    """Execute-time check: pinned base intact; additions reported.

    AGENTS must match the pin exactly (no stage owns that
    layer). Every pinned skill file must be present and
    unchanged; additional skill files are the stage layer and
    are returned, not refused. With no snapshot supplied, one
    is captured here and verified as that single capture
    (b7f6 t7) — never separate reads of the same files.
    """
    if pin is None:
        return []
    if snapshot is None:
        snapshot = snapshot_codex_home(codex_home)
    files = snapshot.get("files") if isinstance(snapshot, dict) \
        else None
    return verify_pinned_snapshot(files, pin)


def verify_pinned_sandbox_settings(codex_home, pin, snapshot=None):
    """Pilot validity is a pinned-arm precondition (b7f6 t8).

    PROTOCOL.md mandates `sandbox_mode=danger-full-access`
    with `approval_policy=never`: under `workspace-write`
    every MCP call requires approval, which `never` then
    blocks, so brains access is not functional and the arm
    cannot serve as BEFORE (Amendment 1 — the retained
    invalid pilot). File ownership and passing checkers
    cannot cure that. The EFFECTIVE config in the measured
    home is checked before launch; when a snapshot is
    supplied the parsed bytes must be the captured bytes.
    Unpinned diagnostics keep their own settings."""
    if pin is None:
        return
    _pin_problem = _pin_launch_settings_problem(pin)
    if _pin_problem:
        raise SystemExit(
            f"refusing: control pin {_pin_problem}; a pin "
            "describing the invalid pilot's settings cannot "
            "certify a run measured under different ones. "
            "Supply the genuine control pin or run --no-pin.")
    path = os.path.join(codex_home, "config.toml")
    if not os.path.isfile(path):
        raise SystemExit(
            "refusing: pinned execute requires a config.toml "
            f"recording the protocol sandbox settings in "
            f"{codex_home}; without one the effective sandbox "
            "cannot be established as danger-full-access.")
    with open(path, "rb") as f:
        data = f.read()
    files = snapshot.get("files") if isinstance(snapshot, dict) \
        else None
    if isinstance(files, dict) and "config.toml" in files and \
            sha256_bytes(data) != files["config.toml"]:
        raise SystemExit(
            "refusing: config.toml changed between the "
            "execute snapshot capture and the sandbox-settings "
            "check; the settings that would launch are not "
            "the fingerprinted bytes.")
    settings = {}
    try:
        import tomllib
        doc = tomllib.loads(data.decode("utf-8"))
        if isinstance(doc, dict):
            settings = doc
    except ImportError:
        settings = {}
    except Exception as e:
        raise SystemExit(
            "refusing: config.toml in the prepared home "
            f"cannot be parsed ({type(e).__name__}), so its "
            "effective sandbox/approval settings cannot be "
            "established for a pinned run.")
    if not settings:
        # Fallback for interpreters without tomllib: the
        # top-level assignments precede the first table.
        for line in data.decode("utf-8", "replace").splitlines():
            s = line.strip()
            if s.startswith("["):
                break
            if "=" in s and not s.startswith("#"):
                k, v = s.split("=", 1)
                settings[k.strip()] = v.strip().strip("\"'")
    sandbox = settings.get("sandbox_mode")
    approval = settings.get("approval_policy")
    if sandbox != "danger-full-access" or approval != "never":
        raise SystemExit(
            "refusing: a pin-verified arm requires the "
            "protocol sandbox settings "
            'sandbox_mode="danger-full-access" and '
            'approval_policy="never" (PROTOCOL.md Amendment '
            f"1), but the prepared config records "
            f"sandbox_mode={sandbox!r}, "
            f"approval_policy={approval!r}; under "
            "workspace-write every brains MCP call requires "
            "approval that `never` blocks, so such an arm is "
            "the invalidated pilot, not a BEFORE control. "
            "Fix the prepared config or run --no-pin for a "
            "non-comparable diagnostic.")


def verify_launch_inputs_unchanged(codex_home, expected_fingerprint,
                                   pin_verified, arm, model, effort,
                                   pin=None, context="launch"):
    """Per-launch certification of the effective inputs (t8).

    One pre-run fingerprint once certified ten tasks even
    though AGENTS.md changed after the fifth launch: later
    tasks read the shared home at THEIR launch, including
    through skill symlinks whose targets live outside the
    scratch lock. Before every launch (and before the
    attempt is recorded) the home is re-captured, the pinned
    base and sandbox settings are re-verified against that
    capture, and its fingerprint must still be the attempt
    fingerprint — any drift refuses instead of stamping the
    original fingerprint on rows launched under other
    inputs. Codex runtime state does not move the
    fingerprint (see `attempt_config_fingerprint`)."""
    snapshot = snapshot_codex_home(codex_home)
    if pin is not None:
        verify_pinned_snapshot(snapshot.get("files"), pin)
        verify_pinned_sandbox_settings(
            codex_home, pin, snapshot=snapshot)
    current = attempt_config_fingerprint(
        pin_verified, snapshot, arm, model, effort, pin=pin)
    expected = _fingerprint_value(expected_fingerprint)
    if current["fingerprint_sha256"] != expected:
        raise SystemExit(
            f"refusing: effective inputs changed {context} "
            "(config fingerprint drift: attempt certified "
            f"{str(expected)[:12]}, the prepared home now "
            f"measures "
            f"{current['fingerprint_sha256'][:12]}); later "
            "tasks would launch under different instructions "
            "than the fingerprint on their rows. Restore the "
            "prepared layer and re-run, or use a fresh "
            "scratch.")
    return snapshot


def snapshot_codex_home(codex_home):
    """Active-layer snapshot: every file except auth + session output.

    Session output is excluded ONLY at the CODEX_HOME root
    (b7f6 t7): `sessions/` and `archived_sessions/` there are
    Codex's rollout trees, but a directory named `sessions`
    nested under a staged skill or agent holds that layer's
    own resources — pruning it at any depth let two attempts
    with different skill instructions share one fingerprint.
    Nested resources are effective inputs and are captured."""
    files = {}
    for dirpath, dirnames, filenames in os.walk(
            codex_home, followlinks=True,
            onerror=_refuse_enumeration_error):
        dirnames.sort()
        rel_dir = os.path.relpath(dirpath, codex_home)
        _parts = [] if rel_dir == "." else rel_dir.split(os.sep)
        if (_parts and _parts[0] in ("sessions", "archived_sessions")) \
                or "__pycache__" in _parts:
            dirnames[:] = []
            continue
        if rel_dir == ".":
            dirnames[:] = [d for d in dirnames
                           if d not in ("sessions",
                                        "archived_sessions",
                                        "__pycache__")]
        else:
            dirnames[:] = [d for d in dirnames
                           if d != "__pycache__"]
        for fn in sorted(filenames):
            if fn == "auth.json" and rel_dir == ".":
                continue
            p = os.path.join(dirpath, fn)
            rel = os.path.relpath(p, codex_home)
            try:
                files[rel] = sha256_file(p)
            except Exception as e:
                files[rel] = f"UNREADABLE:{type(e).__name__}"
    # The HOME-level skill root the launcher also loads
    # (0126-3): tasks launch with HOME=<scratch>/home and
    # CODEX_HOME=<HOME>/.codex, so Codex resolves
    # $HOME/.agents/skills from exactly CODEX_HOME's parent
    # in the prepared layout (`load_prepared` enforces that
    # layout). It is captured under an `@home/` key prefix so
    # per-launch drift there moves the attempt fingerprint
    # exactly as drift under CODEX_HOME/skills does.
    _abs_home = os.path.abspath(codex_home)
    if os.path.basename(_abs_home) == ".codex":
        _agents_skills = os.path.join(
            os.path.dirname(_abs_home), ".agents", "skills")
        if os.path.isdir(_agents_skills):
            for dirpath, dirnames, filenames in os.walk(
                    _agents_skills, followlinks=True,
                    onerror=_refuse_enumeration_error):
                dirnames.sort()
                dirnames[:] = [d for d in dirnames
                               if d != "__pycache__"]
                for fn in sorted(filenames):
                    p = os.path.join(dirpath, fn)
                    rel = "@home/.agents/skills/" + \
                        os.path.relpath(p, _agents_skills) \
                        .replace(os.sep, "/")
                    try:
                        files[rel] = sha256_file(p)
                    except Exception as e:
                        files[rel] = \
                            f"UNREADABLE:{type(e).__name__}"
    rows = [f"{rel}\0{files[rel]}" for rel in sorted(files)]
    return {"file_count": len(files),
            "aggregate_sha256": sha256_bytes("\n".join(rows).encode()),
            "files": files,
            "hook_scripts": hook_script_digests(codex_home)}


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


def resolve_prepare_inputs(live_codex, live_skills, pin_file=None,
                           extra_config=None, agents_file=None,
                           skills_dir=None, model=None, effort=None,
                           pin=_PIN_UNSET):
    """Resolve + verify ALL prepare inputs, read-only (b7f6 t2).

    Nothing is created or written here, so the CLI can run it
    before even the scratch lock exists: a refused prepare
    leaves no filesystem state, as PROTOCOL promises (prepare
    verifies BEFORE writing anything). `prepare_home` calls it
    again under the lock, so the authoritative check still
    happens with exclusive ownership of the scratch root. A
    caller that already loaded the pin passes that ONE object
    (b7f6 t6): every check then consumes the same snapshot of
    the pin file instead of re-reading it."""
    if pin is _PIN_UNSET:
        pin = load_pin(pin_file)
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
    verify_pinned_settings(model, effort, pin)
    return {"pin": pin, "agents_src": agents_src,
            "agents_bytes": agents_bytes, "skills_src": skills_src,
            "extra": extra}


def _plugins_frozen_marker(codex_home):
    return os.path.join(codex_home, "plugins-frozen.json")


def _write_plugins_frozen_marker(codex_home, live_codex, source):
    fp = fingerprint_tree(os.path.join(codex_home, "plugins"))
    safe_write_json(
        _plugins_frozen_marker(codex_home),
        {"source": source,
         "file_count": fp["file_count"],
         "aggregate_sha256": fp["aggregate_sha256"]},
        live_codex)
    return fp


def _snapshot_attempt_link_problem(scratch, snap):
    """A retained snapshot no measured attempt names (t5-4).

    The snapshot file alone is not historical evidence: a
    partial or substituted document containing only the
    current plugin file map once established the marker.
    The snapshot must be THE snapshot a recorded measured
    attempt measured — an attempt record's (or the
    published manifest's) fingerprint core / active layer
    naming its aggregate (and file count, when recorded).
    Returns a problem string, or None when linked."""
    agg = snap.get("aggregate_sha256") if isinstance(snap, dict) \
        else None
    count = snap.get("file_count") if isinstance(snap, dict) \
        else None

    def _ref(doc):
        if not isinstance(doc, dict):
            return None, None
        inputs = doc.get("effective_inputs")
        inputs = inputs if isinstance(inputs, dict) else {}
        ref_agg = doc.get("snapshot_aggregate_sha256") or \
            inputs.get("snapshot_aggregate_sha256")
        ref_count = doc.get("snapshot_file_count")
        if ref_count is None:
            ref_count = inputs.get("snapshot_file_count")
        return ref_agg, ref_count

    candidates = []
    for rec in discover_attempt_records(scratch):
        candidates.append(rec.get("config_fingerprint"))
    results_path = os.path.join(scratch, "results.json")
    _require_within_locked_scratch(
        results_path, scratch, "published manifest")
    if os.path.isfile(results_path) and \
            not os.path.islink(results_path):
        try:
            with open(results_path) as f:
                published = json.load(f)
        except Exception:
            published = None
        if isinstance(published, dict):
            candidates.append(published.get("config_fingerprint"))
            candidates.append(published.get("active_layer"))
            for a in (published.get("attempts") or []):
                if isinstance(a, dict):
                    candidates.append(a.get("config_fingerprint"))
                    candidates.append(a.get("active_layer"))
    for cand in candidates:
        ref_agg, ref_count = _ref(cand)
        if ref_agg is not None and ref_agg == agg and \
                (ref_count is None or count is None
                 or ref_count == count):
            return None
    return ("no measured attempt record or published "
            "manifest in this scratch names the retained "
            f"execute snapshot (aggregate {agg!r}), so the "
            "snapshot is not tied to any measured attempt "
            "and cannot certify the historical plugin tree")


def _empty_tree_unfrozen_dirs(root):
    """Directories of an empty tree population could use.

    An empty cache is frozen only when NO directory in it
    can gain a file (0126 t5-6): a read-only plugin root
    with a writable `cache` child still populates during
    the first launch. Linked directories cannot be proven
    frozen from here and count as unfrozen."""
    out = []
    for dirpath, dirnames, _filenames in os.walk(root):
        for d in dirnames:
            if os.path.islink(os.path.join(dirpath, d)):
                out.append(os.path.join(dirpath, d))
        try:
            mode = os.stat(dirpath).st_mode
        except OSError:
            out.append(dirpath)
            continue
        if mode & 0o222:
            out.append(dirpath)
    return out


def _freeze_empty_plugin_tree(root):
    """Freeze every directory of an empty plugin tree.

    Population must be impossible at freeze time (0126
    t5-6), so descendants freeze with the root, deepest
    first. A linked directory is never chmodded through:
    it makes the tree unfreezable here and is reported.
    Returns a problem string, or None when frozen."""
    dirs = []
    for dirpath, dirnames, _filenames in os.walk(root):
        for d in dirnames:
            p = os.path.join(dirpath, d)
            if os.path.islink(p):
                return ("the empty plugin tree contains a "
                        f"linked directory ({p}) whose target "
                        "cannot be frozen from this arm")
        dirs.append(dirpath)
    for d in reversed(dirs):
        os.chmod(d, 0o555)
    return None


def _establish_plugin_marker_from_snapshot(codex_home, scratch,
                                           live_codex):
    """Establish the marker for a previous runner's tree (t4-6).

    Scratches prepared before the completeness marker existed
    copied the plugin tree without recording one; requiring
    it unconditionally locked out retries of otherwise
    verifiable completed attempts. The current plugin files
    are compared against the retained execute snapshot tied
    to the measured attempt (its own file map must recompute
    to its recorded aggregate); only an exact match writes
    the marker. Returns the established fingerprint, or a
    problem string when the historical evidence is
    insufficient or contradicted."""
    dst = os.path.join(codex_home, "plugins")
    # Canonical containment BEFORE anything is read,
    # fingerprinted, chmodded or marked (0126 t5-3): in a
    # restored scratch whose plugins child links to another
    # arm, migration once set that arm's empty directory to
    # 0555 while holding only this arm's lock. Migration
    # writes only inside the locked scratch.
    _require_within_locked_scratch(codex_home, scratch,
                                   "CODEX_HOME")
    _require_within_locked_scratch(dst, scratch, "plugin tree")
    _require_within_locked_scratch(
        _plugins_frozen_marker(codex_home), scratch,
        "plugin-cache completeness marker")
    snap_path = os.path.join(scratch, "execute-snapshot.json")
    _require_within_locked_scratch(
        snap_path, scratch, "retained execute snapshot")
    try:
        with open(snap_path) as f:
            snap = json.load(f)
    except Exception as e:
        return (f"no retained execute snapshot can be read at "
                f"{snap_path} ({type(e).__name__})")
    files = snap.get("files") if isinstance(snap, dict) else None
    if not isinstance(files, dict):
        return ("the retained execute snapshot carries no "
                "file map to verify the plugin tree against")
    # The snapshot must be verifiable on its own terms AND
    # tied to a measured attempt (0126 t5-4): the aggregate
    # check is unconditional (a document with only the
    # current plugin file map once reached the marker
    # writer), and a recorded attempt in this scratch must
    # name this snapshot. Absent either, nothing is written.
    rows = [f"{rel}\0{files[rel]}" for rel in sorted(files)]
    if not _is_sha256(snap.get("aggregate_sha256")) or \
            sha256_bytes("\n".join(rows).encode()) != \
            snap["aggregate_sha256"]:
        return ("the retained execute snapshot's file map "
                "does not recompute to a recorded aggregate, "
                "so it cannot certify the measured plugin tree")
    if snap.get("file_count") is not None and \
            snap["file_count"] != len(files):
        return ("the retained execute snapshot's recorded "
                "file count does not match its file map, so "
                "it cannot certify the measured plugin tree")
    _link_problem = _snapshot_attempt_link_problem(scratch, snap)
    if _link_problem:
        return _link_problem
    expected = {str(rel).replace(os.sep, "/")[len("plugins/"):]: h
                for rel, h in files.items()
                if str(rel).replace(os.sep, "/")
                .startswith("plugins/")}
    fp = fingerprint_tree(dst)
    # The live tree is compared under the historical
    # snapshot WRITER's file-selection rules (0126 t5-5):
    # `snapshot_codex_home` excludes `__pycache__` at any
    # depth, so derived Python bytecode in an otherwise
    # unchanged historical tree does not change its
    # identity. The current-format marker (written below
    # over the full fingerprint) governs from here on.
    current = {str(rel).replace(os.sep, "/"): h
               for rel, h in fp["files"].items()
               if "__pycache__" not in
               str(rel).replace(os.sep, "/").split("/")}
    if current != expected:
        return (f"the current plugin tree ({len(current)} "
                f"file(s)) does not match the plugin files "
                f"the retained execute snapshot measured "
                f"({len(expected)} file(s))")
    if fp["file_count"] == 0:
        # A frozen empty tree stays empty from establishment
        # onward (0126 t4-5), exactly as at creation — every
        # descendant directory freezes with the root, so no
        # writable cache child can populate during T01
        # (0126 t5-6).
        _freeze_problem = _freeze_empty_plugin_tree(dst)
        if _freeze_problem:
            return _freeze_problem
    return _write_plugins_frozen_marker(
        codex_home, live_codex,
        "established from retained execute snapshot "
        "(pre-marker runner)")


def verify_plugin_cache_frozen(codex_home, scratch=None,
                               live_codex=None):
    """Preflight: the frozen plugin tree is complete (t3-5).

    A cold scratch (no plugin tree at all) or a partial one
    (no completeness marker, or a tree that no longer matches
    the fingerprint recorded when it was frozen — an
    interrupted copy, a lost file, cache populated during a
    task) refuses BEFORE the first measured task, never after
    spending it. A markerless tree in a locked scratch whose
    retained execute snapshot proves it unchanged since the
    measured attempt establishes its marker instead of
    refusing (0126 t4-6). Returns the verified fingerprint."""
    dst = os.path.join(codex_home, "plugins")
    marker = _plugins_frozen_marker(codex_home)
    if not os.path.isdir(dst):
        raise SystemExit(
            "refusing: plugin cache is cold — no frozen "
            f"plugin tree at {dst}; the first measured task "
            "would run against whatever the cache populates "
            "during it instead of one frozen skill set. "
            "Re-prepare the scratch so the plugin tree is "
            "frozen and verified before T01.")
    if not os.path.isfile(marker):
        established = None
        if scratch and live_codex:
            established = _establish_plugin_marker_from_snapshot(
                codex_home, scratch, live_codex)
        if not isinstance(established, dict):
            detail = (f" ({established})" if established else "")
            raise SystemExit(
                "refusing: plugin tree at "
                f"{dst} carries no completeness marker "
                f"({marker}){detail}; a partially copied or "
                "unverified plugin cache cannot be the frozen "
                "skill set a measured task sees. Re-prepare "
                "the scratch so the plugin tree is "
                "materialized and verified before T01.")
    try:
        with open(marker) as f:
            recorded = json.load(f)
    except Exception as e:
        raise SystemExit(
            f"refusing: plugin-cache completeness marker "
            f"{marker} cannot be read ({type(e).__name__}); "
            "the frozen plugin tree is unverifiable. "
            "Re-prepare the scratch.")
    fp = fingerprint_tree(dst)
    if not isinstance(recorded, dict) or \
            recorded.get("file_count") != fp["file_count"] or \
            recorded.get("aggregate_sha256") != \
            fp["aggregate_sha256"]:
        raise SystemExit(
            "refusing: plugin tree at "
            f"{dst} does not match the fingerprint recorded "
            "when it was frozen (recorded "
            f"{(recorded or {}).get('file_count')!r} files / "
            f"{str((recorded or {}).get('aggregate_sha256'))[:12]}, "
            f"found {fp['file_count']} files / "
            f"{fp['aggregate_sha256'][:12]}); a partial, "
            "drifted or mid-population plugin cache must "
            "refuse before the first measured task. Restore "
            "the frozen plugin tree or re-prepare.")
    # A frozen EMPTY tree must stay empty from creation,
    # including during the first launch (0126 t4-5): the
    # retained BEFORE arm's cache populated during T01, so
    # T01 saw zero plugin roots and T02+ five. The empty
    # tree is frozen read-only at creation; a writable empty
    # tree is not a frozen configuration, whatever its
    # marker records, and refuses before T01 is spent.
    if fp["file_count"] == 0:
        # Structural proof covers EVERY directory (0126
        # t5-6): checking only the root's mode accepted a
        # read-only root containing a writable `cache`
        # child the first launch could still populate.
        unfrozen = _empty_tree_unfrozen_dirs(dst)
        if unfrozen:
            raise SystemExit(
                "refusing: frozen plugin tree at "
                f"{dst} is empty but WRITABLE (unfrozen "
                f"directories: {', '.join(unfrozen[:4])}), so "
                "the first measured launch could populate "
                "it and later tasks would see a different "
                "skill set than T01; an empty marker freezes "
                "an empty tree only when population is "
                "impossible in every descendant directory. "
                "Re-prepare the scratch so the empty plugin "
                "tree is frozen read-only before T01.")
    return fp


def freeze_plugin_skill_roots(codex_home, live_codex):
    """Freeze the plugin skill set at scratch creation (0126 t2-4).

    Historical note: the retained genuine BEFORE arm was
    measured cold — its T01 developer instructions list zero
    plugin skill roots while T02–T10 each list five, because
    Codex populated `plugins/cache` DURING T01. Those ten
    tasks therefore did not all see one skill set, and a
    cold scratch today would trip the per-launch drift check
    only after spending its first measured task. The live
    plugin tree is materialized into the scratch CODEX_HOME
    BEFORE the first measured task (links dereferenced, so
    later live changes cannot move the frozen bytes), the
    execute snapshot fingerprints exactly that state, and
    the drift check then holds it fixed through the last
    task. An already-present plugin tree is never
    overwritten: it is the state earlier tasks measured.

    Completeness is verified, never assumed (0126 t3-5):
    the tree is copied to a temporary sibling, fingerprint-
    compared against the live source, and only then renamed
    into place and marked with its frozen fingerprint
    (`plugins-frozen.json`). A cold live source (no plugins
    directory) freezes a stable EMPTY tree with the same
    marker, so "absent" is a verified configuration rather
    than a cache that populates during T01. An
    already-present tree must verify against its marker —
    a partially copied tree refuses instead of passing."""
    src = os.path.join(live_codex, "plugins")
    dst = os.path.join(codex_home, "plugins")
    if os.path.lexists(dst):
        verify_plugin_cache_frozen(codex_home)
        return True
    if not os.path.isdir(src):
        os.makedirs(dst)
        # Freeze the empty tree itself, not only its hash
        # (0126 t4-5): a writable empty directory is exactly
        # the cache the first launch populated in the
        # retained BEFORE arm. Read-only from creation makes
        # "no plugin skill roots" the configuration every
        # task — T01 included — actually sees.
        _freeze_empty_plugin_tree(dst)
        _write_plugins_frozen_marker(
            codex_home, live_codex, "stable-empty (no live "
            "plugins directory)")
        return True
    tmp_dst = os.path.join(codex_home, "plugins.freeze-tmp")
    if os.path.islink(tmp_dst) or os.path.isfile(tmp_dst):
        os.unlink(tmp_dst)
    elif os.path.isdir(tmp_dst):
        shutil.rmtree(tmp_dst)
    shutil.copytree(src, tmp_dst, symlinks=False,
                    ignore_dangling_symlinks=True)
    src_fp = fingerprint_tree(src)
    tmp_fp = fingerprint_tree(tmp_dst)
    expected = {rel: sha for rel, sha in src_fp["files"].items()
                if not str(sha).startswith("UNREADABLE:")}
    if tmp_fp["files"] != expected:
        shutil.rmtree(tmp_dst, ignore_errors=True)
        raise SystemExit(
            "refusing: frozen plugin copy does not reproduce "
            f"the live plugin tree at {src} "
            f"({len(tmp_fp['files'])} of {len(expected)} "
            "readable files verified); an incomplete plugin "
            "cache must never become the prepared tree. Fix "
            "the live plugin tree and re-prepare.")
    os.rename(tmp_dst, dst)
    if tmp_fp["file_count"] == 0:
        # A copied EMPTY tree freezes structurally at
        # freeze time (0126 t5-6): its directories — an
        # existing empty `cache` child included — are
        # read-only before the marker records the tree, so
        # the first launch cannot populate any of them.
        _freeze_problem = _freeze_empty_plugin_tree(dst)
        if _freeze_problem:
            raise SystemExit(
                f"refusing: {_freeze_problem}; an empty "
                "plugin cache that cannot be frozen "
                "structurally must never become the prepared "
                "tree. Fix the live plugin tree and "
                "re-prepare.")
    _write_plugins_frozen_marker(
        codex_home, live_codex, os.path.abspath(src))
    verify_plugin_cache_frozen(codex_home)
    return True


def prepare_home(scratch, live_codex, braind_home, braind_bin, model, effort,
                 live_skills, task_repos, pin_file=None, extra_config=None,
                 agents_file=None, skills_dir=None, arm="before",
                 pin=_PIN_UNSET):
    assert_scratch_outside_live(scratch, live_codex)
    for repo in task_repos:
        assert_outside_live(repo, live_codex)
    # Resolve + verify ALL inputs before creating or writing anything.
    inputs = resolve_prepare_inputs(
        live_codex, live_skills, pin_file=pin_file,
        extra_config=extra_config, agents_file=agents_file,
        skills_dir=skills_dir, model=model, effort=effort, pin=pin)
    pin = inputs["pin"]
    agents_src = inputs["agents_src"]
    agents_bytes = inputs["agents_bytes"]
    skills_src = inputs["skills_src"]
    extra = inputs["extra"]

    home = os.path.join(scratch, "home")
    codex_home = os.path.join(home, ".codex")
    # The prepared home must physically live in this locked
    # scratch before anything is created there (0126-1): a
    # pre-existing linked `home` in a restored tree would
    # otherwise build the arm inside another tree entirely.
    _require_within_locked_scratch(home, scratch, "prepared home")
    _require_within_locked_scratch(codex_home, scratch, "CODEX_HOME")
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
    # Freeze plugin skill roots with the rest of the skill
    # input set, at creation (0126 t2-4) — never first
    # populated by a measured task.
    freeze_plugin_skill_roots(codex_home, live_codex)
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
    # Stored paths are validated against THIS locked scratch
    # (b7f6 t2): a prepared.json copied or restored under a
    # different root once imported the original arm's absolute
    # CODEX_HOME into the new root's trusted trees, and two
    # roots could then share one Codex home under different
    # locks. Prepare always writes home/codex_home at the
    # scratch-derived locations; anything else refuses.
    expected_home = os.path.join(scratch, "home")
    expected_codex = os.path.join(expected_home, ".codex")
    if os.path.realpath(home) != os.path.realpath(expected_home) or \
            os.path.realpath(codex_home) != \
            os.path.realpath(expected_codex):
        raise SystemExit(
            f"refusing: prepared manifest {manifest_path} names "
            f"home {home} / CODEX_HOME {codex_home}, not this "
            f"scratch root's {expected_home} / {expected_codex}; "
            "a copied or restored manifest must not extend this "
            "root's trust into another arm. Re-run --prepare-only "
            "in this scratch.")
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


def select_thread_rollout(codex_home, thread_id):
    """The rollout file for one thread, or an ambiguity (b7f6-5).

    Every scanner-accepted file naming the thread is collected
    (sorted, so directory order cannot decide). A unique
    candidate — or several with identical DECODED content
    (a plain and a compressed copy of the same stream) —
    selects deterministically; divergent candidates select
    nothing: a partial and a completed copy can share thread,
    prompt and workspace but differ in measured calls, and
    certifying either silently would fabricate the metric.
    Returns (path_or_None, candidates)."""
    candidates = []
    if thread_id:
        # Both trees the frozen scanner and the trusted-root
        # logic read (b7f6 t2): sessions-only discovery let a
        # rollout moved to archived_sessions vanish, and hid a
        # divergent archived copy behind an active one.
        for sub in ("sessions", "archived_sessions"):
            _tree = os.path.join(codex_home, sub)
            if not os.path.isdir(_tree):
                continue  # an absent optional root is empty
            # An EXISTING tree that cannot be listed refuses
            # (0126-6): the default walk silently skipped it,
            # certifying the sole visible active rollout
            # without ever checking for a divergent archived
            # copy.
            for root, _dirs, files in os.walk(
                    _tree, onerror=_refuse_enumeration_error):
                for fn in files:
                    # Discovery accepts only names the frozen
                    # scanner reads (4139 t8), never a .bak sibling.
                    if thread_id in fn and _scanner_accepted_name(fn):
                        candidates.append(os.path.join(root, fn))
    candidates.sort()
    if len(candidates) <= 1:
        return (candidates[0] if candidates else None), candidates
    decoded = []
    for c in candidates:
        try:
            decoded.append(tuple(_load_probe()._iter_file_lines(c)))
        except Exception:
            decoded.append(None)
    if decoded[0] is not None and all(d == decoded[0] for d in decoded):
        return candidates[0], candidates
    return None, candidates


def run_one(task, repo, home, codex_home, model, effort, timeout, run_dir,
            live_codex=None, scratch=None):
    if live_codex:
        assert_outside_live(repo, live_codex)
        assert_outside_live(run_dir, live_codex)
    # Cleanup is confined to the locked arm root (0126-1):
    # the workspace and run output must CANONICALLY resolve
    # inside it (symlinks resolved) before anything is
    # created or removed — outside-live alone once let a
    # linked `repos` parent direct the rmtree below into
    # another arm's workspace. The locked root is the
    # caller's --scratch; direct callers derive it from the
    # prepared layout the paths themselves declare.
    if scratch is None:
        for cand, parent_name in ((repo, "repos"),
                                  (run_dir, "runs")):
            parent = os.path.dirname(os.path.abspath(cand))
            if os.path.basename(parent) == parent_name:
                scratch = os.path.dirname(parent)
                break
        if scratch is None and home:
            scratch = os.path.dirname(os.path.abspath(home))
    _require_within_locked_scratch(repo, scratch, "task workspace")
    _require_within_locked_scratch(run_dir, scratch,
                                   "run output directory")
    _require_within_locked_scratch(home, scratch, "prepared home")
    _require_within_locked_scratch(codex_home, scratch, "CODEX_HOME")
    os.makedirs(run_dir, exist_ok=True)
    if os.path.exists(repo):
        _require_within_locked_scratch(
            repo, scratch, "task workspace (cleanup)")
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
    # All files for the thread are resolved together (b7f6-5):
    # the last one directory order happens to yield must not
    # silently win over a divergent sibling.
    rollout, rollout_candidates = select_thread_rollout(
        codex_home, parsed["thread_id"])
    row = {
        "id": task["id"], "slug": task["slug"], "stratum": task["stratum"],
        "family": task["family"], "thread_id": parsed["thread_id"],
        "rollout": rollout, "repo": os.path.abspath(repo),
        "codex_exit": rc, "seconds": seconds,
        "check_pass": chk.returncode == 0,
        "check_tail": (chk.stdout + chk.stderr).strip()[-300:],
        "usage": parsed["usage"],
    }
    if len(rollout_candidates) > 1:
        # The ambiguity (or the identical-copy resolution) is
        # part of the record, never silent (b7f6-5). A divergent
        # set leaves rollout=None: probe_status=missing below,
        # non-binding and replaceable, sample insufficient.
        row["rollout_candidates"] = rollout_candidates
        row["rollout_ambiguous"] = rollout is None
    # Join the frozen probe's decode/eligibility now (4139 t5):
    # a prompt-only rollout carries probe_status=ineligible from
    # birth, so it is never binding and never completes a sample.
    row.update(probe_rollout_status(rollout))
    return row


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
    # ONE read of the pin file (b7f6 t6): this single validated
    # object feeds the prepared-settings check, source and
    # in-home verification, and the attempt fingerprint, so a
    # replacement of the external pin file mid-run can never
    # check one document and certify another. (The scratch
    # lock does not protect a pin file outside the scratch.)
    pin = load_pin(pin_file)
    if not args.execute:
        # Read-only prepare-input validation BEFORE any write
        # (b7f6 t2) — including the scratch lock below, whose
        # creation (directory + lock file) is itself state a
        # refused prepare must not leave. prepare_home
        # re-verifies under the lock, which is then held
        # exclusively through preparation and publication.
        resolve_prepare_inputs(
            args.live_codex_home, args.live_skills,
            pin_file=pin_file, extra_config=args.extra_config,
            agents_file=args.agents_file, skills_dir=args.skills_dir,
            model=args.model or "gpt-6.2-sol",
            effort=args.effort or "xhigh", pin=pin)
    # One execution owns this scratch root from prior-state
    # loading through manifest + link publication (b7f6-3); a
    # second execution refuses instead of racing it.
    scratch_lock = acquire_scratch_lock(
        args.scratch, args.live_codex_home)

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
            pin=pin, require_recorded_pin=True)
        print(f"executing prepared HOME={home} CODEX_HOME={codex_home} "
              f"arm={settings['arm']} model={settings['model']} "
              f"effort={settings['effort']}", flush=True)
    else:
        settings = {"arm": args.arm or "before",
                    "model": args.model or "gpt-6.2-sol",
                    "effort": args.effort or "xhigh"}
        if pin:
            resolve_execute_settings(settings, pin=pin)
        home, codex_home = prepare_home(
            args.scratch, args.live_codex_home, args.braind_home,
            args.braind_bin, settings["model"], settings["effort"],
            args.live_skills,
            list(repos.values()), pin_file=pin_file,
            extra_config=args.extra_config, agents_file=args.agents_file,
            skills_dir=args.skills_dir, arm=settings["arm"], pin=pin)
        with open(os.path.join(args.scratch, "prepared.json")) as f:
            manifest = json.load(f)
        print(f"prepared HOME={home} CODEX_HOME={codex_home}", flush=True)
        if args.prepare_only:
            release_scratch_lock(scratch_lock)
            return 0

    # Freeze before capture (0126 t2-4): a cold prepared
    # home with NO measured state yet (e.g. prepared by an
    # older runner) materializes its plugin skill roots now,
    # so the snapshot below fingerprints the skill set the
    # first task will see. A home with prior attempts keeps
    # exactly the tree its earlier tasks measured.
    _attempts_dir = os.path.join(args.scratch, "attempts")
    if not os.path.exists(os.path.join(args.scratch, "results.json")) \
            and not _listdir_refusing(_attempts_dir, "attempt records"):
        freeze_plugin_skill_roots(codex_home, args.live_codex_home)
    # Plugin-cache completeness is a preflight (0126 t3-5),
    # verified for EVERY execute — cold, partially copied,
    # or drifted-since-freeze trees refuse here, before the
    # snapshot and before T01, never after spending a task.
    # An unchanged scratch from the pre-marker runner
    # establishes its marker from the retained execute
    # snapshot instead of being locked out (0126 t4-6).
    verify_plugin_cache_frozen(
        codex_home, scratch=args.scratch,
        live_codex=args.live_codex_home)
    # ONE capture of the measured home (b7f6 t7): the pin
    # verifier, the attempt fingerprint and the published
    # active layer all consume this snapshot's file map, so
    # a file replaced between verification and fingerprinting
    # can never certify bytes that disagree with the control.
    snapshot = snapshot_codex_home(codex_home)
    additions = verify_pinned_in_home(
        codex_home, pin, snapshot=snapshot)
    # Pilot validity (b7f6 t8): the effective sandbox /
    # approval settings are a pinned-arm precondition,
    # checked on the captured config bytes before launch —
    # the invalidated workspace-write pilot once passed
    # every file check and still could not serve as BEFORE.
    verify_pinned_sandbox_settings(
        codex_home, pin, snapshot=snapshot)
    # pin_verified is the OUTCOME of the verification above
    # (schema-valid pin, sources and in-home base checked,
    # settings matched), never merely "a pin object exists"
    # (b7f6 t3: `{}` was not None and certified unchecked).
    pin_verified = pin is not None
    # The snapshot file is written only after the pre-launch
    # compatibility check below (b7f6 t5): a predictably
    # incompatible retry refuses before recording anything.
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
    # Attempt ids are allocated from the on-disk attempt records,
    # not only the last published manifest (4139 t6): an attempt
    # whose manifest write failed keeps its number and record.
    # Such unpublished attempts also rejoin the manifest history.
    attempt_no = next_attempt_number(
        args.scratch, prior_attempts,
        prior_attempt=(prior or {}).get("attempt"))
    known = {a.get("attempt"): a for a in prior_attempts
             if isinstance(a, dict)}
    for rec in discover_attempt_records(args.scratch):
        known.setdefault(rec["attempt"], rec)
    prior_attempts = [known[k] for k in sorted(known)
                      if isinstance(k, int)]
    attempt_started = datetime.now(timezone.utc).isoformat()
    # This attempt's pin+layer fingerprint (4139 turn-4): recorded in
    # the attempt file, stamped on every new row, and required to
    # match retained binding observations before any merge.
    config_fp = attempt_config_fingerprint(
        pin_verified, snapshot, settings["arm"], settings["model"],
        settings["effort"], pin=pin)
    frozen_order = [t["id"] for t in list_tasks(None)]
    # Published copies are the authoritative evidence for
    # already-published rows on every retry (b7f6-2, t2: a
    # changed source displaces a failure exactly as a deleted
    # one did), and source validation is bounded to this arm's
    # trusted sessions trees (b7f6-1) from merge through staging.
    rebind_published_rollout_copies(prior, scratch=args.scratch)
    trusted_trees = trusted_sessions_trees(
        args.scratch, prior, codex_home=codex_home)
    prior_tasks = (prior or {}).get("tasks") or []
    # Join the frozen probe's verdict onto prior rows (4139 t5),
    # including legacy rows that predate the stamp, BEFORE retry
    # eligibility is decided.
    annotate_probe_eligibility(prior_tasks)
    # Recover completed attempts whose manifest publication
    # failed (4139 t7) BEFORE launching this retry: their
    # binding observations rejoin the cohort through the same
    # eligibility/replaceability/fingerprint checks, so a known
    # failure in an unpublished attempt cannot be replaced by
    # this attempt. An unreconstructable record refuses here.
    recovered_cohort = recover_unpublished_binding_cohort(
        args.scratch, prior, frozen_order, pin=pin)
    prior_tasks = recovered_cohort["tasks"]
    # Tasks a retry may replace: previously missing/unknown/
    # ineligible — non-binding rows, plus rows whose task/thread/
    # file mapping no longer validates (e.g. rollout file gone).
    # A binding owner invalid only through a sibling's duplicate
    # claim stays binding (4139 t6); only the claimant replaces.
    prior_replaceable = retry_replaceable_ids(
        prior_tasks, frozen_order, sessions_tree=trusted_trees)
    # Pre-launch compatibility covers EVERY measured contributor
    # this retry must retain (b7f6 t5) — binding rows, probe-
    # eligible rows and known checker outcomes with missing
    # rollouts — so a predictably incompatible partial retry
    # refuses here, before any task runs or is recorded, instead
    # of after its rows have become binding on later retries.
    refuse_incompatible_retained_contributors(
        prior_tasks, [t["id"] for t in tasks], config_fp,
        prior_fingerprint=(
            cohort_manifest_config_source(prior, recovered_cohort)
            or {}).get("config_fingerprint"),
        replaceable_ids=prior_replaceable,
        cohort_manifest=cohort_manifest_config_source(
            prior, recovered_cohort),
        sessions_tree=trusted_trees)
    safe_write_json(os.path.join(args.scratch, "execute-snapshot.json"),
                    snapshot, args.live_codex_home)
    results = {"arm": settings["arm"], "model": settings["model"],
               "effort": settings["effort"],
               "scratch": os.path.abspath(args.scratch),
               # Skill provenance comes from the manifest, not from
               # execute-phase flags (4139 F3).
               "live_skills": manifest.get(
                   "live_skills", bool(manifest.get("skills_source"))),
               "skills_source": manifest.get("skills_source"),
               "skills_fingerprint": manifest.get("skills_fingerprint"),
               "pin_verified": pin_verified,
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
                   "hook_script_sha256s":
                       snapshot.get("hook_scripts") or {},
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
        # Per-launch certification (b7f6 t8): the bytes this
        # task is about to read — through symlinked skills as
        # well as plain files — must still be the attempt
        # fingerprint its row will carry.
        verify_launch_inputs_unchanged(
            codex_home, config_fp, pin_verified, settings["arm"],
            settings["model"], settings["effort"], pin=pin,
            context=f"before launching {t['id']}")
        row = run_one(t, repos[t["id"]], home, codex_home,
                      settings["model"], settings["effort"], args.timeout,
                      os.path.join(args.scratch, "runs", t["id"]),
                      live_codex=args.live_codex_home,
                      scratch=args.scratch)
        row["attempt"] = attempt_no
        row["config_fingerprint"] = config_fp["fingerprint_sha256"]
        row["pin_verified"] = pin_verified
        # Persist this launch's verified settings with the
        # row (0126 t2-2): the per-launch check above verified
        # the protocol sandbox/approval in the fingerprinted
        # config for a pinned attempt, so that verification —
        # unioned with whatever the rollout itself recorded —
        # is the independent evidence recovery later applies.
        stamp_row_launch_settings(
            row,
            verified_sandbox=("danger-full-access"
                              if pin_verified else None),
            verified_approval=("never" if pin_verified else None))
        # Validate THIS row immediately (0126 t3-4): a newly
        # observed sandbox/approval contradiction is known
        # the moment its task returns. Quarantine loudly NOW
        # — before the next launch spends another task and
        # before any exclusive attempt record exists — so the
        # invalid attempt stays diagnostic-only (its run
        # outputs under runs/) and the scratch remains
        # recoverable to its last consistent state. Recording
        # it as a completed attempt first created a record
        # recovery had to refuse before any repair could run.
        # A pinned row additionally needs affirmative evidence.
        # The quarantine itself is pinned-scope only
        # (0126 t4-7): an explicitly unpinned diagnostic
        # (--no-pin) keeps its own settings by the preflight
        # contract — its recorded sandbox is preserved on the
        # row above and its results stay non-comparable
        # (pin_verified=False) — so it must not spend T01 and
        # then abort without recording the diagnostic result.
        _new_problem = _row_launch_settings_problem(
            row, require_evidence=bool(pin_verified),
            sessions_tree=trusted_trees) if pin_verified else None
        if _new_problem:
            raise SystemExit(
                f"refusing: task {t['id']} just measured "
                f"recorded launch settings that invalidate "
                f"this attempt ({_new_problem}); stopping "
                "before any further launch and before "
                "recording the attempt, so the scratch stays "
                "recoverable to its last consistent state. "
                "Fix the launch settings and re-run.")
        print(f"   exit={row['codex_exit']} check_pass={row['check_pass']} "
              f"thread={row['thread_id']} {row['seconds']}s", flush=True)
        new_rows.append(row)
    # Drift during the final task has no next launch to
    # catch it (b7f6 t8): re-verify once more before the
    # attempt is recorded under the original fingerprint.
    verify_launch_inputs_unchanged(
        codex_home, config_fp, pin_verified, settings["arm"],
        settings["model"], settings["effort"], pin=pin,
        context="after the final task, before recording "
                "the attempt")
    annotate_probe_eligibility(new_rows)
    finished = datetime.now(timezone.utc).isoformat()
    attempt_rel = os.path.join("attempts", f"attempt-{attempt_no:03d}.json")
    _require_within_locked_scratch(
        os.path.join(args.scratch, attempt_rel), args.scratch,
        "attempt record")
    safe_write_json_exclusive(
        os.path.join(args.scratch, attempt_rel),
        {"attempt": attempt_no, "arm": settings["arm"],
         "model": settings["model"], "effort": settings["effort"],
         "pin_verified": pin_verified,
         "config_fingerprint": config_fp,
         # The measured layer travels with the attempt (b7f6
         # t4) so recovery republishes THIS configuration's
         # layer with its fingerprint, never an earlier one.
         "active_layer": results["active_layer"],
         "started": attempt_started, "finished": finished,
         "task_ids": [r["id"] for r in new_rows], "tasks": new_rows},
        args.live_codex_home)
    # Final selection: binding cohort preserved; a retry fills only
    # previously missing/unknown/ineligible tasks (4139 turn-4).
    cohort_source = cohort_manifest_config_source(
        prior, recovered_cohort)
    merged = merge_attempt_rows(
        prior_tasks, new_rows, frozen_order,
        prior_fingerprint=(cohort_source or {}).get(
            "config_fingerprint"),
        new_fingerprint=config_fp["fingerprint_sha256"],
        replaceable_ids=prior_replaceable,
        sessions_tree=trusted_trees)
    selected = merged["selected"]
    # No new observation entered the cohort: the manifest keeps
    # describing the prior cohort's configuration — including a
    # legacy prior's absence of one (4139 t5). The cohort may
    # exist only as recovered unpublished attempts with no
    # prior manifest at all (4139 t8); its recovered provenance
    # is then the config source, and the final manifest is
    # verified against every selected binding row before any
    # publication step.
    apply_cohort_manifest_config(
        results, cohort_source,
        any_new_selected=any(r is n for r in selected for n in new_rows))
    # The measurement interval starts with the earliest
    # selected observation's attempt (b7f6-4), including a
    # cohort that exists only as recovered attempts.
    _starts = [s for s in ((cohort_source or {}).get("started"),
                           results.get("started")) if s]
    if _starts:
        results["started"] = min(_starts)
    verify_manifest_config_matches_cohort(
        results, selected, sessions_tree=trusted_trees)
    results["tasks"] = selected
    results["attempt"] = attempt_no
    results["attempts"] = prior_attempts + [
        {"attempt": attempt_no, "file": attempt_rel,
         "task_ids": [r["id"] for r in new_rows],
         "pin_verified": pin_verified,
         "config_fingerprint": config_fp,
         "started": attempt_started, "finished": finished}]
    results["recovered_unpublished_attempts"] = (
        recovered_cohort["recovered_attempts"])
    results["superseded_attempts"] = (
        ((prior or {}).get("superseded_attempts") or []) + [
            {"id": r["id"], "thread_id": r.get("thread_id"),
             "attempt": r.get("attempt")}
            for r in (recovered_cohort["superseded"]
                      + merged["superseded"])])
    results["rejected_retry_rows"] = (
        ((prior or {}).get("rejected_retry_rows") or []) + [
            {"id": r["id"], "thread_id": r.get("thread_id"),
             "attempt": r.get("attempt"),
             "check_pass": r.get("check_pass"),
             "reason": "binding observation already selected; retry "
                       "may replace only missing/unknown/ineligible "
                       "tasks"}
            for r in (recovered_cohort["rejected"]
                      + merged["rejected"])])
    results["final_selection"] = [
        {"id": r["id"], "thread_id": r.get("thread_id"),
         "rollout": r.get("rollout"), "attempt": r.get("attempt"),
         "check_pass": r.get("check_pass")} for r in selected]
    # One publication point (4139 t5), staged once (4139 t7):
    # the immutable probe view is staged first and the
    # published rollout_selection is derived from those staged
    # copies, so the manifest can never declare more eligible
    # roots than its own view contains. The view's path is
    # published through the atomic results.json replacement,
    # and only then does the probe-home convenience link swing.
    # A failed manifest write leaves the previous manifest
    # measuring its own view.
    results["probe_home"], results["rollout_selection"] = \
        build_probe_home_and_selection(
            args.scratch, selected, args.live_codex_home,
            order=frozen_order, defer_publish=True,
            source_sessions_tree=trusted_trees,
            manifest=results)
    results["sample_status"] = \
        results["rollout_selection"]["sample_status"]
    results["insufficient_sample_tasks"] = (
        results["rollout_selection"]["tasks_without_eligible_rollout"]
        if results["sample_status"] == "insufficient-sample" else [])
    results["probe_command"] = (
        f"HOME={results['probe_home']} python3 "
        f"{os.path.join(HERE, '..', 'probe.py')} --harness codex "
        "--start <window-start> --end <window-end> --out <outdir>")
    results["finished"] = finished
    # Task success counts frozen-roster rows with a validated
    # boolean pass only (b7f6-8): an off-roster or non-boolean
    # row must never inflate it.
    _frozen_set = set(frozen_order)
    results["task_success"] = sum(
        1 for r in selected
        if r["id"] in _frozen_set and r.get("check_pass") is True)
    # Last check immediately before publication (b7f6 t2):
    # the manifest's pin/fingerprint must describe the FINAL
    # staged binding rows, not only the rows as they stood at
    # merge time — staging can change which rows are binding.
    # The evidence is the immutable published bytes
    # (0126 t4-2): each selected row is judged at its
    # published-copy path under the staged sessions root,
    # never at its mutable source rollout.
    _published_copies = (results["rollout_selection"] or {}).get(
        "probe_home_rollout_files") or {}
    _staged_selected = [
        dict(r, rollout=_published_copies[r["id"]])
        if r["id"] in _published_copies else dict(r)
        for r in selected]
    verify_manifest_config_matches_cohort(
        results, _staged_selected,
        sessions_tree=os.path.join(
            results["probe_home"], ".codex", "sessions"))
    out = os.path.join(args.scratch, "results.json")
    safe_write_json(out, results, args.live_codex_home)
    publish_probe_home_link(args.scratch, results["probe_home"],
                            args.live_codex_home)
    print(f"wrote {out}: {results['task_success']}/{len(selected)} passed "
          f"(attempt {attempt_no}; final selection over "
          f"{len(results['attempts'])} attempt(s))")
    release_scratch_lock(scratch_lock)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
