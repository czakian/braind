import json, os, shutil, subprocess, sys, tempfile, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))  # evals/firing-baseline (probe.py)
sys.path.insert(0, HERE)

import probe
import run_arm


def task_dirs():
    base = os.path.join(HERE, "tasks")
    return sorted(
        os.path.join(base, d) for d in os.listdir(base)
        if os.path.isdir(os.path.join(base, d))
    )


class TestTaskSet(unittest.TestCase):
    def test_at_least_ten_tasks(self):
        self.assertGreaterEqual(len(task_dirs()), 10)

    def test_strata_balance_no_review_no_restricted(self):
        strata = []
        for td in task_dirs():
            meta = json.load(open(os.path.join(td, "task.json")))
            strata.append(meta["stratum"])
        self.assertGreaterEqual(strata.count("write_authorized"), 5)
        self.assertGreaterEqual(strata.count("write_no_directive"), 5)
        self.assertEqual(set(strata), {"write_authorized", "write_no_directive"})

    def test_prompts_classify_to_declared_stratum(self):
        for td in task_dirs():
            meta = json.load(open(os.path.join(td, "task.json")))
            prompt = open(os.path.join(td, "prompt.txt")).read()
            s = probe.classify_prompt_strata(prompt)
            self.assertTrue(s["strata_computed"], td)
            self.assertFalse(s["review_prompted"], td)
            self.assertFalse(s["think_prescribed"], td)
            self.assertFalse(s["write_restricted"], td)
            self.assertFalse(s["file_write_restricted"], td)
            if meta["stratum"] == "write_authorized":
                self.assertTrue(s["write_authorized"], td)
            else:
                self.assertFalse(s["write_authorized"], td)

    def test_every_task_has_fixture_check_prompt(self):
        for td in task_dirs():
            self.assertGreater(
                len(open(os.path.join(td, "prompt.txt")).read()), 40, td)
            fixture = os.path.join(td, "fixture")
            self.assertTrue(os.listdir(fixture), td)
            self.assertTrue(os.path.exists(os.path.join(td, "check.py")), td)

    def test_checks_fail_on_pristine_fixtures(self):
        # The check must discriminate: no task may pass before any work.
        for td in task_dirs():
            with tempfile.TemporaryDirectory() as tmp:
                work = os.path.join(tmp, "repo")
                shutil.copytree(os.path.join(td, "fixture"), work)
                r = subprocess.run(
                    [sys.executable, os.path.join(td, "check.py"), work],
                    capture_output=True, text=True, timeout=60)
                self.assertNotEqual(
                    r.returncode, 0,
                    f"{td} check passes on pristine fixture: {r.stdout}")


class TestRunArmParsers(unittest.TestCase):
    def test_extract_thread_and_usage(self):
        events = "\n".join([
            json.dumps({"type": "thread.started", "thread_id": "abc-123"}),
            json.dumps({"type": "turn.completed", "usage": {
                "input_tokens": 100, "cached_input_tokens": 40,
                "output_tokens": 25, "reasoning_output_tokens": 10}}),
            "not json",
            json.dumps({"type": "turn.completed", "usage": {
                "input_tokens": 50, "cached_input_tokens": 0,
                "output_tokens": 5, "reasoning_output_tokens": 0}}),
        ])
        out = run_arm.parse_codex_events(events)
        self.assertEqual(out["thread_id"], "abc-123")
        self.assertEqual(out["usage"]["input_tokens"], 150)
        self.assertEqual(out["usage"]["output_tokens"], 30)
        self.assertEqual(out["usage"]["cached_input_tokens"], 40)

    def test_extract_empty(self):
        out = run_arm.parse_codex_events("")
        self.assertIsNone(out["thread_id"])
        self.assertEqual(out["usage"]["input_tokens"], 0)

    def test_prepared_config_is_live_equivalent_brains_only(self):
        # sandbox must match live ~/.codex (danger-full-access): under
        # workspace-write, MCP tool calls require approval and approval
        # policy "never" then blocks every brains call (diagnosed live,
        # 2026-11-27; the workspace-write pilot arm was invalidated).
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            _home, codex_home = run_arm.prepare_home(
                os.path.join(tmp, "scratch"), live, "/braind", "/bin/braind",
                "gpt-6.2-sol", "xhigh", False, [], pin_file=False)
            cfg = open(os.path.join(codex_home, "config.toml")).read()
            self.assertIn('sandbox_mode = "danger-full-access"', cfg)
            self.assertIn("[mcp_servers.brains]", cfg)
            self.assertEqual(cfg.count("[mcp_servers."), 2)  # brains + its env


class TestScratchGuard(unittest.TestCase):
    def test_scratch_inside_live_refused_before_writes(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live", ".codex")
            os.makedirs(live)
            scratch = os.path.join(live, "scratch")
            with self.assertRaises(SystemExit):
                run_arm.prepare_home(
                    scratch, live, "/braind", "/bin/braind",
                    "gpt-6.2-sol", "xhigh", False, [])
            self.assertFalse(os.path.exists(scratch))

    def test_scratch_equal_live_parent_path_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "home", ".codex")
            os.makedirs(live)
            # scratch whose home/.codex IS the live tree
            with self.assertRaises(SystemExit):
                run_arm.assert_outside_live(
                    os.path.join(tmp, "home", ".codex", "config.toml"), live)


class TestPinnedInputs(unittest.TestCase):
    def _pin(self, tmp, agents_text, skill_files):
        import hashlib
        files = {}
        rows = []
        for rel, text in sorted(skill_files.items()):
            h = hashlib.sha256(text.encode()).hexdigest()
            files[rel] = h
            rows.append(f"{rel}\0{h}")
        pin = {
            "agents_sha256": hashlib.sha256(agents_text.encode()).hexdigest(),
            "skills": {"file_count": len(files),
                       "aggregate_sha256": hashlib.sha256(
                           "\n".join(rows).encode()).hexdigest(),
                       "files": files},
        }
        p = os.path.join(tmp, "pin.json")
        json.dump(pin, open(p, "w"))
        return p

    def test_agents_mismatch_refused_before_config_write(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin = self._pin(tmp, "BEFORE agents\n", {})
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            open(os.path.join(live, "AGENTS.md"), "w").write("CHANGED agents\n")
            scratch = os.path.join(tmp, "scratch")
            with self.assertRaises(SystemExit) as cm:
                run_arm.prepare_home(
                    scratch, live, "/braind", "/bin/braind",
                    "gpt-6.2-sol", "xhigh", False, [], pin_file=pin)
            self.assertIn("AGENTS", str(cm.exception))
            self.assertFalse(os.path.exists(
                os.path.join(scratch, "home", ".codex", "config.toml")))

    def test_skill_mismatch_refused_and_named(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin = self._pin(tmp, "A\n", {"s1/SKILL.md": "before skill\n"})
            live = os.path.join(tmp, "live")
            os.makedirs(os.path.join(live, "skills", "s1"))
            open(os.path.join(live, "AGENTS.md"), "w").write("A\n")
            open(os.path.join(live, "skills", "s1", "SKILL.md"), "w").write(
                "changed skill\n")
            with self.assertRaises(SystemExit) as cm:
                run_arm.prepare_home(
                    os.path.join(tmp, "scratch"), live, "/braind",
                    "/bin/braind", "gpt-6.2-sol", "xhigh", True, [],
                    pin_file=pin)
            self.assertIn("s1/SKILL.md", str(cm.exception))

    def test_pinned_match_prepares_and_writes_manifest(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin = self._pin(tmp, "A\n", {"s1/SKILL.md": "skill\n"})
            live = os.path.join(tmp, "live")
            os.makedirs(os.path.join(live, "skills", "s1"))
            open(os.path.join(live, "AGENTS.md"), "w").write("A\n")
            open(os.path.join(live, "skills", "s1", "SKILL.md"), "w").write("skill\n")
            scratch = os.path.join(tmp, "scratch")
            _h, codex_home = run_arm.prepare_home(
                scratch, live, "/braind", "/bin/braind",
                "gpt-6.2-sol", "xhigh", True, [], pin_file=pin)
            man = json.load(open(os.path.join(scratch, "prepared.json")))
            self.assertEqual(man["codex_home"], codex_home)
            self.assertTrue(man["config_sha256"])
            self.assertTrue(man["agents_sha256"])

    # Item-21 F1 residual (audit 01M8W2ZP): a pin that names an input
    # refuses when that input is ABSENT, not only when it changed —
    # an empty CODEX_HOME once verified clean and reported [].
    def test_execute_empty_home_refused_when_pinned(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin = run_arm.load_pin(self._pin(
                tmp, "A\n", {"s1/SKILL.md": "skill\n"}))
            codex_home = os.path.join(tmp, "empty-home")
            os.makedirs(codex_home)
            with self.assertRaises(SystemExit) as cm:
                run_arm.verify_pinned_in_home(codex_home, pin)
            self.assertIn("AGENTS", str(cm.exception))

    def test_execute_missing_agents_refused_when_pinned(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin = run_arm.load_pin(self._pin(tmp, "A\n", {}))
            codex_home = os.path.join(tmp, "home")
            os.makedirs(codex_home)
            open(os.path.join(codex_home, "config.toml"), "w").write("x\n")
            with self.assertRaises(SystemExit) as cm:
                run_arm.verify_pinned_in_home(codex_home, pin)
            self.assertIn("missing", str(cm.exception).lower())

    def test_execute_missing_skills_dir_refused_when_pinned(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin = run_arm.load_pin(self._pin(
                tmp, "A\n", {"s1/SKILL.md": "skill\n"}))
            codex_home = os.path.join(tmp, "home")
            os.makedirs(codex_home)
            open(os.path.join(codex_home, "AGENTS.md"), "w").write("A\n")
            with self.assertRaises(SystemExit) as cm:
                run_arm.verify_pinned_in_home(codex_home, pin)
            self.assertIn("s1/SKILL.md", str(cm.exception))

    def test_execute_missing_one_skill_file_refused_when_pinned(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin = run_arm.load_pin(self._pin(
                tmp, "A\n", {"s1/SKILL.md": "skill\n",
                             "s2/SKILL.md": "skill2\n"}))
            codex_home = os.path.join(tmp, "home")
            os.makedirs(os.path.join(codex_home, "skills", "s1"))
            open(os.path.join(codex_home, "AGENTS.md"), "w").write("A\n")
            open(os.path.join(codex_home, "skills", "s1", "SKILL.md"),
                 "w").write("skill\n")
            with self.assertRaises(SystemExit) as cm:
                run_arm.verify_pinned_in_home(codex_home, pin)
            self.assertIn("s2/SKILL.md", str(cm.exception))

    def test_execute_intact_base_reports_stage_additions(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin = run_arm.load_pin(self._pin(
                tmp, "A\n", {"s1/SKILL.md": "skill\n"}))
            codex_home = os.path.join(tmp, "home")
            os.makedirs(os.path.join(codex_home, "skills", "s1"))
            os.makedirs(os.path.join(codex_home, "skills", "stage"))
            open(os.path.join(codex_home, "AGENTS.md"), "w").write("A\n")
            open(os.path.join(codex_home, "skills", "s1", "SKILL.md"),
                 "w").write("skill\n")
            open(os.path.join(codex_home, "skills", "stage", "SKILL.md"),
                 "w").write("stage\n")
            self.assertEqual(run_arm.verify_pinned_in_home(codex_home, pin),
                             ["stage/SKILL.md"])

    def test_prepare_missing_agents_source_refused_when_pinned(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin = self._pin(tmp, "BEFORE agents\n", {})
            live = os.path.join(tmp, "live")
            os.makedirs(live)  # no AGENTS.md source at all
            scratch = os.path.join(tmp, "scratch")
            with self.assertRaises(SystemExit) as cm:
                run_arm.prepare_home(
                    scratch, live, "/braind", "/bin/braind",
                    "gpt-6.2-sol", "xhigh", False, [], pin_file=pin)
            self.assertIn("AGENTS", str(cm.exception))
            self.assertFalse(os.path.exists(
                os.path.join(scratch, "home", ".codex", "config.toml")))

    def test_prepare_missing_skills_source_refused_when_pinned(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin = self._pin(tmp, "A\n", {"s1/SKILL.md": "skill\n"})
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            open(os.path.join(live, "AGENTS.md"), "w").write("A\n")
            scratch = os.path.join(tmp, "scratch")
            with self.assertRaises(SystemExit) as cm:
                run_arm.prepare_home(
                    scratch, live, "/braind", "/bin/braind",
                    "gpt-6.2-sol", "xhigh", False, [], pin_file=pin)
            self.assertIn("skills", str(cm.exception).lower())
            self.assertFalse(os.path.exists(
                os.path.join(scratch, "home", ".codex", "config.toml")))


class TestPrepareExecuteSplit(unittest.TestCase):
    def test_execute_preserves_layered_config(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            _h, codex_home = run_arm.prepare_home(
                scratch, live, "/braind", "/bin/braind",
                "gpt-6.2-sol", "xhigh", False, [], pin_file=False)
            cfg = os.path.join(codex_home, "config.toml")
            with open(cfg, "a") as f:
                f.write("# STAGE LAYER MARKER\n")
            home2, codex2, man = run_arm.load_prepared(scratch, live)
            self.assertEqual(codex2, codex_home)
            self.assertIn("STAGE LAYER MARKER", open(cfg).read())
            snap = run_arm.snapshot_codex_home(codex2)
            self.assertIn("config.toml", snap["files"])
            self.assertNotEqual(snap["files"]["config.toml"],
                                man["config_sha256"])

    def test_load_prepared_missing_manifest_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(SystemExit):
                run_arm.load_prepared(os.path.join(tmp, "nope"),
                                      os.path.join(tmp, "live"))

    def test_extra_config_appended_and_recorded(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            frag = os.path.join(tmp, "frag.toml")
            open(frag, "w").write('[features]\nx = true\n')
            scratch = os.path.join(tmp, "scratch")
            _h, codex_home = run_arm.prepare_home(
                scratch, live, "/braind", "/bin/braind",
                "gpt-6.2-sol", "xhigh", False, [], pin_file=False,
                extra_config=[frag])
            self.assertIn("[features]",
                          open(os.path.join(codex_home, "config.toml")).read())
            man = json.load(open(os.path.join(scratch, "prepared.json")))
            self.assertEqual(len(man["extra_config"]), 1)
            self.assertTrue(man["extra_config"][0]["sha256"])


class TestOverridePin(unittest.TestCase):
    # 4139 turn-2 F2: a global AGENTS.override.md takes precedence over
    # AGENTS.md in Codex (record 01M8DARW), so a pinned home carrying
    # one must refuse even when AGENTS.md itself matches the pin.
    def _home_with_pin(self, tmp):
        pin = run_arm.load_pin(TestPinnedInputs()._pin(
            tmp, "A\n", {"s1/SKILL.md": "skill\n"}))
        codex_home = os.path.join(tmp, "home")
        os.makedirs(os.path.join(codex_home, "skills", "s1"))
        open(os.path.join(codex_home, "AGENTS.md"), "w").write("A\n")
        open(os.path.join(codex_home, "skills", "s1", "SKILL.md"),
             "w").write("skill\n")
        return pin, codex_home

    def test_execute_override_refused_when_pinned(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin, codex_home = self._home_with_pin(tmp)
            open(os.path.join(codex_home, "AGENTS.override.md"),
                 "w").write("different instructions\n")
            with self.assertRaises(SystemExit) as cm:
                run_arm.verify_pinned_in_home(codex_home, pin)
            self.assertIn("AGENTS.override.md", str(cm.exception))

    def test_execute_empty_override_refused_when_pinned(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin, codex_home = self._home_with_pin(tmp)
            open(os.path.join(codex_home, "AGENTS.override.md"), "w").write("")
            with self.assertRaises(SystemExit) as cm:
                run_arm.verify_pinned_in_home(codex_home, pin)
            self.assertIn("AGENTS.override.md", str(cm.exception))


class TestExecuteSettings(unittest.TestCase):
    # 4139 turn-2 F3: execute inherits the prepared arm/model/effort;
    # CLI values that disagree (or a pin disagreeing with the prepared
    # settings) refuse instead of silently changing what is measured.
    MANIFEST = {"arm": "stage1", "model": "gpt-6.2-sol", "effort": "xhigh"}

    def test_execute_inherits_prepared_settings(self):
        got = run_arm.resolve_execute_settings(self.MANIFEST, pin=None)
        self.assertEqual(got, {"arm": "stage1", "model": "gpt-6.2-sol",
                               "effort": "xhigh"})

    def test_execute_refuses_cli_effort_change(self):
        with self.assertRaises(SystemExit) as cm:
            run_arm.resolve_execute_settings(
                self.MANIFEST, effort="low", pin=None)
        self.assertIn("effort", str(cm.exception))

    def test_execute_refuses_cli_model_change(self):
        with self.assertRaises(SystemExit) as cm:
            run_arm.resolve_execute_settings(
                self.MANIFEST, model="other-model", pin=None)
        self.assertIn("model", str(cm.exception))

    def test_execute_refuses_cli_arm_mislabel(self):
        with self.assertRaises(SystemExit) as cm:
            run_arm.resolve_execute_settings(
                self.MANIFEST, arm="before", pin=None)
        self.assertIn("arm", str(cm.exception))

    def test_execute_accepts_matching_cli_values(self):
        got = run_arm.resolve_execute_settings(
            self.MANIFEST, arm="stage1", model="gpt-6.2-sol",
            effort="xhigh", pin=None)
        self.assertEqual(got["arm"], "stage1")

    def test_execute_refuses_settings_disagreeing_with_pin(self):
        pin = {"model": "gpt-6.2-sol", "effort": "xhigh"}
        bad = dict(self.MANIFEST, effort="low")
        with self.assertRaises(SystemExit) as cm:
            run_arm.resolve_execute_settings(bad, pin=pin)
        self.assertIn("pin", str(cm.exception).lower())

    def test_prepare_records_live_skills_provenance(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(os.path.join(live, "skills"))
            scratch = os.path.join(tmp, "scratch")
            run_arm.prepare_home(
                scratch, live, "/braind", "/bin/braind",
                "gpt-6.2-sol", "xhigh", True, [], pin_file=False)
            man = json.load(open(os.path.join(scratch, "prepared.json")))
            self.assertTrue(man["live_skills"])


class TestAttemptMerge(unittest.TestCase):
    # 4139 turn-2 F4: a partial retry keeps every attempt and the final
    # manifest still selects exactly one rollout per frozen task.
    def _rows(self, ids, attempt):
        return [{"id": i, "thread_id": f"th-{i}-a{attempt}",
                 "attempt": attempt, "check_pass": True} for i in ids]

    def test_partial_retry_keeps_all_ten_selected(self):
        order = [f"T{i:02d}" for i in range(1, 11)]
        prior = self._rows(order, 1)
        retry = self._rows(["T09"], 2)
        merged = run_arm.merge_attempt_rows(prior, retry, order)
        self.assertEqual([r["id"] for r in merged["selected"]], order)
        t09 = [r for r in merged["selected"] if r["id"] == "T09"][0]
        self.assertEqual(t09["attempt"], 2)
        self.assertEqual(t09["thread_id"], "th-T09-a2")
        sup = merged["superseded"]
        self.assertEqual([(r["id"], r["attempt"]) for r in sup],
                         [("T09", 1)])

    def test_probe_home_contains_exactly_selected_rollouts(self):
        import datetime as _dt
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            sessions = os.path.join(tmp, "codex", "sessions", "2026", "11", "27")
            os.makedirs(sessions)

            def rollout(uuid, hh):
                fn = f"rollout-2026-11-27T{hh}-00-00-{uuid}.jsonl"
                p = os.path.join(sessions, fn)
                lines = [
                    json.dumps({"timestamp": "2026-11-27T09:00:00Z",
                                "type": "session_meta",
                                "payload": {"id": uuid}}),
                    json.dumps({"timestamp": "2026-11-27T09:00:01Z",
                                "type": "event_msg",
                                "payload": {"type": "user_message",
                                            "message": "do the frozen task work please"}}),
                ]
                open(p, "w").write("\n".join(lines) + "\n")
                return p

            sel = rollout("aaaaaaaa-0000-0000-0000-000000000001", "09")
            old = rollout("bbbbbbbb-0000-0000-0000-000000000002", "10")
            scratch = os.path.join(tmp, "scratch")
            rows = [{"id": "T09", "thread_id": "aaaaaaaa-0000-0000-0000-000000000001",
                     "rollout": sel, "attempt": 2}]
            probe_home = run_arm.build_probe_home(scratch, rows, live)
            got_files = []
            for dp, _ds, fs in os.walk(probe_home):
                got_files += fs
            self.assertEqual(got_files, [os.path.basename(sel)])
            # The unchanged frozen probe, pointed at probe-home, sees
            # only the selected rollout (not both attempts).
            old_home = probe.HOME
            probe.HOME = probe_home
            try:
                found, _tools, _dupes = probe.scan_codex(
                    _dt.datetime(2026, 11, 27, tzinfo=_dt.timezone.utc),
                    _dt.datetime(2026, 11, 28, tzinfo=_dt.timezone.utc))
            finally:
                probe.HOME = old_home
            sids = [r["session_id"] for r in found]
            self.assertEqual(
                sids, ["aaaaaaaa-0000-0000-0000-000000000001"])


class TestWriteGuardFiles(unittest.TestCase):
    # 4139 turn-2 F5: a file-level symlink in a reused scratch tree
    # must never redirect a write into live ~/.codex.
    def test_safe_write_replaces_symlink_not_live_target(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live", ".codex")
            os.makedirs(live)
            target = os.path.join(live, "victim.json")
            open(target, "w").write("LIVE\n")
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(scratch)
            out = os.path.join(scratch, "execute-snapshot.json")
            os.symlink(target, out)
            run_arm.safe_write_text(out, "SCRATCH\n", live)
            self.assertEqual(open(target).read(), "LIVE\n")
            self.assertFalse(os.path.islink(out))
            self.assertEqual(open(out).read(), "SCRATCH\n")

    def test_safe_write_inside_live_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live", ".codex")
            os.makedirs(live)
            with self.assertRaises(SystemExit):
                run_arm.safe_write_text(
                    os.path.join(live, "results.json"), "x\n", live)

    def test_prepare_into_reused_home_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            _h, codex_home = run_arm.prepare_home(
                scratch, live, "/braind", "/bin/braind",
                "gpt-6.2-sol", "xhigh", False, [], pin_file=False)
            cfg = os.path.join(codex_home, "config.toml")
            before = open(cfg).read()
            with self.assertRaises(SystemExit) as cm:
                run_arm.prepare_home(
                    scratch, live, "/braind", "/bin/braind",
                    "gpt-6.2-sol", "xhigh", False, [], pin_file=False)
            self.assertIn("fresh", str(cm.exception).lower())
            self.assertEqual(open(cfg).read(), before)


class TestCheckerEnv(unittest.TestCase):
    def test_pristine_fails_under_parent_optimize(self):
        td = task_dirs()[0]
        with tempfile.TemporaryDirectory() as tmp:
            work = os.path.join(tmp, "repo")
            shutil.copytree(os.path.join(td, "fixture"), work)
            old = os.environ.get("PYTHONOPTIMIZE")
            os.environ["PYTHONOPTIMIZE"] = "1"
            try:
                r = run_arm.run_check(td, work, os.path.join(tmp, "home"),
                                      os.path.join(tmp, "home", ".codex"))
            finally:
                if old is None:
                    os.environ.pop("PYTHONOPTIMIZE", None)
                else:
                    os.environ["PYTHONOPTIMIZE"] = old
            self.assertNotEqual(r.returncode, 0)

    def test_checker_gets_scratch_home(self):
        with tempfile.TemporaryDirectory() as tmp:
            td = os.path.join(tmp, "task")
            os.makedirs(td)
            open(os.path.join(td, "check.py"), "w").write(
                "import os,sys\n"
                "assert os.environ.get('HOME')==sys.argv[2], os.environ.get('HOME')\n"
                "assert os.environ.get('CODEX_HOME')==sys.argv[3]\n"
                "print('PASS')\n")
            # run_check passes only repo; encode expectation via env instead
            home = os.path.join(tmp, "home")
            codex_home = os.path.join(home, ".codex")
            open(os.path.join(td, "check.py"), "w").write(
                "import os\n"
                f"assert os.environ.get('HOME')=={home!r}, os.environ.get('HOME')\n"
                f"assert os.environ.get('CODEX_HOME')=={codex_home!r}\n"
                "print('PASS')\n")
            r = run_arm.run_check(td, tmp, home, codex_home)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)


if __name__ == "__main__":
    unittest.main()
