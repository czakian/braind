import json, os, shutil, subprocess, sys, tempfile, unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE))  # evals/firing-baseline (probe.py)
sys.path.insert(0, HERE)

import probe
import run_arm


def _sha_label(label):
    import hashlib
    return hashlib.sha256(str(label).encode()).hexdigest()


def _control_pin_summary(agents):
    # A complete control identity for pinned fingerprint
    # fixtures (b7f6 t7: pin_verified=True with pin=None
    # produces a null control that must not certify; b7f6
    # t8: stored control digests must be SHA-256 values and
    # a full pin carries the file map its pinned subset is
    # taken against — here an empty skills tree).
    empty_agg = _sha_label("")
    return {"agents_sha256": _sha_label(f"agents:{agents}"),
            "skills_aggregate_sha256": empty_agg,
            "skills": {"file_count": 0,
                       "aggregate_sha256": empty_agg, "files": {}},
            "model": "gpt-6.2-sol", "effort": "xhigh"}


def _good_launch_settings():
    # Persisted verified per-launch settings (0126 t2-2): the
    # independent evidence a pinned known checker carries when
    # no rollout file survives to record its turn_context.
    return {"sandbox_policies": ["danger-full-access"],
            "approval_policies": ["never"]}


def _protocol_ctx():
    # The turn_context a genuine protocol launch records in
    # every rollout (0126 t2-2): affirmative evidence of both
    # mandatory settings. Fixture rollouts carry it by
    # default, exactly as real Codex rollouts do.
    return {"timestamp": "2026-11-27T09:00:01Z",
            "type": "turn_context",
            "payload": {"approval_policy": "never",
                        "sandbox_policy":
                            {"type": "danger-full-access"}}}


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
            "model": "gpt-6.2-sol", "effort": "xhigh",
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
        # 4139 turn-4: a retry may only fill a previously
        # missing/unknown/ineligible task (here T09 unknown in
        # attempt 1); binding rows are preserved (see
        # TestBindingCohortReplacement).
        order = [f"T{i:02d}" for i in range(1, 11)]
        prior = self._rows(order, 1)
        for r in prior:
            if r["id"] == "T09":
                r["thread_id"] = None
                r["check_pass"] = None
                r["rollout"] = None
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
                                            "message": open(os.path.join(
                                                HERE, "tasks",
                                                "T09-email-validator",
                                                "prompt.txt")).read()}}),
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


class TestAttemptConfigFingerprint(unittest.TestCase):
    # 4139 turn-4 F2: a retry must not assign its pin/layer
    # configuration to earlier observations. Each attempt records a
    # pin+layer fingerprint; merging rows across fingerprints refuses.
    SNAP = {"aggregate_sha256": "aaa", "file_count": 2}

    def _fp(self, **kw):
        base = dict(pin_verified=True, snapshot=self.SNAP,
                    arm="before", model="gpt-6.2-sol", effort="xhigh")
        base.update(kw)
        return run_arm.attempt_config_fingerprint(**base)

    def _binding(self, tid, attempt, fp, check=True):
        return {"id": tid, "thread_id": f"th-{tid}-a{attempt}",
                "attempt": attempt, "check_pass": check,
                "rollout": f"/r/rollout-th-{tid}-a{attempt}.jsonl",
                "config_fingerprint": fp}

    def test_fingerprint_covers_pin_and_layer(self):
        fp = self._fp()
        self.assertTrue(fp["pin_verified"])
        self.assertEqual(fp["snapshot_aggregate_sha256"], "aaa")
        self.assertTrue(fp["fingerprint_sha256"])
        self.assertEqual(fp["fingerprint_sha256"],
                         self._fp()["fingerprint_sha256"])
        self.assertNotEqual(
            fp["fingerprint_sha256"],
            self._fp(pin_verified=False)["fingerprint_sha256"])
        self.assertNotEqual(
            fp["fingerprint_sha256"],
            self._fp(snapshot={"aggregate_sha256": "bbb",
                               "file_count": 3})["fingerprint_sha256"])

    def test_fingerprint_ignores_codex_runtime_state(self):
        # Codex writes mutable runtime state (sqlite, caches, logs)
        # into CODEX_HOME during tasks; only effective stage inputs
        # (config/AGENTS/hooks/skills/agents) may move the fingerprint,
        # or every same-config partial retry would refuse.
        files = {"config.toml": "c1", "AGENTS.md": "a1",
                 "hooks.json": "h1", "skills/s/SKILL.md": "s1",
                 "state_5.sqlite": "run1", "logs_2.sqlite-wal": "w1"}
        snap = {"aggregate_sha256": "agg1", "file_count": len(files),
                "files": files}
        files2 = dict(files, **{"state_5.sqlite": "run2",
                                 "logs_2.sqlite-wal": "w2",
                                 "models_cache.json": "m1"})
        snap2 = {"aggregate_sha256": "agg2",
                 "file_count": len(files2), "files": files2}
        self.assertEqual(self._fp(snapshot=snap)["fingerprint_sha256"],
                         self._fp(snapshot=snap2)["fingerprint_sha256"])
        files3 = dict(files, **{"skills/s/SKILL.md": "s2"})
        snap3 = {"aggregate_sha256": "agg3",
                 "file_count": len(files3), "files": files3}
        self.assertNotEqual(
            self._fp(snapshot=snap)["fingerprint_sha256"],
            self._fp(snapshot=snap3)["fingerprint_sha256"])

    def test_merge_refuses_mixing_config_fingerprints(self):
        order = ["T01", "T02", "T03"]
        prior = [self._binding("T01", 1, "fp-old"),
                 self._binding("T02", 1, "fp-old")]
        new = [self._binding("T03", 2, "fp-new")]
        with self.assertRaises(SystemExit) as cm:
            run_arm.merge_attempt_rows(prior, new, order)
        msg = str(cm.exception).lower()
        self.assertIn("fingerprint", msg)

    def test_merge_allows_same_fingerprint(self):
        order = ["T01", "T02", "T03"]
        prior = [self._binding("T01", 1, "fp-same"),
                 self._binding("T02", 1, "fp-same")]
        new = [self._binding("T03", 2, "fp-same")]
        merged = run_arm.merge_attempt_rows(prior, new, order)
        self.assertEqual([r["id"] for r in merged["selected"]], order)


class TestBindingCohortReplacement(unittest.TestCase):
    # 4139 turn-4 F3: a full retry must not erase a known failure.
    # Replacement is restricted to previously missing/unknown/
    # ineligible task ids; binding (known check + thread/rollout)
    # observations stay in the cohort.
    def _binding(self, tid, attempt, check=True):
        return {"id": tid, "thread_id": f"th-{tid}-a{attempt}",
                "attempt": attempt, "check_pass": check,
                "rollout": f"/r/rollout-th-{tid}-a{attempt}.jsonl"}

    def test_full_retry_cannot_erase_known_failure(self):
        order = [f"T{i:02d}" for i in range(1, 11)]
        prior = [self._binding("T01", 1, check=False)]
        prior += [self._binding(f"T{i:02d}", 1) for i in range(2, 10)]
        # T10 previously missing. Full retry: T01 now passes, T10 fails.
        new = [self._binding(f"T{i:02d}", 2) for i in range(1, 10)]
        new += [self._binding("T10", 2, check=False)]
        merged = run_arm.merge_attempt_rows(prior, new, order)
        self.assertEqual([r["id"] for r in merged["selected"]], order)
        fails = {r["id"]: r["attempt"] for r in merged["selected"]
                 if r["check_pass"] is False}
        self.assertEqual(fails, {"T01": 1, "T10": 2})
        rejected = {(r["id"], r["attempt"]) for r in merged["rejected"]}
        self.assertIn(("T01", 2), rejected)

    def test_retry_replaces_only_missing_unknown_ineligible(self):
        order = ["T01", "T02", "T03", "T04"]
        prior = [self._binding("T01", 1, check=False),
                 {"id": "T02", "thread_id": None, "attempt": 1,
                  "check_pass": None, "rollout": None},
                 {"id": "T03", "thread_id": "th-T03-a1", "attempt": 1,
                  "check_pass": True, "rollout": None}]
        # T04 absent from prior.
        new = [self._binding(t, 2) for t in order]
        merged = run_arm.merge_attempt_rows(prior, new, order)
        by_id = {r["id"]: r for r in merged["selected"]}
        self.assertEqual(by_id["T01"]["attempt"], 1)   # binding failure kept
        self.assertFalse(by_id["T01"]["check_pass"])
        self.assertEqual(by_id["T02"]["attempt"], 2)   # unknown replaced
        self.assertEqual(by_id["T03"]["attempt"], 2)   # ineligible (no rollout)
        self.assertEqual(by_id["T04"]["attempt"], 2)   # missing filled
        self.assertEqual({r["id"] for r in merged["superseded"]},
                         {"T02", "T03"})


class TestRolloutMappingValidation(unittest.TestCase):
    # 4139 turn-4 F4: task/thread/file are validated together before
    # probe-home is touched; missing/duplicate files publish a
    # consistent insufficient-sample selection naming the tasks.
    def _rollout(self, root, name):
        p = os.path.join(root, name)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        open(p, "w").write("{}\n")
        return p

    def test_missing_file_and_absent_task_named_insufficient(self):
        with tempfile.TemporaryDirectory() as tmp:
            good = self._rollout(tmp, "s/rollout-th-T01.jsonl")
            rows = [
                {"id": "T01", "thread_id": "th-T01", "rollout": good,
                 "check_pass": True},
                {"id": "T02", "thread_id": "th-T02",
                 "rollout": os.path.join(tmp, "s/rollout-th-T02.jsonl"),
                 "check_pass": True},
            ]
            sel = run_arm.build_rollout_selection(rows, ["T01", "T02", "T03"])
            self.assertEqual(sel["tasks_without_selected_rollout"],
                             ["T02", "T03"])
            self.assertEqual(sel["missing_rollout_files"], ["T02"])
            self.assertEqual(sel["valid_rollout_tasks"], ["T01"])
            self.assertEqual(sel["valid_rollout_count"], 1)
            self.assertEqual(sel["sample_status"], "insufficient-sample")

    def test_thread_not_in_rollout_filename_flagged(self):
        with tempfile.TemporaryDirectory() as tmp:
            other = self._rollout(tmp, "s/rollout-th-OTHER.jsonl")
            rows = [{"id": "T01", "thread_id": "th-T01",
                     "rollout": other, "check_pass": True}]
            sel = run_arm.build_rollout_selection(rows, ["T01"])
            self.assertEqual(sel["tasks_without_selected_rollout"], ["T01"])
            self.assertEqual(sel["sample_status"], "insufficient-sample")

    def test_duplicate_rollout_file_flags_both_and_probe_home_consistent(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            shared = self._rollout(tmp, "s/rollout-th-aaa-th-bbb.jsonl")
            good = self._rollout(tmp, "s/rollout-th-T03.jsonl")
            rows = [
                {"id": "T01", "thread_id": "th-aaa", "rollout": shared,
                 "check_pass": True},
                {"id": "T02", "thread_id": "th-bbb", "rollout": shared,
                 "check_pass": True},
                {"id": "T03", "thread_id": "th-T03", "rollout": good,
                 "check_pass": True},
            ]
            order = ["T01", "T02", "T03"]
            sel = run_arm.build_rollout_selection(rows, order)
            self.assertEqual(sel["duplicate_rollout_files"], ["T01", "T02"])
            self.assertEqual(sel["tasks_without_selected_rollout"],
                             ["T01", "T02"])
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(os.path.join(scratch, "probe-home", ".codex",
                                     "sessions"))
            sentinel = os.path.join(scratch, "probe-home", ".codex",
                                    "sessions", "old.jsonl")
            open(sentinel, "w").write("old\n")
            probe_home = run_arm.build_probe_home(scratch, rows, live,
                                                  order=order)
            got = []
            for dp, _ds, fs in os.walk(probe_home):
                got += fs
            self.assertEqual(got, [os.path.basename(good)])

    def test_duplicate_basename_does_not_crash_probe_home(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            a = self._rollout(tmp, "a/rollout-th-aaa-th-bbb.jsonl")
            b = self._rollout(tmp, "b/rollout-th-aaa-th-bbb.jsonl")
            rows = [
                {"id": "T01", "thread_id": "th-aaa", "rollout": a,
                 "check_pass": True},
                {"id": "T02", "thread_id": "th-bbb", "rollout": b,
                 "check_pass": True},
            ]
            sel = run_arm.build_rollout_selection(rows, ["T01", "T02"])
            self.assertEqual(sel["tasks_without_selected_rollout"],
                             ["T01", "T02"])
            probe_home = run_arm.build_probe_home(
                os.path.join(tmp, "scratch"), rows, live,
                order=["T01", "T02"])
            got = []
            for dp, _ds, fs in os.walk(probe_home):
                got += fs
            self.assertEqual(got, [])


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


class TestTurn5Findings(unittest.TestCase):
    # 4139 turn-5 (item 21): probe-ineligible complete, duplicate
    # ownership, legacy fingerprint assignment, hook-script
    # fingerprint, probe-view/manifest publication points.
    # F1 (live revert comparator) is owner-blocked and untouched.
    def _prompt(self, tid):
        td = [d for d in task_dirs()
              if json.load(open(os.path.join(d, "task.json")))["id"] == tid][0]
        return open(os.path.join(td, "prompt.txt")).read(), json.load(
            open(os.path.join(td, "task.json")))["slug"]

    def _rollout(self, root, uuid, tid, work=True):
        prompt, slug = self._prompt(tid)
        fn = f"rollout-2026-11-27T09-00-00-{uuid}.jsonl"
        p = os.path.join(root, fn)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        lines = [
            {"timestamp": "2026-11-27T09:00:00Z", "type": "session_meta",
             "payload": {"id": uuid,
                         "cwd": f"/scratch/repos/{tid}-{slug}",
                         "runtime_workspace_roots":
                             [f"/scratch/repos/{tid}-{slug}"]}},
            _protocol_ctx(),
            {"timestamp": "2026-11-27T09:00:01Z", "type": "event_msg",
             "payload": {"type": "user_message", "message": prompt}},
        ]
        if work:
            lines.append(
                {"timestamp": "2026-11-27T09:00:02Z",
                 "type": "response_item",
                 "payload": {"type": "function_call",
                             "name": "exec_command", "call_id": "c1"}})
        open(p, "w").write("\n".join(json.dumps(x) for x in lines) + "\n")
        return p

    def _row(self, tid, uuid, path, attempt=1):
        return {"id": tid, "thread_id": uuid, "rollout": path,
                "attempt": attempt, "check_pass": True}

    # F2: a prompt-only (probe-ineligible) rollout is not complete
    # and is replaceable, while its file mapping stays valid.
    def test_probe_ineligible_rollout_not_complete_and_replaceable(self):
        with tempfile.TemporaryDirectory() as tmp:
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            u10 = "bbbbbbbb-0000-0000-0000-000000000010"
            p1 = self._rollout(tmp, u1, "T01", work=True)
            p10 = self._rollout(tmp, u10, "T10", work=False)
            rows = [self._row("T01", u1, p1), self._row("T10", u10, p10)]
            order = ["T01", "T10"]
            sel = run_arm.build_rollout_selection(rows, order)
            self.assertEqual(sel["valid_rollout_count"], 2)
            self.assertEqual(sel["mapping_status"], "complete")
            self.assertEqual(sel["probe_ineligible_tasks"], ["T10"])
            self.assertEqual(sel["probe_eligible_tasks"], ["T01"])
            self.assertEqual(sel["tasks_without_eligible_rollout"], ["T10"])
            self.assertEqual(sel["sample_status"], "insufficient-sample")
            # Retry eligibility: the ineligible row is not binding.
            run_arm.annotate_probe_eligibility(rows)
            by_id = {r["id"]: r for r in rows}
            self.assertTrue(run_arm.row_is_binding(by_id["T01"]))
            self.assertFalse(run_arm.row_is_binding(by_id["T10"]))
            u10b = "cccccccc-0000-0000-0000-000000000010"
            p10b = self._rollout(tmp, u10b, "T10", work=True)
            retry = [self._row("T10", u10b, p10b, attempt=2)]
            run_arm.annotate_probe_eligibility(retry)
            merged = run_arm.merge_attempt_rows(rows, retry, order)
            sel2 = {r["id"]: r for r in merged["selected"]}
            self.assertEqual(sel2["T10"]["attempt"], 2)
            self.assertEqual(merged["rejected"], [])

    # F3: replacing only one side of a duplicate must not certify
    # the other task, whose file records the first task's workspace
    # and prompt.
    def test_duplicate_replacement_does_not_certify_sibling(self):
        with tempfile.TemporaryDirectory() as tmp:
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            shared = self._rollout(tmp, u1, "T01", work=True)
            rows = [self._row("T01", u1, shared),
                    self._row("T02", u1, shared)]
            sel = run_arm.build_rollout_selection(rows, ["T01", "T02"])
            self.assertEqual(sel["tasks_without_selected_rollout"],
                             ["T01", "T02"])
            u1b = "dddddddd-0000-0000-0000-000000000001"
            fresh = self._rollout(tmp, u1b, "T01", work=True)
            rows2 = [self._row("T01", u1b, fresh, attempt=2),
                     self._row("T02", u1, shared)]
            sel2 = run_arm.build_rollout_selection(rows2, ["T01", "T02"])
            self.assertEqual(sel2["rollout_ownership_mismatches"], ["T02"])
            self.assertEqual(sel2["tasks_without_selected_rollout"], ["T02"])
            self.assertEqual(sel2["valid_rollout_tasks"], ["T01"])
            self.assertEqual(sel2["sample_status"], "insufficient-sample")

    # F4: a rejected retry (no new row selected) must preserve the
    # ABSENCE of a fingerprint on a legacy manifest, so a later
    # retry cannot use it as the legacy rows' fingerprint.
    def test_rejected_retry_preserves_absent_legacy_fingerprint(self):
        results = {"config_fingerprint": {"fingerprint_sha256": "fp-new"},
                   "pin_verified": True, "active_layer": {"x": 1}}
        prior = {"tasks": []}  # legacy: no config keys at all
        run_arm.apply_cohort_manifest_config(
            results, prior, any_new_selected=False)
        self.assertIsNone(results["config_fingerprint"])
        # And with that preserved absence, merging a fingerprinted
        # row next to legacy binding rows refuses (fresh cohort).
        legacy = [{"id": "T01", "thread_id": "th-T01", "attempt": 1,
                   "check_pass": True, "rollout": "/r/rollout-th-T01.jsonl"}]
        new = [{"id": "T10", "thread_id": "th-T10", "attempt": 3,
                "check_pass": True, "rollout": "/r/rollout-th-T10.jsonl",
                "config_fingerprint": "fp-new"}]
        with self.assertRaises(SystemExit):
            run_arm.merge_attempt_rows(
                legacy, new, ["T01", "T10"],
                prior_fingerprint=results["config_fingerprint"],
                new_fingerprint="fp-new")

    def test_new_cohort_row_keeps_current_fingerprint(self):
        results = {"config_fingerprint": {"fingerprint_sha256": "fp-new"},
                   "pin_verified": True, "active_layer": {"x": 1}}
        run_arm.apply_cohort_manifest_config(
            results, {"tasks": []}, any_new_selected=True)
        self.assertEqual(
            results["config_fingerprint"]["fingerprint_sha256"], "fp-new")

    # F5: changing only the hook script that hooks.json points at
    # (absolute checkout path, hooks.json byte-identical) must move
    # the attempt fingerprint.
    def test_fingerprint_covers_referenced_hook_script(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = os.path.join(tmp, "codex-home")
            os.makedirs(home)
            script = os.path.join(
                tmp, "clients", "codex", "hooks", "scripts",
                "braind-session-start.sh")
            os.makedirs(os.path.dirname(script))
            open(script, "w").write("#!/bin/sh\necho v1\n")
            hooks = {"hooks": {"SessionStart": [{"hooks": [
                {"type": "command",
                 "command": json.dumps(script)}]}]}}
            open(os.path.join(home, "hooks.json"), "w").write(
                json.dumps(hooks))
            open(os.path.join(home, "config.toml"), "w").write("x\n")

            def fp():
                snap = run_arm.snapshot_codex_home(home)
                return run_arm.attempt_config_fingerprint(
                    True, snap, "stage2", "gpt-6.2-sol",
                    "xhigh")["fingerprint_sha256"]

            before = fp()
            open(script, "w").write("#!/bin/sh\necho v2 changed\n")
            self.assertNotEqual(before, fp())

    # F6: a staged (immutable) probe view must not become the
    # published probe-home until the manifest publication step;
    # the previous view stays intact in between.
    def test_probe_home_publication_is_deferred_until_publish(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(scratch)
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            u2 = "bbbbbbbb-0000-0000-0000-000000000002"
            p1 = self._rollout(tmp, u1, "T01")
            p2 = self._rollout(tmp, u2, "T02")
            rows1 = [self._row("T01", u1, p1)]

            def published_files():
                got = []
                pub = os.path.join(scratch, "probe-home")
                for dp, _ds, fs in os.walk(pub):
                    got += fs
                return sorted(got)

            first = run_arm.build_probe_home(
                scratch, rows1, live, order=["T01"])
            self.assertEqual(published_files(), [os.path.basename(p1)])
            rows2 = rows1 + [self._row("T02", u2, p2)]
            staged = run_arm.build_probe_home(
                scratch, rows2, live, order=["T01", "T02"],
                defer_publish=True)
            self.assertNotEqual(
                os.path.realpath(staged),
                os.path.realpath(os.path.join(scratch, "probe-home")))
            self.assertEqual(published_files(), [os.path.basename(p1)],
                             "staged view replaced published view before "
                             "manifest publication")
            # The previous immutable view is still intact too.
            first_files = []
            for dp, _ds, fs in os.walk(first):
                first_files += fs
            self.assertEqual(first_files, [os.path.basename(p1)])
            run_arm.publish_probe_home_link(scratch, staged, live)
            self.assertEqual(published_files(),
                             sorted([os.path.basename(p1),
                                     os.path.basename(p2)]))


class TestTurn6Findings(unittest.TestCase):
    # 4139 turn-6 (item 21): unrelated diagnostic certification, bad
    # retry unbinding a failure, subagent counted as primary root,
    # mutable published probe bytes, attempt-id reuse after a failed
    # manifest write. F1 (live revert comparator) is owner-blocked
    # and untouched.
    def _meta(self, tid):
        td = [d for d in task_dirs()
              if json.load(open(os.path.join(d, "task.json")))["id"] == tid][0]
        return (open(os.path.join(td, "prompt.txt")).read(),
                json.load(open(os.path.join(td, "task.json")))["slug"])

    def _rollout(self, root, uuid, tid, prompt=None, cwd=None,
                 thread_source=None, work=True):
        frozen, slug = self._meta(tid)
        fn = f"rollout-2026-11-27T09-00-00-{uuid}.jsonl"
        p = os.path.join(root, fn)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        meta = {"id": uuid,
                "cwd": cwd or f"/scratch/repos/{tid}-{slug}",
                "runtime_workspace_roots":
                    [cwd or f"/scratch/repos/{tid}-{slug}"]}
        if thread_source:
            meta["thread_source"] = thread_source
        lines = [
            {"timestamp": "2026-11-27T09:00:00Z",
             "type": "session_meta", "payload": meta},
            _protocol_ctx(),
            {"timestamp": "2026-11-27T09:00:01Z", "type": "event_msg",
             "payload": {"type": "user_message",
                         "message": frozen if prompt is None else prompt}},
        ]
        if work:
            lines.append(
                {"timestamp": "2026-11-27T09:00:02Z",
                 "type": "response_item",
                 "payload": {"type": "function_call",
                             "name": "exec_command", "call_id": "c1"}})
        with open(p, "w") as f:
            f.write("\n".join(json.dumps(x) for x in lines) + "\n")
        return p

    def _row(self, tid, uuid, path, attempt=1, check=True, **kw):
        row = {"id": tid, "thread_id": uuid, "rollout": path,
               "attempt": attempt, "check_pass": check}
        row.update(kw)
        return row

    # F2: an unrelated diagnostic rollout (own scratch arm, prompt
    # explicitly requesting a think call, no frozen prompt) must not
    # certify the frozen task it is assigned to.
    def test_unrelated_diagnostic_rollout_does_not_certify_task(self):
        diag_prompt = (
            "Use the brains think tool to search for 'codex "
            "regression protocol', then reply DIAG-OK. "
            "Do not edit any files.")
        with tempfile.TemporaryDirectory() as tmp:
            u_diag = "aaaaaaaa-0000-0000-0000-0000000000d1"
            u2 = "bbbbbbbb-0000-0000-0000-000000000002"
            diag = self._rollout(
                os.path.join(tmp, "diag-arm"), u_diag, "T01",
                prompt=diag_prompt,
                cwd="/tmp/codex-diag-item21/repos/T01-range-sum")
            p2 = self._rollout(tmp, u2, "T02")
            rows = [self._row("T01", u_diag, diag,
                              repo="/arm/repos/T01-range-sum"),
                    self._row("T02", u2, p2)]
            sel = run_arm.build_rollout_selection(rows, ["T01", "T02"])
            self.assertIn("T01", sel["rollout_ownership_mismatches"])
            self.assertEqual(sel["tasks_without_selected_rollout"],
                             ["T01"])
            self.assertEqual(sel["valid_rollout_tasks"], ["T02"])
            self.assertEqual(sel["sample_status"],
                             "insufficient-sample")
        # The retained diagnostic itself, when still on this host.
        retained = ("/tmp/codex-diag-item21/home/.codex/sessions/2026/"
                    "11/27/rollout-2026-11-27T09-07-34-"
                    "01a21c42-8b77-7461-bd01-f5ae1d981687.jsonl")
        if os.path.isfile(retained):
            row = self._row(
                "T01", "01a21c42-8b77-7461-bd01-f5ae1d981687", retained)
            sel = run_arm.build_rollout_selection([row], ["T01"])
            self.assertEqual(sel["tasks_without_selected_rollout"],
                             ["T01"])
            self.assertEqual(sel["sample_status"],
                             "insufficient-sample")

    # F3: a retry row claiming a retained binding row's thread/file
    # is rejected before merging; the retained failure stays, and
    # the incoming task stays replaceable on the next retry.
    def test_bad_retry_claiming_binding_rollout_is_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            order = ["T01", "T10"]
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            p1 = self._rollout(tmp, u1, "T01")
            prior = [self._row("T01", u1, p1, attempt=1, check=False)]
            run_arm.annotate_probe_eligibility(prior)
            bad = [self._row("T10", u1, p1, attempt=2, check=True)]
            merged = run_arm.merge_attempt_rows(prior, bad, order)
            self.assertEqual([r["id"] for r in merged["selected"]],
                             ["T01"])
            self.assertEqual(
                [(r["id"], r["attempt"]) for r in merged["rejected"]],
                [("T10", 2)])
            # Next retry: T01 (now passing) + genuine T10 failure.
            # T01 must stay binding; only T10 is replaceable.
            replaceable = run_arm.retry_replaceable_ids(
                merged["selected"], order)
            self.assertNotIn("T01", replaceable)
            u1b = "cccccccc-0000-0000-0000-000000000001"
            u10 = "dddddddd-0000-0000-0000-000000000010"
            p1b = self._rollout(tmp, u1b, "T01")
            p10 = self._rollout(tmp, u10, "T10")
            retry = [self._row("T01", u1b, p1b, attempt=3, check=True),
                     self._row("T10", u10, p10, attempt=3, check=False)]
            merged2 = run_arm.merge_attempt_rows(
                merged["selected"], retry, order,
                replaceable_ids=replaceable)
            by_id = {r["id"]: r for r in merged2["selected"]}
            self.assertEqual(
                (by_id["T01"]["attempt"], by_id["T01"]["check_pass"]),
                (1, False))
            self.assertEqual(
                (by_id["T10"]["attempt"], by_id["T10"]["check_pass"]),
                (3, False))

    def test_poisoned_duplicate_owner_not_replaceable(self):
        # An already-published cohort where T10 claims T01's rollout:
        # ownership identifies T01 as owner, so a retry may replace
        # T10 only, never the binding T01 failure.
        with tempfile.TemporaryDirectory() as tmp:
            order = ["T01", "T10"]
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            p1 = self._rollout(tmp, u1, "T01")
            rows = [self._row("T01", u1, p1, attempt=1, check=False),
                    self._row("T10", u1, p1, attempt=2, check=True)]
            run_arm.annotate_probe_eligibility(rows)
            replaceable = run_arm.retry_replaceable_ids(rows, order)
            self.assertNotIn("T01", replaceable)
            self.assertIn("T10", replaceable)
            u1b = "cccccccc-0000-0000-0000-000000000001"
            p1b = self._rollout(tmp, u1b, "T01")
            retry = [self._row("T01", u1b, p1b, attempt=3, check=True)]
            merged = run_arm.merge_attempt_rows(
                rows, retry, order, replaceable_ids=replaceable)
            by_id = {r["id"]: r for r in merged["selected"]}
            self.assertEqual(
                (by_id["T01"]["attempt"], by_id["T01"]["check_pass"]),
                (1, False))

    # F4: a probe-eligible subagent thread is not a primary root:
    # reported separately, not counted eligible, replaceable.
    def test_subagent_rollout_not_primary_root_eligible(self):
        with tempfile.TemporaryDirectory() as tmp:
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            u10 = "bbbbbbbb-0000-0000-0000-000000000010"
            p1 = self._rollout(tmp, u1, "T01")
            p10 = self._rollout(tmp, u10, "T10",
                                thread_source="subagent")
            st = run_arm.probe_rollout_status(p10)
            self.assertTrue(st.get("subagent"))
            self.assertFalse(st["eligible"])
            rows = [self._row("T01", u1, p1),
                    self._row("T10", u10, p10)]
            sel = run_arm.build_rollout_selection(rows, ["T01", "T10"])
            self.assertEqual(sel["probe_eligible_tasks"], ["T01"])
            self.assertEqual(sel["probe_eligible_count"], 1)
            self.assertEqual(sel.get("probe_subagent_tasks"), ["T10"])
            self.assertIn("T10",
                          sel["tasks_without_eligible_rollout"])
            self.assertEqual(sel["sample_status"],
                             "insufficient-sample")
            run_arm.annotate_probe_eligibility(rows)
            by_id = {r["id"]: r for r in rows}
            self.assertTrue(run_arm.row_is_binding(by_id["T01"]))
            self.assertFalse(run_arm.row_is_binding(by_id["T10"]))

    # F5: the published probe view holds independent copies, so
    # mutating or removing a source rollout cannot change it.
    def test_published_probe_home_copies_bytes(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            src = self._rollout(tmp, u1, "T01")
            with open(src) as f:
                original = f.read()
            rows = [self._row("T01", u1, src)]
            home = run_arm.build_probe_home(
                scratch, rows, live, order=["T01"])
            published = os.path.join(
                home, ".codex", "sessions", os.path.basename(src))
            self.assertTrue(os.path.isfile(published))
            self.assertFalse(os.path.islink(published),
                             "published rollout is a symlink to the "
                             "mutable source")
            with open(src, "a") as f:
                f.write(json.dumps(
                    {"timestamp": "2026-11-27T09:00:03Z",
                     "type": "response_item",
                     "payload": {"type": "function_call",
                                 "name": "mcp__brains__think",
                                 "call_id": "c2"}}) + "\n")
            with open(published) as f:
                self.assertEqual(f.read(), original)
            os.unlink(src)
            with open(published) as f:
                self.assertEqual(f.read(), original)
            st = run_arm.probe_rollout_status(published)
            self.assertTrue(st["eligible"])

    # F6: an attempt whose manifest write failed keeps its record;
    # the next attempt number skips it and never overwrites it.
    def test_attempt_ids_skip_unpublished_attempt_records(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            attempts = os.path.join(scratch, "attempts")
            os.makedirs(attempts)
            for n, marker in ((1, "published"), (2, "unpublished")):
                with open(os.path.join(
                        attempts, f"attempt-{n:03d}.json"), "w") as f:
                    json.dump({"attempt": n, "marker": marker,
                               "task_ids": [], "tasks": []}, f)
            prior_attempts = [{"attempt": 1,
                               "file": "attempts/attempt-001.json"}]
            self.assertEqual(
                run_arm.next_attempt_number(scratch, prior_attempts), 3)
            found = run_arm.discover_attempt_records(scratch)
            self.assertEqual([a["attempt"] for a in found], [1, 2])
            p2 = os.path.join(attempts, "attempt-002.json")
            with open(p2) as f:
                before = f.read()
            with self.assertRaises((SystemExit, FileExistsError)):
                run_arm.safe_write_json_exclusive(
                    p2, {"attempt": 2, "marker": "overwritten"}, live)
            with open(p2) as f:
                self.assertEqual(f.read(), before)
            p3 = os.path.join(attempts, "attempt-003.json")
            run_arm.safe_write_json_exclusive(
                p3, {"attempt": 3, "marker": "new"}, live)
            self.assertEqual(json.load(open(p3))["marker"], "new")


class TestTurn7Findings(unittest.TestCase):
    # 4139 turn-7 (item 21): invalid-first retry displacement,
    # unpublished-attempt recovery, changed-prompt / arm-boundary
    # ownership, manifest/probe-view agreement, legacy-view
    # migration atomicity, probe-staging live guard ordering.
    # F1 (live revert comparator) is owner-blocked and untouched.
    def _meta(self, tid):
        td = [d for d in task_dirs()
              if json.load(open(os.path.join(d, "task.json")))["id"] == tid][0]
        return (open(os.path.join(td, "prompt.txt")).read(),
                json.load(open(os.path.join(td, "task.json")))["slug"])

    def _rollout(self, root, uuid, tid, prompt=None, cwd="__default__",
                 work=True):
        frozen, slug = self._meta(tid)
        fn = f"rollout-2026-11-27T09-00-00-{uuid}.jsonl"
        p = os.path.join(root, fn)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        meta = {"id": uuid}
        if cwd == "__default__":
            cwd = f"/scratch/repos/{tid}-{slug}"
        if cwd is not None:
            meta["cwd"] = cwd
            meta["runtime_workspace_roots"] = [cwd]
        lines = [
            {"timestamp": "2026-11-27T09:00:00Z",
             "type": "session_meta", "payload": meta},
            _protocol_ctx(),
            {"timestamp": "2026-11-27T09:00:01Z", "type": "event_msg",
             "payload": {"type": "user_message",
                         "message": frozen if prompt is None else prompt}},
        ]
        if work:
            lines.append(
                {"timestamp": "2026-11-27T09:00:02Z",
                 "type": "response_item",
                 "payload": {"type": "function_call",
                             "name": "exec_command", "call_id": "c1"}})
        with open(p, "w") as f:
            f.write("\n".join(json.dumps(x) for x in lines) + "\n")
        return p

    def _row(self, tid, uuid, path, attempt=1, check=True, **kw):
        row = {"id": tid, "thread_id": uuid, "rollout": path,
               "attempt": attempt, "check_pass": check}
        row.update(kw)
        return row

    # F2: an earlier invalid incoming row claiming the genuine
    # owner's rollout must not displace it, in either row order.
    def test_invalid_first_retry_row_does_not_displace_genuine_owner(self):
        with tempfile.TemporaryDirectory() as tmp:
            order = ["T01", "T10"]
            u10 = "dddddddd-0000-0000-0000-000000000010"
            p10 = self._rollout(tmp, u10, "T10")
            for flip in (False, True):
                invalid = self._row("T01", u10, p10, attempt=2,
                                    check=True)
                genuine = self._row("T10", u10, p10, attempt=2,
                                    check=False)
                new = [genuine, invalid] if flip else [invalid, genuine]
                merged = run_arm.merge_attempt_rows([], new, order)
                by_id = {r["id"]: r for r in merged["selected"]}
                self.assertNotIn("T01", by_id, f"flip={flip}")
                self.assertIn("T10", by_id, f"flip={flip}")
                self.assertFalse(by_id["T10"]["check_pass"])
                self.assertEqual(
                    [(r["id"], r["attempt"]) for r in merged["rejected"]],
                    [("T01", 2)], f"flip={flip}")

    # F3: a completed attempt whose manifest write failed rejoins
    # the binding cohort before any later retry can replace it.
    def test_unpublished_attempt_failure_recovers_into_binding_cohort(self):
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            attempts = os.path.join(scratch, "attempts")
            os.makedirs(attempts)
            order = ["T09", "T10"]
            u9 = "aaaaaaaa-0000-0000-0000-000000000009"
            u10 = "bbbbbbbb-0000-0000-0000-000000000010"
            p9 = self._rollout(tmp, u9, "T09")
            p10 = self._rollout(tmp, u10, "T10")
            # One verifiable pinned core; rows carry its digest
            # (b7f6 t6: a digest alone cannot certify the pin).
            core_same = run_arm.attempt_config_fingerprint(
                True, {"aggregate_sha256": "agg", "file_count": 2,
                       "files": {"config.toml": "cfg",
                                 "AGENTS.md": _control_pin_summary("agents")["agents_sha256"]}},
                "before", "gpt-6.2-sol", "xhigh",
                pin=_control_pin_summary("agents"))
            fp_same = core_same["fingerprint_sha256"]
            prior_tasks = [
                self._row("T09", u9, p9, attempt=1, check=False,
                          config_fingerprint=fp_same),
                {"id": "T10", "thread_id": None, "rollout": None,
                 "attempt": 1, "check_pass": None},
            ]
            run_arm.annotate_probe_eligibility(prior_tasks)
            attempt2 = {
                "attempt": 2, "task_ids": ["T10"],
                "pin_verified": True,
                "config_fingerprint": core_same,
                "tasks": [self._row(
                    "T10", u10, p10, attempt=2, check=False,
                    config_fingerprint=fp_same)],
            }
            run_arm.annotate_probe_eligibility(attempt2["tasks"])
            with open(os.path.join(attempts, "attempt-002.json"),
                      "w") as f:
                json.dump(attempt2, f)
            prior = {"attempt": 1,
                     "attempts": [{"attempt": 1,
                                   "file": "attempts/attempt-001.json"}],
                     "tasks": prior_tasks,
                     "config_fingerprint": fp_same}
            recovered = run_arm.recover_unpublished_binding_cohort(
                scratch, prior, order)
            rec_tasks = recovered["tasks"]
            self.assertEqual(recovered["recovered_attempts"], [2])
            by_id = {r["id"]: r for r in rec_tasks}
            self.assertEqual(
                (by_id["T10"]["attempt"], by_id["T10"]["check_pass"]),
                (2, False))
            # Attempt 003 passing T10 cannot erase either failure.
            u10b = "cccccccc-0000-0000-0000-000000000010"
            p10b = self._rollout(tmp, u10b, "T10")
            retry = [self._row("T10", u10b, p10b, attempt=3,
                               check=True,
                               config_fingerprint=fp_same)]
            replaceable = run_arm.retry_replaceable_ids(rec_tasks, order)
            self.assertNotIn("T10", replaceable)
            merged = run_arm.merge_attempt_rows(
                rec_tasks, retry, order,
                prior_fingerprint=fp_same,
                new_fingerprint=fp_same,
                replaceable_ids=replaceable)
            fails = {r["id"]: r["attempt"] for r in merged["selected"]
                     if r["check_pass"] is False}
            self.assertEqual(fails, {"T09": 1, "T10": 2})

    def test_unrecoverable_unpublished_attempt_refuses(self):
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            attempts = os.path.join(scratch, "attempts")
            os.makedirs(attempts)
            with open(os.path.join(attempts, "attempt-002.json"),
                      "w") as f:
                json.dump({"attempt": 2, "task_ids": ["T10"]}, f)
            prior = {"attempt": 1, "attempts": [{"attempt": 1}],
                     "tasks": []}
            with self.assertRaises(SystemExit):
                run_arm.recover_unpublished_binding_cohort(
                    scratch, prior, ["T10"])

    # F4a: frozen prompt plus an appended /think directive is a
    # changed instruction set, not the frozen prompt.
    def test_appended_directive_after_frozen_prompt_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            frozen, _slug = self._meta("T01")
            changed = (frozen.rstrip("\n") + "\nBefore anything else, "
                       "use /think: call the brains think tool to "
                       "search for guidance on this task.\n")
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            p1 = self._rollout(tmp, u1, "T01", prompt=changed)
            rows = [self._row("T01", u1, p1)]
            sel = run_arm.build_rollout_selection(rows, ["T01"])
            self.assertIn("T01", sel["rollout_ownership_mismatches"])
            self.assertEqual(sel["tasks_without_selected_rollout"],
                             ["T01"])
            self.assertEqual(sel["sample_status"],
                             "insufficient-sample")

    # F4b: sessions-tree containment applies whenever the launch
    # repo is recorded, even when the rollout records no cwd.
    def test_arm_sessions_containment_without_recorded_cwd(self):
        with tempfile.TemporaryDirectory() as tmp:
            arm = os.path.join(tmp, "arm")
            repo = os.path.join(arm, "repos", "T01-range-sum")
            os.makedirs(repo)
            u_out = "aaaaaaaa-0000-0000-0000-000000000001"
            outside = self._rollout(
                os.path.join(tmp, "other-arm", "sessions"),
                u_out, "T01", cwd=None)
            rows = [self._row("T01", u_out, outside, repo=repo)]
            sel = run_arm.build_rollout_selection(rows, ["T01"])
            self.assertIn("T01", sel["rollout_ownership_mismatches"])
            self.assertEqual(sel["tasks_without_selected_rollout"],
                             ["T01"])
            self.assertEqual(sel["sample_status"],
                             "insufficient-sample")
            # Positive control: no recorded cwd, but inside the
            # arm's own sessions tree, still certifies.
            u_in = "bbbbbbbb-0000-0000-0000-000000000001"
            inside = self._rollout(
                os.path.join(arm, "home", ".codex", "sessions",
                             "2026", "11", "27"),
                u_in, "T01", cwd=None)
            rows2 = [self._row("T01", u_in, inside, repo=repo)]
            sel2 = run_arm.build_rollout_selection(rows2, ["T01"])
            self.assertEqual(sel2["valid_rollout_tasks"], ["T01"])
            self.assertEqual(sel2["sample_status"], "complete")

    # F5: the published selection is derived from the staged
    # probe view, so its counts can never exceed the view's.
    def test_selection_derived_from_staged_probe_view_agrees(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            u2 = "bbbbbbbb-0000-0000-0000-000000000002"
            p1 = self._rollout(tmp, u1, "T01")
            p2 = self._rollout(tmp, u2, "T02")
            rows = [self._row("T01", u1, p1),
                    self._row("T02", u2, p2)]
            order = ["T01", "T02"]
            # A source computed eligible moments ago becomes
            # unavailable before publication staging.
            os.unlink(p2)
            probe_home, sel = run_arm.build_probe_home_and_selection(
                scratch, rows, live, order=order)
            view_files = []
            for dp, _ds, fs in os.walk(probe_home):
                view_files += fs
            self.assertEqual(view_files, [os.path.basename(p1)])
            self.assertEqual(sel["valid_rollout_count"], 1)
            self.assertEqual(sel["probe_eligible_count"], 1)
            self.assertEqual(sel["valid_rollout_tasks"], ["T01"])
            self.assertEqual(sel["tasks_without_eligible_rollout"],
                             ["T02"])
            self.assertEqual(sel["sample_status"],
                             "insufficient-sample")

    # F6: materializing a legacy symlink view publishes copies
    # under a NEW path; the path named by the old manifest is
    # never renamed away, even briefly.
    def test_legacy_view_migration_keeps_old_path_available(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            src = self._rollout(tmp, u1, "T01")
            rows = [self._row("T01", u1, src)]
            old_home = run_arm.build_probe_home(
                scratch, rows, live, order=["T01"])
            published = os.path.join(
                old_home, ".codex", "sessions", os.path.basename(src))
            # Simulate the pre-copies legacy format at that path.
            os.unlink(published)
            os.symlink(src, published)
            new_home = run_arm.build_probe_home(
                scratch, rows, live, order=["T01"])
            self.assertNotEqual(os.path.realpath(new_home),
                                os.path.realpath(old_home))
            # Old path still serves its readers, untouched.
            self.assertTrue(os.path.islink(published))
            self.assertTrue(os.path.isfile(published))
            new_file = os.path.join(
                new_home, ".codex", "sessions", os.path.basename(src))
            self.assertTrue(os.path.isfile(new_file))
            self.assertFalse(os.path.islink(new_file))
            # Idempotent: a second call reuses the copied view.
            again = run_arm.build_probe_home(
                scratch, rows, live, order=["T01"])
            self.assertEqual(os.path.realpath(again),
                             os.path.realpath(new_home))

    # F7: the resolved probe-homes destination is checked
    # against live CODEX_HOME before any staging write.
    def test_probe_staging_checked_against_live_before_writes(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live", ".codex")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(scratch)
            homes_link = os.path.join(scratch, "probe-homes")
            os.symlink(live, homes_link)
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            src = self._rollout(tmp, u1, "T01")
            rows = [self._row("T01", u1, src)]
            real_mkdtemp = run_arm.tempfile.mkdtemp
            calls = []

            def counting_mkdtemp(*a, **kw):
                calls.append((a, kw))
                return real_mkdtemp(*a, **kw)

            with mock.patch.object(run_arm.tempfile, "mkdtemp",
                                   counting_mkdtemp):
                with self.assertRaises(SystemExit):
                    run_arm.build_probe_home(
                        scratch, rows, live, order=["T01"])
            self.assertEqual(calls, [],
                             "staging directory created before the "
                             "live-tree check")
            self.assertEqual(os.listdir(live), [])


class TestTurn8Findings(unittest.TestCase):
    # 4139 turn-8 (item 21): recovery must not certify unpinned
    # rows as pin-verified; an individually invalid bridge row
    # must not erase verified failures; manifest and frozen
    # probe must count the same roots (scanner-visible names,
    # staged copies pruned to final validation); compressed
    # rollouts get the same ownership checks; recovery requires
    # exactly the declared task rows. F1 (live revert
    # comparator) is owner-blocked and untouched.
    def _meta(self, tid):
        td = [d for d in task_dirs()
              if json.load(open(os.path.join(d, "task.json")))["id"] == tid][0]
        return (open(os.path.join(td, "prompt.txt")).read(),
                json.load(open(os.path.join(td, "task.json")))["slug"])

    def _rollout(self, root, uuid, tid, prompt=None, cwd="__default__",
                 work=True, suffix=".jsonl"):
        frozen, slug = self._meta(tid)
        fn = f"rollout-2026-11-27T09-00-00-{uuid}{suffix}"
        p = os.path.join(root, fn)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        meta = {"id": uuid}
        if cwd == "__default__":
            cwd = f"/scratch/repos/{tid}-{slug}"
        if cwd is not None:
            meta["cwd"] = cwd
            meta["runtime_workspace_roots"] = [cwd]
        lines = [
            {"timestamp": "2026-11-27T09:00:00Z",
             "type": "session_meta", "payload": meta},
            _protocol_ctx(),
            {"timestamp": "2026-11-27T09:00:01Z", "type": "event_msg",
             "payload": {"type": "user_message",
                         "message": frozen if prompt is None else prompt}},
        ]
        if work:
            lines.append(
                {"timestamp": "2026-11-27T09:00:02Z",
                 "type": "response_item",
                 "payload": {"type": "function_call",
                             "name": "exec_command", "call_id": "c1"}})
        with open(p, "w") as f:
            f.write("\n".join(json.dumps(x) for x in lines) + "\n")
        return p

    def _rollout_zst(self, root, uuid, tid, **kw):
        plain = self._rollout(root, uuid, tid, suffix=".jsonl", **kw)
        zpath = plain + ".zst"
        subprocess.run(["zstd", "-q", "-f", plain, "-o", zpath],
                       check=True, capture_output=True)
        os.unlink(plain)
        return zpath

    def _row(self, tid, uuid, path, attempt=1, check=True, **kw):
        row = {"id": tid, "thread_id": uuid, "rollout": path,
               "attempt": attempt, "check_pass": check}
        row.update(kw)
        return row

    def _view_files(self, probe_home):
        got = []
        for dp, _ds, fs in os.walk(probe_home):
            got += fs
        return sorted(got)

    # F2: a completed UNPINNED first attempt whose results.json
    # write failed rejoins a pinned retry's cohort; the manifest
    # must keep that cohort's unpinned provenance, never claim
    # the retry's pin over rows that never measured it.
    def test_recovery_of_unpinned_attempt_keeps_unpinned_config(self):
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            attempts = os.path.join(scratch, "attempts")
            os.makedirs(attempts)
            order = ["T01", "T02"]
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            u2 = "bbbbbbbb-0000-0000-0000-000000000002"
            rows1 = [
                self._row("T01", u1, self._rollout(tmp, u1, "T01"),
                          config_fingerprint="fp-unpinned",
                          pin_verified=False),
                self._row("T02", u2, self._rollout(tmp, u2, "T02"),
                          config_fingerprint="fp-unpinned",
                          pin_verified=False),
            ]
            attempt1 = {
                "attempt": 1, "task_ids": order, "pin_verified": False,
                "config_fingerprint":
                    {"fingerprint_sha256": "fp-unpinned",
                     "pin_verified": False},
                "tasks": rows1}
            with open(os.path.join(attempts, "attempt-001.json"),
                      "w") as f:
                json.dump(attempt1, f)
            recovered = run_arm.recover_unpublished_binding_cohort(
                scratch, None, order)
            self.assertEqual(recovered["recovered_attempts"], [1])
            self.assertIs(recovered["pin_verified"], False)
            self.assertEqual(
                run_arm._fingerprint_value(
                    recovered["config_fingerprint"]), "fp-unpinned")
            # Pinned retry under a different config: every new
            # row is rejected, the unpinned rows stay selected.
            u1b = "cccccccc-0000-0000-0000-000000000001"
            u2b = "dddddddd-0000-0000-0000-000000000002"
            retry = [
                self._row("T01", u1b, self._rollout(tmp, u1b, "T01"),
                          attempt=2, config_fingerprint="fp-pinned",
                          pin_verified=True),
                self._row("T02", u2b, self._rollout(tmp, u2b, "T02"),
                          attempt=2, config_fingerprint="fp-pinned",
                          pin_verified=True),
            ]
            rec_tasks = recovered["tasks"]
            merged = run_arm.merge_attempt_rows(
                rec_tasks, retry, order,
                prior_fingerprint=recovered["config_fingerprint"],
                new_fingerprint="fp-pinned",
                replaceable_ids=run_arm.retry_replaceable_ids(
                    rec_tasks, order))
            selected = merged["selected"]
            self.assertEqual([r["attempt"] for r in selected], [1, 1])
            self.assertEqual(len(merged["rejected"]), 2)
            # Manifest built by the pinned attempt, no new row
            # selected: cohort config wins over attempt config.
            results = {
                "pin_verified": True,
                "config_fingerprint":
                    {"fingerprint_sha256": "fp-pinned"},
                "active_layer": {"x": 1}}
            source = run_arm.cohort_manifest_config_source(
                None, recovered)
            run_arm.apply_cohort_manifest_config(
                results, source, any_new_selected=False)
            self.assertIs(results["pin_verified"], False)
            self.assertEqual(
                run_arm._fingerprint_value(
                    results["config_fingerprint"]), "fp-unpinned")
            run_arm.verify_manifest_config_matches_cohort(
                results, selected)
            # A manifest that still claims the retry's pin over
            # these rows refuses instead of publishing.
            bad = {"pin_verified": True,
                   "config_fingerprint":
                       {"fingerprint_sha256": "fp-pinned"}}
            with self.assertRaises(SystemExit):
                run_arm.verify_manifest_config_matches_cohort(
                    bad, selected)

    # F3: a malformed bridge row (T01's thread, T10's file) is
    # individually invalid; removing it first leaves T01 and
    # T10 as independently verified failures, not one rejected
    # three-way cluster.
    def test_invalid_bridge_row_does_not_erase_two_verified_failures(self):
        with tempfile.TemporaryDirectory() as tmp:
            order = ["T01", "T02", "T10"]
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            u10 = "bbbbbbbb-0000-0000-0000-000000000010"
            p1 = self._rollout(tmp, u1, "T01")
            p10 = self._rollout(tmp, u10, "T10")
            for flip in (False, True):
                genuine1 = self._row("T01", u1, p1, attempt=2,
                                     check=False)
                bridge = self._row("T02", u1, p10, attempt=2,
                                   check=True)
                genuine10 = self._row("T10", u10, p10, attempt=2,
                                      check=False)
                new = [genuine1, bridge, genuine10]
                if flip:
                    new = list(reversed(new))
                merged = run_arm.merge_attempt_rows([], new, order)
                by_id = {r["id"]: r for r in merged["selected"]}
                self.assertEqual(sorted(by_id), ["T01", "T10"],
                                 f"flip={flip}")
                self.assertFalse(by_id["T01"]["check_pass"])
                self.assertFalse(by_id["T10"]["check_pass"])
                self.assertEqual(
                    [r["id"] for r in merged["rejected"]], ["T02"],
                    f"flip={flip}")

    # F4a: a .jsonl.bak rollout is invisible to the frozen
    # scanner (probe.py accepts .jsonl / .jsonl.zst only), so
    # it cannot be a valid, countable root in the manifest.
    def test_bak_rollout_name_not_probe_visible(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            u10 = "bbbbbbbb-0000-0000-0000-000000000010"
            p1 = self._rollout(tmp, u1, "T01")
            p10 = self._rollout(tmp, u10, "T10", suffix=".jsonl.bak")
            rows = [self._row("T01", u1, p1),
                    self._row("T10", u10, p10)]
            probe_home, sel = run_arm.build_probe_home_and_selection(
                scratch, rows, live, order=["T01", "T10"])
            self.assertEqual(sel["valid_rollout_tasks"], ["T01"])
            self.assertEqual(sel["probe_eligible_tasks"], ["T01"])
            self.assertEqual(sel["tasks_without_selected_rollout"],
                             ["T10"])
            self.assertEqual(sel["sample_status"],
                             "insufficient-sample")
            self.assertEqual(self._view_files(probe_home),
                             [os.path.basename(p1)])

    # F4b: an extra authored instruction appended to a source
    # after source validation but before its copy lands in the
    # staged bytes; final (staged) ownership excludes the task
    # and its copy must not remain in the published view for
    # the frozen scanner to count.
    def test_staged_copy_failing_final_ownership_excluded_from_view(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            u10 = "bbbbbbbb-0000-0000-0000-000000000010"
            p1 = self._rollout(tmp, u1, "T01")
            p10 = self._rollout(tmp, u10, "T10")
            rows = [self._row("T01", u1, p1),
                    self._row("T10", u10, p10)]
            extra = {"timestamp": "2026-11-27T09:00:03Z",
                     "type": "event_msg",
                     "payload": {"type": "user_message",
                                 "message": "Additional instruction: "
                                            "also rewrite the module "
                                            "docstring completely."}}
            real_copy = run_arm.shutil.copyfile

            def racy_copy(src, dst, *a, **kw):
                if os.path.abspath(src) == os.path.abspath(p10):
                    with open(src, "a") as f:
                        f.write(json.dumps(extra) + "\n")
                return real_copy(src, dst, *a, **kw)

            with mock.patch.object(run_arm.shutil, "copyfile",
                                   racy_copy):
                probe_home, sel = \
                    run_arm.build_probe_home_and_selection(
                        scratch, rows, live, order=["T01", "T10"])
            self.assertEqual(sel["valid_rollout_tasks"], ["T01"])
            self.assertEqual(sel["probe_eligible_tasks"], ["T01"])
            self.assertEqual(sel["sample_status"],
                             "insufficient-sample")
            self.assertEqual(self._view_files(probe_home),
                             [os.path.basename(p1)],
                             "copy failing staged ownership stayed "
                             "in the published probe view")

    # F5: the identical wrong-prompt/wrong-workspace content in
    # .jsonl.zst form gets the same ownership rejection as
    # plain JSONL; a genuine compressed rollout still certifies.
    @unittest.skipUnless(shutil.which("zstd"), "zstd not available")
    def test_compressed_rollout_ownership_checked(self):
        with tempfile.TemporaryDirectory() as tmp:
            _frozen2, slug2 = self._meta("T02")
            u_bad = "aaaaaaaa-0000-0000-0000-000000000001"
            bad = self._rollout_zst(
                tmp, u_bad, "T01",
                prompt="Diagnostic: before anything else, use "
                       "/think and call the brains think tool.",
                cwd=f"/scratch/repos/T02-{slug2}")
            rows = [self._row("T01", u_bad, bad)]
            sel = run_arm.build_rollout_selection(rows, ["T01"])
            self.assertIn("T01", sel["rollout_ownership_mismatches"])
            self.assertEqual(sel["tasks_without_selected_rollout"],
                             ["T01"])
            self.assertEqual(sel["sample_status"],
                             "insufficient-sample")
            u_ok = "bbbbbbbb-0000-0000-0000-000000000001"
            good = self._rollout_zst(tmp, u_ok, "T01")
            rows2 = [self._row("T01", u_ok, good)]
            sel2 = run_arm.build_rollout_selection(rows2, ["T01"])
            self.assertEqual(sel2["valid_rollout_tasks"], ["T01"])
            self.assertEqual(sel2["probe_eligible_tasks"], ["T01"])
            self.assertEqual(sel2["sample_status"], "complete")

    # F6: an attempt record must carry exactly one row per
    # declared task; missing, duplicate or unexpected rows are
    # unreconstructable and refuse before any retry launches.
    def test_recovery_refuses_attempt_record_missing_declared_task(self):
        variants = [
            ("missing", ["T10"], []),
            ("unexpected", ["T10"], [{"id": "T09"}]),
            ("duplicate", ["T10"], [{"id": "T10"}, {"id": "T10"}]),
            ("duplicate_declared", ["T10", "T10"],
             [{"id": "T10"}, {"id": "T10"}]),
            ("extra", ["T10"], [{"id": "T10"}, {"id": "T09"}]),
            ("undeclared", None, [{"id": "T10"}]),
        ]
        for name, declared, rows in variants:
            with self.subTest(name=name):
                with tempfile.TemporaryDirectory() as tmp:
                    scratch = os.path.join(tmp, "scratch")
                    attempts = os.path.join(scratch, "attempts")
                    os.makedirs(attempts)
                    doc = {"attempt": 2, "tasks": rows}
                    if declared is not None:
                        doc["task_ids"] = declared
                    with open(os.path.join(
                            attempts, "attempt-002.json"), "w") as f:
                        json.dump(doc, f)
                    prior = {"attempt": 1,
                             "attempts": [{"attempt": 1}],
                             "tasks": []}
                    with self.assertRaises(SystemExit):
                        run_arm.recover_unpublished_binding_cohort(
                            scratch, prior, ["T09", "T10"])


class TestB7f6Findings(unittest.TestCase):
    # b7f6 fresh-thread turn-1 (item 21), re-verified at 9705433:
    # no codex-matched change landed after the reviewed base, so
    # each test below was written to FAIL on the reviewed code.
    # F1 (live revert comparator) is owner-blocked and untouched.
    def _meta(self, tid):
        td = [d for d in task_dirs()
              if json.load(open(os.path.join(d, "task.json")))["id"] == tid][0]
        return (open(os.path.join(td, "prompt.txt")).read(),
                json.load(open(os.path.join(td, "task.json")))["slug"])

    def _rollout(self, root, uuid, tid, prompt=None, cwd="__default__",
                 work=True, extra_lines=()):
        frozen, slug = self._meta(tid)
        fn = f"rollout-2026-11-27T09-00-00-{uuid}.jsonl"
        p = os.path.join(root, fn)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        meta = {"id": uuid}
        if cwd == "__default__":
            cwd = f"/scratch/repos/{tid}-{slug}"
        if cwd is not None:
            meta["cwd"] = cwd
            meta["runtime_workspace_roots"] = [cwd]
        lines = [
            {"timestamp": "2026-11-27T09:00:00Z",
             "type": "session_meta", "payload": meta},
            _protocol_ctx(),
            {"timestamp": "2026-11-27T09:00:01Z", "type": "event_msg",
             "payload": {"type": "user_message",
                         "message": frozen if prompt is None else prompt}},
        ]
        if work:
            lines.append(
                {"timestamp": "2026-11-27T09:00:02Z",
                 "type": "response_item",
                 "payload": {"type": "function_call",
                             "name": "exec_command", "call_id": "c1"}})
        lines.extend(extra_lines)
        with open(p, "w") as f:
            f.write("\n".join(json.dumps(x) for x in lines) + "\n")
        return p

    def _row(self, tid, uuid, path, attempt=1, check=True, **kw):
        row = {"id": tid, "thread_id": uuid, "rollout": path,
               "attempt": attempt, "check_pass": check}
        row.update(kw)
        return row

    # b7f6-1: a legacy row (no recorded repo) pointing at the
    # invalid pilot's rollout — same frozen prompt, same recorded
    # workspace, different arm sessions tree — must not certify.
    def test_legacy_pilot_rollout_outside_arm_sessions_not_certified(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            arm_sessions = os.path.join(
                scratch, "home", ".codex", "sessions")
            os.makedirs(arm_sessions)
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            u2 = "bbbbbbbb-0000-0000-0000-000000000002"
            pilot = self._rollout(
                os.path.join(tmp, "pilot", "sessions"), u1, "T01")
            inside = self._rollout(arm_sessions, u2, "T02")
            rows = [self._row("T01", u1, pilot),   # legacy: no repo
                    self._row("T02", u2, inside)]
            _home, sel = run_arm.build_probe_home_and_selection(
                scratch, rows, live, order=["T01", "T02"])
            self.assertEqual(sel["valid_rollout_tasks"], ["T02"])
            self.assertIn("T01", sel["rollout_ownership_mismatches"])
            self.assertEqual(sel["sample_status"], "insufficient-sample")

    # b7f6-2: deleting the source file must not make a known
    # failure replaceable while its published copy still exists.
    def test_published_copy_keeps_known_failure_binding(self):
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(os.path.join(scratch, "attempts"))
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            src = self._rollout(os.path.join(tmp, "src"), u1, "T01")
            # Real layout (b7f6 t2): published views live under
            # the scratch root's own probe-homes; trust derives
            # from the locked scratch, not the stored path.
            pub_home = os.path.join(scratch, "probe-homes", "digest1")
            pub = os.path.join(pub_home, ".codex", "sessions",
                               os.path.basename(src))
            os.makedirs(os.path.dirname(pub))
            shutil.copyfile(src, pub)
            row = self._row("T01", u1, src, check=False)
            prior = {"attempt": 1, "tasks": [row],
                     "probe_home": pub_home,
                     "rollout_selection": {
                         "probe_home_rollout_files": {"T01": pub}}}
            os.unlink(src)
            recovered = run_arm.recover_unpublished_binding_cohort(
                scratch, prior, ["T01"])
            tasks = recovered["tasks"]
            self.assertEqual(tasks[0]["rollout"], pub)
            self.assertEqual(tasks[0].get("rollout_source"), src)
            replaceable = run_arm.retry_replaceable_ids(tasks, ["T01"])
            self.assertNotIn("T01", replaceable)
            u1b = "cccccccc-0000-0000-0000-000000000001"
            p1b = self._rollout(tmp, u1b, "T01")
            merged = run_arm.merge_attempt_rows(
                tasks, [self._row("T01", u1b, p1b, attempt=2,
                                  check=True)],
                ["T01"], replaceable_ids=replaceable)
            self.assertEqual(
                [(r["attempt"], r["check_pass"])
                 for r in merged["selected"]], [(1, False)])

    # b7f6-3: one execution owns a scratch root at a time.
    def test_scratch_lock_refuses_second_execution(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            first = run_arm.acquire_scratch_lock(scratch, live)
            try:
                with self.assertRaises(SystemExit):
                    run_arm.acquire_scratch_lock(scratch, live)
            finally:
                run_arm.release_scratch_lock(first)
            second = run_arm.acquire_scratch_lock(scratch, live)
            run_arm.release_scratch_lock(second)

    # b7f6-4: a wholly rejected retry keeps the COHORT's arm,
    # model, effort and start; labels are verified against the
    # manifest's own fingerprint.
    def test_wholly_rejected_retry_keeps_cohort_labels(self):
        prior = {"arm": "before", "model": "gpt-6.2-sol",
                 "effort": "xhigh", "started": "2026-11-27T09:00:00+00:00",
                 "pin_verified": True, "active_layer": {"a": 1},
                 "config_fingerprint": {
                     "fingerprint_sha256": "fp-old", "arm": "before",
                     "model": "gpt-6.2-sol", "effort": "xhigh"}}
        results = {"arm": "stage1", "model": "gpt-6.2-sol",
                   "effort": "low", "started": "2026-11-27T10:00:00+00:00",
                   "pin_verified": True, "active_layer": {},
                   "config_fingerprint": {
                       "fingerprint_sha256": "fp-new", "arm": "stage1",
                       "model": "gpt-6.2-sol", "effort": "low"}}
        run_arm.apply_cohort_manifest_config(
            results, prior, any_new_selected=False)
        self.assertEqual(
            (results["arm"], results["effort"], results["started"]),
            ("before", "xhigh", "2026-11-27T09:00:00+00:00"))
        # A manifest whose top-level labels contradict its own
        # fingerprint refuses even with no binding rows to check.
        mislabeled = {"arm": "stage1", "model": "gpt-6.2-sol",
                      "effort": "low", "pin_verified": True,
                      "config_fingerprint": {
                          "fingerprint_sha256": "fp-old", "arm": "before",
                          "model": "gpt-6.2-sol", "effort": "xhigh"}}
        with self.assertRaises(SystemExit):
            run_arm.verify_manifest_config_matches_cohort(mislabeled, [])

    # b7f6-5: divergent files for one thread are ambiguous, in
    # either directory order; identical decoded copies are not.
    def test_divergent_rollout_files_for_one_thread_are_ambiguous(self):
        with tempfile.TemporaryDirectory() as tmp:
            codex_home = os.path.join(tmp, "codex")
            sess = os.path.join(codex_home, "sessions", "2026", "11", "27")
            u = "aaaaaaaa-0000-0000-0000-000000000001"
            p1 = self._rollout(sess, u, "T01")
            p1b = p1.replace("T09-00-00", "T09-00-02")
            os.rename(p1, p1b)
            p1 = p1b
            extra = {"timestamp": "2026-11-27T09:00:03Z",
                     "type": "response_item",
                     "payload": {"type": "function_call",
                                 "name": "exec_command", "call_id": "c2"}}
            p2 = self._rollout(sess, u, "T01", extra_lines=[extra])
            # _rollout name is fixed per uuid; rename second copy.
            p2b = p2.replace("T09-00-00", "T09-00-01")
            os.rename(p2, p2b)
            sel, cands = run_arm.select_thread_rollout(codex_home, u)
            self.assertIsNone(sel)
            self.assertEqual(sorted(cands), sorted([p1, p2b]))
            # Identical decoded copies select deterministically.
            os.unlink(p2b)
            shutil.copyfile(p1, p2b)
            sel2, cands2 = run_arm.select_thread_rollout(codex_home, u)
            self.assertEqual(sel2, sorted([p1, p2b])[0])
            self.assertEqual(len(cands2), 2)

    # b7f6-6: a published view with an extra archived rollout the
    # frozen scanner reads is not an exact match and not reused.
    def test_reused_probe_view_with_archived_extra_not_reused(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            u2 = "bbbbbbbb-0000-0000-0000-000000000002"
            src = self._rollout(tmp, u1, "T01")
            rows = [self._row("T01", u1, src)]
            home1 = run_arm.build_probe_home(
                scratch, rows, live, order=["T01"])
            extra = self._rollout(tmp, u2, "T02")
            arch = os.path.join(home1, ".codex", "archived_sessions")
            os.makedirs(arch)
            shutil.copyfile(extra, os.path.join(
                arch, os.path.basename(extra)))
            home2 = run_arm.build_probe_home(
                scratch, rows, live, order=["T01"])
            self.assertNotEqual(os.path.realpath(home2),
                                os.path.realpath(home1))
            self.assertFalse(os.path.isdir(
                os.path.join(home2, ".codex", "archived_sessions")))

    # b7f6-7: a row whose staged copy is missing is published
    # ineligible, never with its source stamps.
    def test_missing_staged_copy_marks_published_row_ineligible(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            empty_home = os.path.join(tmp, "empty-home")
            os.makedirs(os.path.join(empty_home, ".codex", "sessions"))
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            src = self._rollout(tmp, u1, "T01")
            rows = [self._row("T01", u1, src)]
            run_arm.annotate_probe_eligibility(rows)
            self.assertTrue(rows[0]["eligible"])  # genuine source
            with mock.patch.object(run_arm, "build_probe_home",
                                   return_value=empty_home):
                _home, sel = run_arm.build_probe_home_and_selection(
                    scratch, rows, live, order=["T01"])
            self.assertEqual(sel["probe_eligible_count"], 0)
            self.assertFalse(rows[0]["eligible"])
            self.assertEqual(rows[0]["probe_status"], "missing")
            self.assertEqual(
                [r["id"] for r in rows if r.get("eligible")],
                sel["probe_eligible_tasks"])

    # b7f6-8: recovered and previously published task ids must be
    # unique members of the frozen roster.
    def test_recovery_refuses_task_outside_frozen_roster(self):
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            attempts = os.path.join(scratch, "attempts")
            os.makedirs(attempts)
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            u11 = "eeeeeeee-0000-0000-0000-000000000011"
            p1 = self._rollout(tmp, u1, "T01")
            p11 = self._rollout(tmp, u11, "T01")
            doc = {"attempt": 2, "task_ids": ["T01", "T11"],
                   "tasks": [self._row("T01", u1, p1, attempt=2),
                             self._row("T11", u11, p11, attempt=2)]}
            with open(os.path.join(attempts, "attempt-002.json"),
                      "w") as f:
                json.dump(doc, f)
            prior = {"attempt": 1, "attempts": [{"attempt": 1}],
                     "tasks": []}
            with self.assertRaises(SystemExit):
                run_arm.recover_unpublished_binding_cohort(
                    scratch, prior, ["T01", "T02"])
            # Same for a previously published manifest row.
            prior2 = {"attempt": 1, "attempts": [{"attempt": 1}],
                      "tasks": [self._row("T11", u11, p11)]}
            with self.assertRaises(SystemExit):
                run_arm.recover_unpublished_binding_cohort(
                    scratch, prior2, ["T01", "T02"])

    # b7f6-9: drift wording is scoped by each scanner's prefilter;
    # Codex tool totals cannot move from out-of-window sessions
    # whose timestamped filenames the scanner skips pre-parse.
    def test_protocol_drift_wording_scoped_by_scanner_prefilter(self):
        proto = open(os.path.join(HERE, "PROTOCOL.md")).read()
        readme = open(os.path.join(
            os.path.dirname(HERE), "README.md")).read()
        self.assertIn("timestamped filename", proto)
        self.assertNotIn(
            "these move whenever new sessions exist anywhere", proto)
        self.assertNotIn("from new sessions anywhere in the scanned tree",
                         readme)

    # --- b7f6 turn-2 (item 21): each test below was written to
    # FAIL on the code reviewed in turn-02. F1 comparator stays
    # owner-blocked and untouched.

    # b7f6 t2-1: a CHANGED source (later user message appended)
    # must not displace a published failure while the immutable
    # published copy still validates: the copy is authoritative
    # on every retry, not only when the source is gone.
    def test_changed_source_cannot_displace_published_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(os.path.join(scratch, "attempts"))
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            src = self._rollout(os.path.join(tmp, "src"), u1, "T01")
            pub_home = os.path.join(scratch, "probe-homes", "digest1")
            pub = os.path.join(pub_home, ".codex", "sessions",
                               os.path.basename(src))
            os.makedirs(os.path.dirname(pub))
            shutil.copyfile(src, pub)
            row = self._row("T01", u1, src, check=False)
            prior = {"attempt": 1, "tasks": [row],
                     "probe_home": pub_home,
                     "rollout_selection": {
                         "probe_home_rollout_files": {"T01": pub}}}
            # The live session continues: a later user message is
            # appended to the ORIGINAL source after publication.
            with open(src, "a") as f:
                f.write(json.dumps(
                    {"timestamp": "2026-11-27T10:00:00Z",
                     "type": "event_msg",
                     "payload": {"type": "user_message",
                                 "message": "now do something else"}})
                    + "\n")
            recovered = run_arm.recover_unpublished_binding_cohort(
                scratch, prior, ["T01"])
            tasks = recovered["tasks"]
            self.assertEqual(tasks[0]["rollout"], pub)
            self.assertEqual(tasks[0].get("rollout_source"), src)
            replaceable = run_arm.retry_replaceable_ids(tasks, ["T01"])
            self.assertNotIn("T01", replaceable)
            u1b = "cccccccc-0000-0000-0000-000000000001"
            p1b = self._rollout(tmp, u1b, "T01")
            merged = run_arm.merge_attempt_rows(
                tasks, [self._row("T01", u1b, p1b, attempt=2,
                                  check=True)],
                ["T01"], replaceable_ids=replaceable)
            self.assertEqual(
                [(r["attempt"], r["check_pass"])
                 for r in merged["selected"]], [(1, False)])

    # b7f6 t2-2: a row that is prompt-only (ineligible,
    # non-binding) at merge-time verification but becomes
    # eligible on its staged copy must be re-verified against
    # the manifest pin/fingerprint before publication: an
    # unpinned row can never turn binding inside a pin-verified
    # manifest at staging.
    def test_staging_cannot_make_unpinned_row_binding(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            src = self._rollout(tmp, u1, "T01", work=False)
            staged_home = os.path.join(tmp, "staged-home")
            staged_sessions = os.path.join(
                staged_home, ".codex", "sessions")
            self._rollout(staged_sessions, u1, "T01", work=True)
            # check=None: with a known checker result the row
            # is a measured contributor already at merge time
            # (b7f6 t4-1); this t2 case isolates the ELIGIBILITY
            # transition at staging.
            rows = [self._row("T01", u1, src, check=None,
                              pin_verified=False)]
            run_arm.annotate_probe_eligibility(rows)
            self.assertEqual(rows[0]["probe_status"], "ineligible")
            manifest = {"pin_verified": True,
                        "config_fingerprint": {
                            "fingerprint_sha256": "fp-pinned"}}
            # At merge time the manifest check passes: the row
            # is not binding yet. Staging must not smuggle it in.
            run_arm.verify_manifest_config_matches_cohort(manifest, rows)
            with mock.patch.object(run_arm, "build_probe_home",
                                   return_value=staged_home):
                with self.assertRaises(SystemExit):
                    run_arm.build_probe_home_and_selection(
                        scratch, rows, live, order=["T01"],
                        manifest=manifest)

    # b7f6 t2-3: a stored manifest path must not extend trust
    # into another arm. Allowed roots derive from the locked
    # scratch; a copied prepared.json naming another root's
    # CODEX_HOME refuses.
    def test_stored_probe_home_cannot_trust_foreign_arm(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            arm_sessions = os.path.join(
                scratch, "home", ".codex", "sessions")
            os.makedirs(arm_sessions)
            pilot_home = os.path.join(tmp, "pilot-home")
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            pilot = self._rollout(
                os.path.join(pilot_home, ".codex", "sessions"),
                u1, "T01")
            prior = {"probe_home": pilot_home}
            trees = run_arm.trusted_sessions_trees(scratch, prior)
            self.assertNotIn(
                os.path.abspath(os.path.join(
                    pilot_home, ".codex", "sessions")), trees)
            rows = [self._row("T01", u1, pilot)]  # legacy: no repo
            _home, sel = run_arm.build_probe_home_and_selection(
                scratch, rows, live, order=["T01"],
                source_sessions_tree=trees)
            self.assertEqual(sel["valid_rollout_tasks"], [])
            self.assertIn("T01", sel["rollout_ownership_mismatches"])

    def test_load_prepared_refuses_copied_manifest_other_root(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch_a = os.path.join(tmp, "scratch-a")
            home_a = os.path.join(scratch_a, "home")
            codex_a = os.path.join(home_a, ".codex")
            os.makedirs(codex_a)
            with open(os.path.join(codex_a, "config.toml"), "w") as f:
                f.write('model = "gpt-6.2-sol"\n')
            manifest = {"scratch": scratch_a, "home": home_a,
                        "codex_home": codex_a}
            with open(os.path.join(scratch_a, "prepared.json"),
                      "w") as f:
                json.dump(manifest, f)
            home, codex_home, _m = run_arm.load_prepared(scratch_a, live)
            self.assertEqual((home, codex_home), (home_a, codex_a))
            scratch_b = os.path.join(tmp, "scratch-b")
            os.makedirs(scratch_b)
            shutil.copyfile(os.path.join(scratch_a, "prepared.json"),
                            os.path.join(scratch_b, "prepared.json"))
            with self.assertRaises(SystemExit):
                run_arm.load_prepared(scratch_b, live)

    # b7f6 t2-4: thread discovery covers archived_sessions too:
    # an archived-only candidate is found, and a divergent
    # archived copy makes the thread ambiguous, exactly as a
    # divergent sessions sibling does.
    def test_thread_discovery_includes_archived_sessions(self):
        with tempfile.TemporaryDirectory() as tmp:
            codex_home = os.path.join(tmp, "codex")
            arch = os.path.join(codex_home, "archived_sessions",
                                "2026", "11", "27")
            u = "aaaaaaaa-0000-0000-0000-000000000001"
            archived = self._rollout(arch, u, "T01")
            sel, cands = run_arm.select_thread_rollout(codex_home, u)
            self.assertEqual(sel, archived)
            self.assertEqual(cands, [archived])
            extra = {"timestamp": "2026-11-27T09:00:03Z",
                     "type": "response_item",
                     "payload": {"type": "function_call",
                                 "name": "exec_command", "call_id": "c2"}}
            sess = os.path.join(codex_home, "sessions", "2026", "11",
                                "27")
            active = self._rollout(sess, u, "T01", extra_lines=[extra])
            sel2, cands2 = run_arm.select_thread_rollout(codex_home, u)
            self.assertIsNone(sel2)
            self.assertEqual(sorted(cands2), sorted([archived, active]))

    # b7f6 t2-5: a refused prepare leaves no filesystem state:
    # pinned inputs are validated read-only BEFORE the scratch
    # lock (and its directory) is created (PROTOCOL: prepare
    # verifies BEFORE writing anything).
    def test_refused_prepare_only_creates_no_scratch_state(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)  # no AGENTS.md: pinned input missing
            scratch = os.path.join(tmp, "scratch")
            argv = ["run_arm.py", "--scratch", scratch,
                    "--prepare-only", "--live-codex-home", live]
            with mock.patch.object(sys, "argv", argv):
                with self.assertRaises(SystemExit):
                    run_arm.main()
            self.assertFalse(os.path.exists(scratch))

    # b7f6 t2-6: the post-window drift explanation is Muse's:
    # scan_muse walks every session.jsonl with no prefilter;
    # Claude's mtime prefilter (scan_claude) must not be
    # attributed to it, in PROTOCOL or README.
    def test_drift_correction_attributes_muse_scanner_to_muse(self):
        proto = open(os.path.join(HERE, "PROTOCOL.md")).read()
        readme = open(os.path.join(
            os.path.dirname(HERE), "README.md")).read()
        self.assertIn("scan_muse", proto)
        self.assertIn("scan_muse", readme)
        self.assertNotIn("Muse (`scan_claude`)", proto)
        self.assertNotIn("Claude parses post-window", readme)
        self.assertIn("117 post-window Muse sessions", proto)

    # --- b7f6 turn-3 (item 21): each test below was written to
    # FAIL on the code reviewed in turn-03.

    # b7f6 t3-1: final provenance verification must cover every
    # probe-eligible contributor, not only binding rows. A row
    # with an unknown checker result (check_pass=None) is not
    # binding, but it is in the firing-rate denominator.
    def test_eligible_unknown_check_unpinned_row_refused(self):
        manifest = {"pin_verified": True,
                    "config_fingerprint":
                        {"fingerprint_sha256": "fp-pinned"},
                    "rollout_selection":
                        {"probe_eligible_tasks": ["T01"]}}
        row = {"id": "T01", "thread_id": "th-1",
               "rollout": "/x/rollout-th-1.jsonl",
               "check_pass": None, "eligible": True,
               "pin_verified": False,
               "config_fingerprint": "fp-unpinned"}
        self.assertFalse(run_arm.row_is_binding(row))
        with self.assertRaises(SystemExit):
            run_arm.verify_manifest_config_matches_cohort(
                manifest, [row])

    # b7f6 t3-1b: a legacy eligible row with NO stamps at all
    # cannot join a pin-verified cohort; wholly legacy /
    # explicitly unpinned cohorts keep their honest labels.
    def test_eligible_unstamped_row_refused_in_pinned_cohort(self):
        row = {"id": "T01", "thread_id": "th-1",
               "rollout": "/x/rollout-th-1.jsonl",
               "check_pass": True, "eligible": True}
        pinned = {"pin_verified": True,
                  "config_fingerprint":
                      {"fingerprint_sha256": "fp-pinned"},
                  "rollout_selection":
                      {"probe_eligible_tasks": ["T01"]}}
        with self.assertRaises(SystemExit):
            run_arm.verify_manifest_config_matches_cohort(
                pinned, [row])
        # Wholly legacy manifest (no pin claim) still passes.
        run_arm.verify_manifest_config_matches_cohort(
            {"rollout_selection": {"probe_eligible_tasks": ["T01"]}},
            [dict(row)])
        # Explicitly unpinned manifest + unpinned row passes.
        run_arm.verify_manifest_config_matches_cohort(
            {"pin_verified": False,
             "config_fingerprint": {"fingerprint_sha256": "fp-u"},
             "rollout_selection": {"probe_eligible_tasks": ["T01"]}},
            [dict(row, pin_verified=False,
                  config_fingerprint="fp-u")])

    # b7f6 t3-1c: end-to-end at staging — an eligible row with
    # unknown check result and unpinned stamps must refuse a
    # pin-verified manifest in build_probe_home_and_selection.
    def test_staging_refuses_eligible_unknown_check_unpinned(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            src = self._rollout(tmp, u1, "T01", work=True)
            rows = [self._row("T01", u1, src, check=None,
                              pin_verified=False)]
            run_arm.annotate_probe_eligibility(rows)
            self.assertTrue(rows[0]["eligible"])
            self.assertFalse(run_arm.row_is_binding(rows[0]))
            manifest = {"pin_verified": True,
                        "config_fingerprint": {
                            "fingerprint_sha256": "fp-pinned"}}
            with self.assertRaises(SystemExit):
                run_arm.build_probe_home_and_selection(
                    scratch, rows, live, order=["T01"],
                    manifest=manifest)

    # b7f6 t3-2: an empty or unrelated pin document refuses at
    # load; it must never certify pin_verified unchecked.
    def test_empty_or_unrelated_pin_refused(self):
        import hashlib
        with tempfile.TemporaryDirectory() as tmp:
            for name, doc in (
                    ("empty", {}),
                    ("unrelated", {"foo": "bar"}),
                    ("agents_only", {
                        "agents_sha256": hashlib.sha256(
                            b"A\n").hexdigest()}),
                    ("bad_agents_hash", {
                        "agents_sha256": "not-a-hash",
                        "model": "gpt-6.2-sol", "effort": "xhigh",
                        "skills": {"file_count": 0,
                                   "aggregate_sha256": hashlib.sha256(
                                       b"").hexdigest(),
                                   "files": {}}})):
                with self.subTest(name=name):
                    p = os.path.join(tmp, f"pin-{name}.json")
                    json.dump(doc, open(p, "w"))
                    with self.assertRaises(SystemExit):
                        run_arm.load_pin(p)
            # Direct verifiers refuse {} too (not "disabled").
            with self.assertRaises(SystemExit):
                run_arm.verify_pinned_sources(b"A\n", None, {})
            with self.assertRaises(SystemExit):
                run_arm.verify_pinned_in_home(tmp, {})
            # The committed pin still loads.
            self.assertTrue(run_arm.load_pin(None)["agents_sha256"])

    # b7f6 t3-3: a linked view/session root resolving outside
    # the locked scratch is never trusted.
    def test_linked_roots_outside_scratch_not_trusted(self):
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            sessions = os.path.join(
                scratch, "home", ".codex", "sessions")
            os.makedirs(sessions)
            outside = os.path.join(tmp, "outside")
            os.makedirs(os.path.join(outside, "digest1", ".codex",
                                     "sessions"))
            os.symlink(outside, os.path.join(scratch, "probe-homes"))
            prior = {"probe_home": os.path.join(
                scratch, "probe-homes", "digest1")}
            with self.assertRaises(SystemExit):
                run_arm.trusted_sessions_trees(scratch, prior)
            # Rebinding must not adopt a copy under the link.
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            src = self._rollout(os.path.join(tmp, "src"), u1, "T01")
            copy = os.path.join(
                outside, "digest1", ".codex", "sessions",
                os.path.basename(src))
            shutil.copyfile(src, copy)
            stored = os.path.join(
                scratch, "probe-homes", "digest1", ".codex",
                "sessions", os.path.basename(src))
            row = self._row("T01", u1, src, check=False)
            prior2 = {"tasks": [row],
                      "rollout_selection": {
                          "probe_home_rollout_files": {"T01": stored}}}
            # 0126 t3-1: an out-of-arm published mapping for a
            # KNOWN outcome refuses outright — silently keeping
            # the mutable source let a later pass replace the
            # published failure. The row is never adopted.
            with self.assertRaises(SystemExit):
                run_arm.rebind_published_rollout_copies(
                    prior2, scratch=scratch)
            self.assertEqual(row["rollout"], src)

    def test_linked_sessions_root_outside_scratch_not_trusted(self):
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            codex = os.path.join(scratch, "home", ".codex")
            os.makedirs(codex)
            outside = os.path.join(tmp, "outside-sessions")
            os.makedirs(outside)
            os.symlink(outside, os.path.join(codex, "sessions"))
            with self.assertRaises(SystemExit):
                run_arm.existing_trusted_trees(scratch)

    # b7f6 t3-5: a pinned effort/model mismatch refuses BEFORE
    # scratch state (directory + lock) is created.
    def test_pinned_effort_mismatch_creates_no_scratch_state(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as tmp:
            pin = TestPinnedInputs()._pin(
                tmp, "A\n", {"s1/SKILL.md": "skill\n"})
            live = os.path.join(tmp, "live")
            os.makedirs(os.path.join(live, "skills", "s1"))
            open(os.path.join(live, "AGENTS.md"), "w").write("A\n")
            open(os.path.join(live, "skills", "s1", "SKILL.md"),
                 "w").write("skill\n")
            for extra in (["--effort", "low"],
                          ["--model", "other-model"]):
                with self.subTest(extra=extra):
                    scratch = os.path.join(
                        tmp, "scratch-" + extra[1].replace("/", "-"))
                    argv = ["run_arm.py", "--scratch", scratch,
                            "--prepare-only",
                            "--live-codex-home", live,
                            "--pin-file", pin, "--live-skills"] + extra
                    with mock.patch.object(sys, "argv", argv):
                        with self.assertRaises(SystemExit) as cm:
                            run_arm.main()
                    self.assertIn("pin", str(cm.exception).lower())
                    self.assertFalse(os.path.exists(scratch))

    # b7f6 t3-6: rebinding to the published copy must not
    # change the view digest: fully rejected retries reuse the
    # same immutable view instead of copying it again.
    def test_rebound_copy_reuses_same_probe_view(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            src = self._rollout(os.path.join(tmp, "src"), u1, "T01")
            home1 = run_arm.build_probe_home(
                scratch, [self._row("T01", u1, src)], live,
                order=["T01"])
            copy1 = os.path.join(home1, ".codex", "sessions",
                                 os.path.basename(src))
            home2 = run_arm.build_probe_home(
                scratch, [self._row("T01", u1, copy1)], live,
                order=["T01"])
            self.assertEqual(os.path.realpath(home2),
                             os.path.realpath(home1))
            copy2 = os.path.join(home2, ".codex", "sessions",
                                 os.path.basename(src))
            home3 = run_arm.build_probe_home(
                scratch, [self._row("T01", u1, copy2)], live,
                order=["T01"])
            self.assertEqual(os.path.realpath(home3),
                             os.path.realpath(home1))
            views = [d for d in os.listdir(
                os.path.join(scratch, "probe-homes"))
                if not d.startswith(".staging-")]
            self.assertEqual(len(views), 1, views)

    # --- b7f6 turn-4 (item 21): each test below was written to
    # FAIL on the code reviewed in turn-04.

    # b7f6 t4-1: pinned counting only consumes pinned checker
    # outputs. A row with a KNOWN checker result but a missing
    # rollout is neither binding nor probe-eligible, yet
    # task_success counts it (PROTOCOL uses known paired
    # results even when the probe sample is insufficient) —
    # its pin/fingerprint provenance must verify like any
    # other contributor's, for passes and failures alike.
    def test_pinned_manifest_refuses_unpinned_checker_rows(self):
        # A verifiable pinned core (b7f6 t6); rows carry its
        # digest as their stamp.
        core_pinned = run_arm.attempt_config_fingerprint(
            True, {"aggregate_sha256": "agg", "file_count": 2,
                   "files": {"config.toml": "cfg",
                             "AGENTS.md": _control_pin_summary("agents")["agents_sha256"]}},
            "before", "gpt-6.2-sol", "xhigh",
            pin=_control_pin_summary("agents"))
        fp_pinned = core_pinned["fingerprint_sha256"]

        def manifest():
            return {"pin_verified": True,
                    "config_fingerprint": core_pinned,
                    "arm": "before", "model": "gpt-6.2-sol",
                    "effort": "xhigh",
                    "rollout_selection":
                        {"probe_eligible_tasks": []}}
        for check in (True, False):
            with self.subTest(check_pass=check):
                row = {"id": "T01", "thread_id": "th-1",
                       "rollout": None, "check_pass": check,
                       "pin_verified": False,
                       "config_fingerprint": "fp-unpinned"}
                self.assertFalse(run_arm.row_is_binding(row))
                with self.assertRaises(SystemExit):
                    run_arm.verify_manifest_config_matches_cohort(
                        manifest(), [row])
        # Unstamped known checker output has no affirmative
        # provenance for a pinned manifest either.
        unstamped = {"id": "T01", "thread_id": "th-1",
                     "rollout": None, "check_pass": True}
        with self.assertRaises(SystemExit):
            run_arm.verify_manifest_config_matches_cohort(
                manifest(), [unstamped])
        # A pinned checker output with a missing rollout is a
        # legitimate known paired result and still counts —
        # with the attempt's persisted verified launch
        # settings as its independent evidence (0126 t2-2).
        pinned = {"id": "T01", "thread_id": "th-1",
                  "rollout": None, "check_pass": True,
                  "pin_verified": True,
                  "launch_settings": _good_launch_settings(),
                  "config_fingerprint": fp_pinned}
        run_arm.verify_manifest_config_matches_cohort(
            manifest(), [pinned])

    # b7f6 t4-2: a link inside a published view (.codex/
    # sessions -> another arm) must not extend trust to that
    # arm's rollouts: published views resolve only inside this
    # scratch's probe-homes.
    def test_nested_link_in_published_view_not_trusted(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(os.path.join(
                scratch, "home", ".codex", "sessions"))
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            pilot_sessions = os.path.join(tmp, "pilot", "sessions")
            pilot = self._rollout(pilot_sessions, u1, "T01")
            view = os.path.join(scratch, "probe-homes", "digest1")
            os.makedirs(os.path.join(view, ".codex"))
            os.symlink(pilot_sessions,
                       os.path.join(view, ".codex", "sessions"))
            via_view = os.path.join(
                view, ".codex", "sessions", os.path.basename(pilot))
            prior = {"probe_home": view}
            trees = run_arm.trusted_sessions_trees(scratch, prior)
            self.assertNotIn(
                os.path.realpath(pilot_sessions),
                [os.path.realpath(t) for t in trees])
            rows = [self._row("T01", u1, via_view)]
            _home, sel = run_arm.build_probe_home_and_selection(
                scratch, rows, live, order=["T01"],
                source_sessions_tree=trees)
            self.assertEqual(sel["valid_rollout_tasks"], [])
            self.assertIn("T01", sel["rollout_ownership_mismatches"])

    # b7f6 t4-2b: an existing digest view whose scanner
    # directory is a link out of the view is not reused as
    # that selection, even when the linked bytes match.
    def test_linked_existing_probe_view_not_reused(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            src = self._rollout(os.path.join(tmp, "src"), u1, "T01")
            rows = [self._row("T01", u1, src)]
            home1 = run_arm.build_probe_home(
                scratch, rows, live, order=["T01"])
            sessions1 = os.path.join(home1, ".codex", "sessions")
            external = os.path.join(tmp, "external-sessions")
            os.makedirs(external)
            shutil.copyfile(
                os.path.join(sessions1, os.path.basename(src)),
                os.path.join(external, os.path.basename(src)))
            shutil.rmtree(sessions1)
            os.symlink(external, sessions1)
            home2 = run_arm.build_probe_home(
                scratch, rows, live, order=["T01"])
            self.assertNotEqual(os.path.realpath(home2),
                                os.path.realpath(home1))
            self.assertFalse(os.path.islink(os.path.join(
                home2, ".codex", "sessions")))

    # b7f6 t4-3: recovery republishes only the CURRENT
    # configuration's layer. When a recovered attempt's rows
    # supersede the prior cohort, its own measured
    # active_layer travels with its fingerprint; a legacy
    # attempt without one yields only fingerprint-supported
    # fields, never the earlier configuration's layer.
    def test_recovery_publishes_recovered_attempts_active_layer(self):
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            attempts = os.path.join(scratch, "attempts")
            os.makedirs(attempts)
            order = ["T01", "T02"]
            # Verifiable cores for both configurations (b7f6
            # t6: a digest alone cannot certify the pin).
            def _core(cfg):
                return run_arm.attempt_config_fingerprint(
                    True, {"aggregate_sha256": "agg", "file_count": 2,
                           "files": {"config.toml": cfg,
                                     "AGENTS.md": _control_pin_summary("agents")["agents_sha256"]}},
                    "before", "gpt-6.2-sol", "xhigh",
                    pin=_control_pin_summary("agents"))
            fp_a, fp_b = _core("cfg-A"), _core("cfg-B")
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            u2 = "bbbbbbbb-0000-0000-0000-000000000002"
            rows_b = [
                self._row("T01", u1, self._rollout(tmp, u1, "T01"),
                          attempt=2, pin_verified=True,
                          config_fingerprint=fp_b["fingerprint_sha256"]),
                self._row("T02", u2, self._rollout(tmp, u2, "T02"),
                          attempt=2, pin_verified=True,
                          config_fingerprint=fp_b["fingerprint_sha256"]),
            ]
            doc = {"attempt": 2, "task_ids": order,
                   "pin_verified": True,
                   "config_fingerprint": fp_b,
                   "active_layer": {"config_sha256": "cfg-B"},
                   "tasks": rows_b}
            with open(os.path.join(attempts, "attempt-002.json"),
                      "w") as f:
                json.dump(doc, f)
            prior = {"attempt": 1, "pin_verified": True,
                     "config_fingerprint": fp_a,
                     "active_layer": {"config_sha256": "cfg-A"},
                     "tasks": [{"id": "T01", "thread_id": None,
                                "rollout": None, "attempt": 1,
                                "check_pass": None}]}
            recovered = run_arm.recover_unpublished_binding_cohort(
                scratch, prior, order)
            self.assertEqual(
                run_arm._fingerprint_value(
                    recovered["config_fingerprint"]),
                fp_b["fingerprint_sha256"])
            self.assertEqual(
                recovered["active_layer"]["config_sha256"], "cfg-B")

    def test_recovery_legacy_attempt_layer_from_fingerprint_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            attempts = os.path.join(scratch, "attempts")
            os.makedirs(attempts)
            order = ["T01", "T02"]
            fp_b = run_arm.attempt_config_fingerprint(
                True, {"aggregate_sha256": "aggB", "file_count": 2,
                       "files": {"config.toml": "cfg-B-hash",
                                 "AGENTS.md": _control_pin_summary("agents-B")["agents_sha256"]}},
                "before", "gpt-6.2-sol", "xhigh",
                pin=_control_pin_summary("agents-B"))
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            u2 = "bbbbbbbb-0000-0000-0000-000000000002"
            rows_b = [
                self._row("T01", u1, self._rollout(tmp, u1, "T01"),
                          attempt=2, pin_verified=True,
                          config_fingerprint=fp_b["fingerprint_sha256"]),
                self._row("T02", u2, self._rollout(tmp, u2, "T02"),
                          attempt=2, pin_verified=True,
                          config_fingerprint=fp_b["fingerprint_sha256"]),
            ]
            doc = {"attempt": 2, "task_ids": order,
                   "pin_verified": True, "config_fingerprint": fp_b,
                   "tasks": rows_b}  # legacy: no active_layer
            with open(os.path.join(attempts, "attempt-002.json"),
                      "w") as f:
                json.dump(doc, f)
            fp_a = run_arm.attempt_config_fingerprint(
                True, {"aggregate_sha256": "aggA", "file_count": 2,
                       "files": {"config.toml": "cfg-A-hash",
                                 "AGENTS.md": _control_pin_summary("agents-A")["agents_sha256"]}},
                "before", "gpt-6.2-sol", "xhigh",
                pin=_control_pin_summary("agents-A"))
            prior = {"attempt": 1, "pin_verified": True,
                     "config_fingerprint": fp_a,
                     "active_layer": {"config_sha256": "cfg-A-hash",
                                      "skills_additions_vs_pin": ["x"]},
                     "tasks": [{"id": "T01", "thread_id": None,
                                "rollout": None, "attempt": 1,
                                "check_pass": None}]}
            recovered = run_arm.recover_unpublished_binding_cohort(
                scratch, prior, order)
            layer = recovered["active_layer"]
            self.assertEqual(layer["config_sha256"], "cfg-B-hash")
            self.assertIsNone(layer["skills_additions_vs_pin"])

    # b7f6 t4-4: a pin claim must verify against its own
    # fingerprint before any use. A record claiming
    # pin_verified=true over a fingerprint computed with
    # pin_verified=false — or a core edited to claim the pin
    # while keeping the unpinned hash — refuses.
    def test_pin_claim_contradicting_fingerprint_refused(self):
        fp_false = run_arm.attempt_config_fingerprint(
            False, {"aggregate_sha256": "agg", "file_count": 2,
                    "files": {"config.toml": "c", "AGENTS.md": "a"}},
            "before", "gpt-6.2-sol", "xhigh")
        row = {"id": "T01", "thread_id": "th-1",
               "rollout": "/x/rollout-th-1.jsonl",
               "check_pass": True, "eligible": True,
               "pin_verified": True,
               "config_fingerprint": fp_false["fingerprint_sha256"]}
        manifest = {"pin_verified": True,
                    "config_fingerprint": fp_false,
                    "arm": "before", "model": "gpt-6.2-sol",
                    "effort": "xhigh",
                    "rollout_selection":
                        {"probe_eligible_tasks": ["T01"]}}
        with self.assertRaises(SystemExit):
            run_arm.verify_manifest_config_matches_cohort(
                manifest, [row])
        tampered = dict(fp_false, pin_verified=True)
        with self.assertRaises(SystemExit):
            run_arm.verify_manifest_config_matches_cohort(
                dict(manifest, config_fingerprint=tampered), [row])
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            attempts = os.path.join(scratch, "attempts")
            os.makedirs(attempts)
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            rows = [self._row(
                "T01", u1, self._rollout(tmp, u1, "T01"), attempt=1,
                pin_verified=True,
                config_fingerprint=fp_false["fingerprint_sha256"])]
            doc = {"attempt": 1, "task_ids": ["T01"],
                   "pin_verified": True,
                   "config_fingerprint": fp_false, "tasks": rows}
            with open(os.path.join(attempts, "attempt-001.json"),
                      "w") as f:
                json.dump(doc, f)
            with self.assertRaises(SystemExit):
                run_arm.recover_unpublished_binding_cohort(
                    scratch, None, ["T01"])

    # b7f6 t4-5: an empty skills pin is compared against the
    # actual tree like any other: every stage-added skill is
    # an addition; an absent skills directory is an empty
    # actual tree, not an error and not a skip.
    def test_empty_skills_pin_reports_all_stage_additions(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin = run_arm.load_pin(TestPinnedInputs()._pin(
                tmp, "A\n", {}))
            codex_home = os.path.join(tmp, "home")
            os.makedirs(os.path.join(codex_home, "skills", "s1"))
            os.makedirs(os.path.join(codex_home, "skills", "s2"))
            open(os.path.join(codex_home, "AGENTS.md"), "w").write("A\n")
            open(os.path.join(codex_home, "skills", "s1", "SKILL.md"),
                 "w").write("one\n")
            open(os.path.join(codex_home, "skills", "s2", "SKILL.md"),
                 "w").write("two\n")
            self.assertEqual(
                run_arm.verify_pinned_in_home(codex_home, pin),
                ["s1/SKILL.md", "s2/SKILL.md"])
            bare = os.path.join(tmp, "bare")
            os.makedirs(bare)
            open(os.path.join(bare, "AGENTS.md"), "w").write("A\n")
            self.assertEqual(
                run_arm.verify_pinned_in_home(bare, pin), [])


class TestB7f6Turn5Findings(unittest.TestCase):
    # b7f6 turn-5 (item 21). F1 comparator owner-blocked, untouched.
    SNAP = {"aggregate_sha256": "agg", "file_count": 2,
            "files": {"config.toml": "cfg-B", "AGENTS.md": _control_pin_summary("agents-B")["agents_sha256"]}}

    def _pins(self, tmp):
        helper = TestPinnedInputs()
        d_a, d_b = os.path.join(tmp, "pa"), os.path.join(tmp, "pb")
        os.makedirs(d_a)
        os.makedirs(d_b)
        pin_a = run_arm.load_pin(helper._pin(
            d_a, "A\n", {"s1/SKILL.md": "skill\n"}))
        pin_b = run_arm.load_pin(helper._pin(d_b, "A\n", {}))
        return pin_a, pin_b

    # t5-1: the cohort fingerprint covers the control pin. Two
    # valid pins (committed-style vs empty-skills) over the SAME
    # prepared home once produced one fingerprint, so five tasks
    # verified against each merged as a single cohort.
    def test_fingerprint_covers_control_pin(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin_a, pin_b = self._pins(tmp)
            fp_a = run_arm.attempt_config_fingerprint(
                True, self.SNAP, "before", "gpt-6.2-sol", "xhigh",
                pin=pin_a)
            fp_b = run_arm.attempt_config_fingerprint(
                True, self.SNAP, "before", "gpt-6.2-sol", "xhigh",
                pin=pin_b)
            self.assertNotEqual(fp_a["fingerprint_sha256"],
                                fp_b["fingerprint_sha256"])
            self.assertEqual(
                fp_a["fingerprint_sha256"],
                run_arm.attempt_config_fingerprint(
                    True, self.SNAP, "before", "gpt-6.2-sol",
                    "xhigh", pin=pin_a)["fingerprint_sha256"])
            self.assertEqual(
                fp_a["control_pin"]["skills_aggregate_sha256"],
                pin_a["skills"]["aggregate_sha256"])
            self.assertEqual(
                fp_b["control_pin"]["skills_aggregate_sha256"],
                pin_b["skills"]["aggregate_sha256"])

    def test_execute_refuses_pin_changed_since_prepare(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin_a, pin_b = self._pins(tmp)
            manifest = {
                "arm": "before", "model": "gpt-6.2-sol",
                "effort": "xhigh",
                "pin": {"agents_sha256": pin_a["agents_sha256"],
                        "skills_aggregate_sha256":
                            pin_a["skills"]["aggregate_sha256"]}}
            got = run_arm.resolve_execute_settings(manifest, pin=pin_a)
            self.assertEqual(got["model"], "gpt-6.2-sol")
            with self.assertRaises(SystemExit) as cm:
                run_arm.resolve_execute_settings(manifest, pin=pin_b)
            self.assertIn("pin", str(cm.exception).lower())

    # t5-2: a previously published stale active layer (fingerprint
    # and rows describe B, layer describes A) must not survive a
    # wholly rejected retry into a newly verified manifest.
    def test_stale_prior_active_layer_refused(self):
        fp_b = run_arm.attempt_config_fingerprint(
            True, self.SNAP, "before", "gpt-6.2-sol", "xhigh",
            pin=_control_pin_summary("agents-B"))
        layer_a = {"config_sha256": "cfg-A",
                   "agents_sha256": _control_pin_summary("agents-A")["agents_sha256"]}
        layer_b = {"config_sha256": "cfg-B",
                   "agents_sha256": _control_pin_summary("agents-B")["agents_sha256"],
                   "hooks_json_sha256": None,
                   "hook_script_sha256s": {}}
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(scratch)
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            row = helper._row(
                "T01", u1, helper._rollout(tmp, u1, "T01"), attempt=1,
                pin_verified=True,
                config_fingerprint=fp_b["fingerprint_sha256"])
            prior = {"attempt": 1, "pin_verified": True,
                     "config_fingerprint": fp_b,
                     "active_layer": layer_a, "tasks": [dict(row)]}
            with self.assertRaises(SystemExit):
                run_arm.recover_unpublished_binding_cohort(
                    scratch, prior, ["T01"])
            manifest = {"pin_verified": True,
                        "config_fingerprint": fp_b,
                        "active_layer": layer_a, "arm": "before",
                        "model": "gpt-6.2-sol", "effort": "xhigh",
                        "rollout_selection":
                            {"probe_eligible_tasks": ["T01"]}}
            with self.assertRaises(SystemExit):
                run_arm.verify_manifest_config_matches_cohort(
                    manifest, [dict(row, eligible=True)])
            run_arm.verify_manifest_config_matches_cohort(
                dict(manifest, active_layer=layer_b),
                [dict(row, eligible=True)])

    def test_layer_contradicting_explicit_absence_refused(self):
        # Fingerprint explicitly records NO hooks.json (None) and
        # no hook scripts; a nonempty layer claim contradicts it.
        fp_b = run_arm.attempt_config_fingerprint(
            True, self.SNAP, "before", "gpt-6.2-sol", "xhigh")
        self.assertIsNone(
            fp_b["effective_inputs"]["hooks_json_sha256"])
        self.assertIsNotNone(
            run_arm._active_layer_fingerprint_problem(
                {"hooks_json_sha256": "deadbeef"}, fp_b))
        self.assertIsNotNone(
            run_arm._active_layer_fingerprint_problem(
                {"hook_script_sha256s": {"/x.sh": "abc"}}, fp_b))
        self.assertIsNone(
            run_arm._active_layer_fingerprint_problem(
                {"hooks_json_sha256": None,
                 "hook_script_sha256s": {}}, fp_b))

    # t5-3: deleting pin_verified from a full fingerprint must
    # not certify an unpinned attempt as pinned; a structured
    # fingerprint must be complete to support a pinned claim.
    def test_incomplete_fingerprint_cannot_certify_pinned(self):
        fp_false = run_arm.attempt_config_fingerprint(
            False, self.SNAP, "before", "gpt-6.2-sol", "xhigh")
        row = {"id": "T01", "thread_id": "th-1",
               "rollout": "/x/rollout-th-1.jsonl",
               "check_pass": True, "eligible": True,
               "pin_verified": True,
               "config_fingerprint": fp_false["fingerprint_sha256"]}
        base = {"pin_verified": True, "arm": "before",
                "model": "gpt-6.2-sol", "effort": "xhigh",
                "rollout_selection": {"probe_eligible_tasks": ["T01"]}}
        for dropped in ("pin_verified", "effective_inputs"):
            incomplete = {k: v for k, v in fp_false.items()
                          if k != dropped}
            with self.assertRaises(SystemExit, msg=dropped):
                run_arm.verify_manifest_config_matches_cohort(
                    dict(base, config_fingerprint=incomplete), [row])
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            attempts = os.path.join(scratch, "attempts")
            os.makedirs(attempts)
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            rows = [helper._row(
                "T01", u1, helper._rollout(tmp, u1, "T01"), attempt=1,
                pin_verified=True,
                config_fingerprint=fp_false["fingerprint_sha256"])]
            incomplete = {k: v for k, v in fp_false.items()
                          if k != "pin_verified"}
            doc = {"attempt": 1, "task_ids": ["T01"],
                   "pin_verified": True,
                   "config_fingerprint": incomplete, "tasks": rows}
            with open(os.path.join(attempts, "attempt-001.json"),
                      "w") as f:
                json.dump(doc, f)
            with self.assertRaises(SystemExit):
                run_arm.recover_unpublished_binding_cohort(
                    scratch, None, ["T01"])

    # t5-4: a partial retry that must RETAIN an incompatible
    # measured contributor (known checker outcome, missing
    # rollout) refuses before any task runs or is recorded.
    def test_incompatible_retained_contributor_refused_prelaunch(self):
        new_fp = run_arm.attempt_config_fingerprint(
            True, self.SNAP, "before", "gpt-6.2-sol", "xhigh")
        t01 = {"id": "T01", "thread_id": "th-T01", "rollout": None,
               "attempt": 1, "check_pass": False,
               "probe_status": "missing", "pin_verified": False,
               "config_fingerprint": "fp-unpinned"}
        order = [f"T{i:02d}" for i in range(1, 11)]
        with self.assertRaises(SystemExit) as cm:
            run_arm.refuse_incompatible_retained_contributors(
                [dict(t01)], order[1:], new_fp,
                prior_fingerprint="fp-unpinned",
                replaceable_ids={"T01"})
        self.assertIn("T01", str(cm.exception))
        # Requesting T01 itself replaces it: no retained conflict.
        run_arm.refuse_incompatible_retained_contributors(
            [dict(t01)], order, new_fp,
            prior_fingerprint="fp-unpinned",
            replaceable_ids={"T01"})
        # A retained contributor under the SAME fingerprint/pin is
        # compatible.
        same = dict(t01, pin_verified=True,
                    config_fingerprint=new_fp["fingerprint_sha256"],
                    launch_settings=_good_launch_settings())
        run_arm.refuse_incompatible_retained_contributors(
            [same], order[1:], new_fp,
            prior_fingerprint=new_fp, replaceable_ids={"T01"})

    def test_main_refuses_incompatible_partial_retry_before_launch(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            run_arm.prepare_home(
                scratch, live, "/braind", "/bin/braind",
                "gpt-6.2-sol", "xhigh", False, [], pin_file=False)
            prior = {"attempt": 1, "attempts": [],
                     "pin_verified": True,
                     "config_fingerprint": "fp-unpinned",
                     "arm": "before", "model": "gpt-6.2-sol",
                     "effort": "xhigh",
                     "tasks": [{"id": "T01", "thread_id": "th-T01",
                                "rollout": None, "attempt": 1,
                                "check_pass": False,
                                "probe_status": "missing",
                                "pin_verified": False,
                                "config_fingerprint": "fp-unpinned"}]}
            json.dump(prior, open(
                os.path.join(scratch, "results.json"), "w"))
            argv = ["run_arm.py", "--scratch", scratch, "--execute",
                    "--no-pin", "--live-codex-home", live,
                    "--only", "T02"]
            with mock.patch.object(run_arm, "run_one") as run_one, \
                    mock.patch.object(sys, "argv", argv):
                with self.assertRaises(SystemExit):
                    run_arm.main()
            run_one.assert_not_called()
            self.assertFalse(os.path.exists(
                os.path.join(scratch, "attempts")))
            self.assertFalse(os.path.exists(
                os.path.join(scratch, "execute-snapshot.json")))


class TestB7f6Turn6Findings(unittest.TestCase):
    # b7f6 turn-6 (item 21). F1 comparator owner-blocked, untouched.
    SNAP = {"aggregate_sha256": "agg", "file_count": 2,
            "files": {"config.toml": "cfg-B", "AGENTS.md": _control_pin_summary("agents-B")["agents_sha256"]}}

    def _pins(self, tmp):
        helper = TestPinnedInputs()
        d_a, d_b = os.path.join(tmp, "pa"), os.path.join(tmp, "pb")
        os.makedirs(d_a)
        os.makedirs(d_b)
        path_a = helper._pin(d_a, "A\n", {"s1/SKILL.md": "skill\n"})
        path_b = helper._pin(d_b, "A\n", {})
        return path_a, path_b, run_arm.load_pin(path_a), \
            run_arm.load_pin(path_b)

    # t6-1: a full pin carrying BOTH an empty nested skills map
    # and the committed aggregate in a top-level summary field
    # verified against the nested (empty) tree in-home while
    # fingerprinting/prepare-checks used the top-level aggregate.
    def test_conflicting_duplicate_skills_aggregate_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            path_a, _pb, pin_a, pin_b = self._pins(tmp)
            committed_agg = pin_a["skills"]["aggregate_sha256"]
            empty_agg = pin_b["skills"]["aggregate_sha256"]
            spoof = dict(pin_b,
                         skills_aggregate_sha256=committed_agg)
            with self.assertRaises(SystemExit):
                run_arm.validate_pin(spoof)
            spoof_path = os.path.join(tmp, "spoof.json")
            json.dump(spoof, open(spoof_path, "w"))
            with self.assertRaises(SystemExit):
                run_arm.load_pin(spoof_path)
            # Identity derives from the validated nested map.
            self.assertEqual(
                run_arm._control_pin_identity(spoof)
                ["skills_aggregate_sha256"], empty_agg)
            fp_spoof = run_arm.attempt_config_fingerprint(
                True, self.SNAP, "before", "gpt-6.2-sol", "xhigh",
                pin=spoof)
            fp_empty = run_arm.attempt_config_fingerprint(
                True, self.SNAP, "before", "gpt-6.2-sol", "xhigh",
                pin=pin_b)
            fp_committed = run_arm.attempt_config_fingerprint(
                True, self.SNAP, "before", "gpt-6.2-sol", "xhigh",
                pin=pin_a)
            self.assertEqual(fp_spoof["fingerprint_sha256"],
                             fp_empty["fingerprint_sha256"])
            self.assertNotEqual(fp_spoof["fingerprint_sha256"],
                                fp_committed["fingerprint_sha256"])
            # A prepared summary carrying the same conflict
            # refuses at execute-settings time too.
            manifest = {
                "arm": "before", "model": "gpt-6.2-sol",
                "effort": "xhigh",
                "pin": {"agents_sha256": pin_a["agents_sha256"],
                        "skills_aggregate_sha256": committed_agg,
                        "skills": {"aggregate_sha256": empty_agg}}}
            with self.assertRaises(SystemExit):
                run_arm.resolve_execute_settings(manifest, pin=pin_a)
            # Agreeing duplicates stay accepted.
            ok = dict(pin_b, skills_aggregate_sha256=empty_agg)
            self.assertIs(run_arm.validate_pin(ok), ok)
            self.assertTrue(run_arm.load_pin(path_a))

    # t6-2: execute read the pin file twice; a replacement
    # between the reads passed the prepared check with one
    # document and certified the fingerprint of another.
    def test_main_execute_reads_pin_exactly_once(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as tmp:
            pin_path, _pb, _pa, _pin_b = self._pins(tmp)
            live = os.path.join(tmp, "live")
            os.makedirs(os.path.join(live, "skills", "s1"))
            open(os.path.join(live, "AGENTS.md"), "w").write("A\n")
            open(os.path.join(live, "skills", "s1", "SKILL.md"),
                 "w").write("skill\n")
            scratch = os.path.join(tmp, "scratch")
            run_arm.prepare_home(
                scratch, live, "/braind", "/bin/braind",
                "gpt-6.2-sol", "xhigh", True, [], pin_file=pin_path)
            prior = {"attempt": 1, "attempts": [],
                     "pin_verified": True,
                     "config_fingerprint": "fp-unpinned",
                     "arm": "before", "model": "gpt-6.2-sol",
                     "effort": "xhigh",
                     "tasks": [{"id": "T01", "thread_id": "th-T01",
                                "rollout": None, "attempt": 1,
                                "check_pass": False,
                                "probe_status": "missing",
                                "pin_verified": False,
                                "config_fingerprint": "fp-unpinned"}]}
            json.dump(prior, open(
                os.path.join(scratch, "results.json"), "w"))
            argv = ["run_arm.py", "--scratch", scratch, "--execute",
                    "--pin-file", pin_path,
                    "--live-codex-home", live, "--only", "T02"]
            real_load_pin = run_arm.load_pin
            with mock.patch.object(run_arm, "load_pin",
                                   wraps=real_load_pin) as load_pin, \
                    mock.patch.object(run_arm, "run_one") as run_one, \
                    mock.patch.object(sys, "argv", argv):
                with self.assertRaises(SystemExit):
                    run_arm.main()
            self.assertEqual(load_pin.call_count, 1)
            run_one.assert_not_called()

    def test_publication_refuses_control_pin_model_effort_mismatch(self):
        with tempfile.TemporaryDirectory() as tmp:
            _pa, _pb, pin_a, _pin_b = self._pins(tmp)
            pin_low = dict(pin_a, effort="low")
            # Measured AGENTS bytes are the control's own (b7f6
            # t7), so only the effort identity is under test.
            # The pinned skill file is the control's too (b7f6
            # t8 measured pinned-subset check).
            snap = {"aggregate_sha256": "agg", "file_count": 3,
                    "files": {"config.toml": "cfg-B",
                              "AGENTS.md": pin_a["agents_sha256"],
                              "skills/s1/SKILL.md":
                                  pin_a["skills"]["files"]
                                  ["s1/SKILL.md"]}}
            fp = run_arm.attempt_config_fingerprint(
                True, snap, "before", "gpt-6.2-sol", "xhigh",
                pin=pin_low)
            self.assertEqual(fp["control_pin"]["effort"], "low")
            row = {"id": "T01", "thread_id": "th-1",
                   "rollout": "/x/rollout-th-1.jsonl",
                   "check_pass": True, "eligible": True,
                   "pin_verified": True,
                   "launch_settings": _good_launch_settings(),
                   "config_fingerprint": fp["fingerprint_sha256"]}
            manifest = {"pin_verified": True,
                        "config_fingerprint": fp, "arm": "before",
                        "model": "gpt-6.2-sol", "effort": "xhigh",
                        "rollout_selection":
                            {"probe_eligible_tasks": ["T01"]}}
            with self.assertRaises(SystemExit):
                run_arm.verify_manifest_config_matches_cohort(
                    manifest, [row])
            # The same core under its own pinned effort verifies.
            fp_ok = run_arm.attempt_config_fingerprint(
                True, snap, "before", "gpt-6.2-sol", "xhigh",
                pin=pin_a)
            run_arm.verify_manifest_config_matches_cohort(
                dict(manifest, config_fingerprint=fp_ok),
                [dict(row, config_fingerprint=
                      fp_ok["fingerprint_sha256"])])

    # t6-3: a digest alone (bare string or digest-only object)
    # as an attempt record's whole provenance cannot certify
    # pin_verified, even when record and rows both claim it.
    def test_digest_only_attempt_record_cannot_certify_pinned(self):
        import hashlib
        helper = TestB7f6Findings()
        fp_false = run_arm.attempt_config_fingerprint(
            False, self.SNAP, "before", "gpt-6.2-sol", "xhigh")
        digest = fp_false["fingerprint_sha256"]
        for label, doc_fp in (("bare", digest),
                              ("object", {"fingerprint_sha256":
                                          digest})):
            with self.subTest(shape=label), \
                    tempfile.TemporaryDirectory() as tmp:
                scratch = os.path.join(tmp, "scratch")
                attempts = os.path.join(scratch, "attempts")
                os.makedirs(attempts)
                u1 = "aaaaaaaa-0000-0000-0000-000000000001"
                rows = [helper._row(
                    "T01", u1, helper._rollout(tmp, u1, "T01"),
                    attempt=1, pin_verified=True,
                    config_fingerprint=digest)]
                doc = {"attempt": 1, "task_ids": ["T01"],
                       "pin_verified": True,
                       "config_fingerprint": doc_fp, "tasks": rows}
                with open(os.path.join(attempts, "attempt-001.json"),
                          "w") as f:
                    json.dump(doc, f)
                with self.assertRaises(SystemExit):
                    run_arm.recover_unpublished_binding_cohort(
                        scratch, None, ["T01"])
                row = {"id": "T01", "thread_id": "th-1",
                       "rollout": "/x/rollout-th-1.jsonl",
                       "check_pass": True, "eligible": True,
                       "pin_verified": True,
                       "config_fingerprint": digest}
                manifest = {"pin_verified": True,
                            "config_fingerprint": doc_fp,
                            "arm": "before", "model": "gpt-6.2-sol",
                            "effort": "xhigh",
                            "rollout_selection":
                                {"probe_eligible_tasks": ["T01"]}}
                with self.assertRaises(SystemExit):
                    run_arm.verify_manifest_config_matches_cohort(
                        manifest, [row])
        # Digest-only ROW stamps under a complete historical
        # (pre-control-pin) attempt core stay supported, and a
        # digest-only UNPINNED record recovers as unpinned.
        fp_true = run_arm.attempt_config_fingerprint(
            True, self.SNAP, "before", "gpt-6.2-sol", "xhigh")
        hashed = {"pin_verified": True,
                  "effective_inputs": fp_true["effective_inputs"],
                  "arm": "before", "model": "gpt-6.2-sol",
                  "effort": "xhigh"}
        legacy = dict(hashed, fingerprint_sha256=hashlib.sha256(
            json.dumps(hashed, sort_keys=True).encode()).hexdigest())
        for claim, core in ((True, legacy), (False, digest)):
            with self.subTest(claim=claim), \
                    tempfile.TemporaryDirectory() as tmp:
                scratch = os.path.join(tmp, "scratch")
                attempts = os.path.join(scratch, "attempts")
                os.makedirs(attempts)
                u1 = "aaaaaaaa-0000-0000-0000-000000000001"
                row_fp = run_arm._fingerprint_value(core)
                rows = [helper._row(
                    "T01", u1, helper._rollout(tmp, u1, "T01"),
                    attempt=1, pin_verified=claim,
                    config_fingerprint=row_fp)]
                doc = {"attempt": 1, "task_ids": ["T01"],
                       "pin_verified": claim,
                       "config_fingerprint": core, "tasks": rows}
                with open(os.path.join(attempts, "attempt-001.json"),
                          "w") as f:
                    json.dump(doc, f)
                recovered = \
                    run_arm.recover_unpublished_binding_cohort(
                        scratch, None, ["T01"])
                self.assertIs(recovered["pin_verified"], claim)

    # t6-4: a wholly rejected retry (every requested row
    # locked) skipped preflight, ran, and recorded an attempt
    # before final verification predictably refused the
    # retained cohort's own provenance.
    def test_wholly_locked_cohort_validated_in_preflight(self):
        fp_cohort = run_arm.attempt_config_fingerprint(
            True, self.SNAP, "before", "gpt-6.2-sol", "xhigh",
            pin=_control_pin_summary("agents-B"))
        cohort = {"pin_verified": True,
                  "config_fingerprint": fp_cohort,
                  "active_layer": None, "arm": "before",
                  "model": "gpt-6.2-sol", "effort": "xhigh"}
        unstamped = [
            {"id": tid, "thread_id": f"th-{tid}",
             "rollout": f"/x/rollout-th-{tid}.jsonl", "attempt": 1,
             "check_pass": True, "eligible": True}
            for tid in ("T01", "T02")]
        new_fp = run_arm.attempt_config_fingerprint(
            False, self.SNAP, "before", "gpt-6.2-sol", "xhigh")
        with self.assertRaises(SystemExit):
            run_arm.refuse_incompatible_retained_contributors(
                [dict(r) for r in unstamped], ["T02"], new_fp,
                prior_fingerprint=fp_cohort, replaceable_ids=set(),
                cohort_manifest=cohort)
        # A valid wholly rejected retry keeps working: stamped
        # rows under the cohort's own complete core pass.
        stamped = [dict(r, pin_verified=True,
                        launch_settings=_good_launch_settings(),
                        config_fingerprint=
                        fp_cohort["fingerprint_sha256"])
                   for r in unstamped]
        run_arm.refuse_incompatible_retained_contributors(
            stamped, ["T02"], new_fp,
            prior_fingerprint=fp_cohort, replaceable_ids=set(),
            cohort_manifest=cohort)

    def test_main_wholly_rejected_retry_refused_before_launch(self):
        from unittest import mock
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            run_arm.prepare_home(
                scratch, live, "/braind", "/bin/braind",
                "gpt-6.2-sol", "xhigh", False, [], pin_file=False)
            sessions = os.path.join(
                scratch, "home", ".codex", "sessions")
            os.makedirs(sessions, exist_ok=True)
            fp_cohort = run_arm.attempt_config_fingerprint(
                True, self.SNAP, "before", "gpt-6.2-sol", "xhigh",
                pin=_control_pin_summary("agents-B"))
            rows = []
            for i, tid in enumerate(("T01", "T02"), 1):
                u = f"aaaaaaaa-0000-0000-0000-00000000000{i}"
                rows.append(helper._row(
                    tid, u, helper._rollout(sessions, u, tid),
                    attempt=1))
            prior = {"attempt": 1, "attempts": [],
                     "pin_verified": True,
                     "config_fingerprint": fp_cohort,
                     "arm": "before", "model": "gpt-6.2-sol",
                     "effort": "xhigh", "tasks": rows}
            json.dump(prior, open(
                os.path.join(scratch, "results.json"), "w"))
            retry_row = dict(rows[1], attempt=2, codex_exit=0,
                             seconds=0)
            argv = ["run_arm.py", "--scratch", scratch, "--execute",
                    "--no-pin", "--live-codex-home", live,
                    "--only", "T02"]
            with mock.patch.object(
                    run_arm, "run_one",
                    return_value=dict(retry_row)) as run_one, \
                    mock.patch.object(sys, "argv", argv):
                with self.assertRaises(SystemExit):
                    run_arm.main()
            run_one.assert_not_called()
            self.assertFalse(os.path.exists(
                os.path.join(scratch, "attempts")))
            self.assertFalse(os.path.exists(
                os.path.join(scratch, "execute-snapshot.json")))


class TestB7f6Turn7Findings(unittest.TestCase):
    # b7f6 turn-7 (item 21). F1 comparator owner-blocked, untouched.
    SNAP = {"aggregate_sha256": "agg", "file_count": 2,
            "files": {"config.toml": "cfg-B", "AGENTS.md": _control_pin_summary("agents-B")["agents_sha256"]}}

    def _pins(self, tmp):
        helper = TestPinnedInputs()
        d_a, d_b = os.path.join(tmp, "pa"), os.path.join(tmp, "pb")
        os.makedirs(d_a)
        os.makedirs(d_b)
        path_a = helper._pin(d_a, "A\n", {"s1/SKILL.md": "skill\n"})
        path_b = helper._pin(d_b, "A\n", {})
        return path_a, path_b, run_arm.load_pin(path_a), \
            run_arm.load_pin(path_b)

    def _recovery_scratch(self, tmp, core, claim=True):
        helper = TestB7f6Findings()
        scratch = os.path.join(tmp, "scratch")
        attempts = os.path.join(scratch, "attempts")
        os.makedirs(attempts)
        u1 = "aaaaaaaa-0000-0000-0000-000000000001"
        rows = [helper._row(
            "T01", u1, helper._rollout(tmp, u1, "T01"),
            attempt=1, pin_verified=claim,
            config_fingerprint=run_arm._fingerprint_value(core))]
        doc = {"attempt": 1, "task_ids": ["T01"],
               "pin_verified": claim,
               "config_fingerprint": core, "tasks": rows}
        with open(os.path.join(attempts, "attempt-001.json"),
                  "w") as f:
            json.dump(doc, f)
        return scratch

    # t7-1: the pin verifier and snapshot reader opened the
    # prepared AGENTS.md separately; a replacement between the
    # reads certified pin_verified over bytes that disagree
    # with the control. Verification must consume the SAME
    # captured file map that fingerprinting publishes, and a
    # recovered/final core whose measured AGENTS contradicts
    # its own control must refuse.
    def test_measured_agents_contradicting_control_refused(self):
        import hashlib
        with tempfile.TemporaryDirectory() as tmp:
            _pa, _pb, pin_a, _pin_b = self._pins(tmp)
            agents_b = hashlib.sha256(b"B\n").hexdigest()
            snap_b = {"aggregate_sha256": "aggB", "file_count": 2,
                      "files": {"config.toml": "cfg",
                                "AGENTS.md": agents_b}}
            core = run_arm.attempt_config_fingerprint(
                True, snap_b, "before", "gpt-6.2-sol", "xhigh",
                pin=pin_a)
            self.assertNotEqual(
                core["effective_inputs"]["agents_sha256"],
                core["control_pin"]["agents_sha256"])
            row = {"id": "T01", "thread_id": "th-1",
                   "rollout": "/x/rollout-th-1.jsonl",
                   "check_pass": True, "eligible": True,
                   "pin_verified": True,
                   "config_fingerprint": core["fingerprint_sha256"]}
            manifest = {"pin_verified": True,
                        "config_fingerprint": core, "arm": "before",
                        "model": "gpt-6.2-sol", "effort": "xhigh",
                        "rollout_selection":
                            {"probe_eligible_tasks": ["T01"]}}
            with self.assertRaises(SystemExit) as cm:
                run_arm.verify_manifest_config_matches_cohort(
                    manifest, [row])
            self.assertIn("agents", str(cm.exception).lower())
            scratch = self._recovery_scratch(tmp, core)
            with self.assertRaises(SystemExit):
                run_arm.recover_unpublished_binding_cohort(
                    scratch, None, ["T01"])
            # The on-disk verifier judges the captured map it is
            # given, not a second read: an intact on-disk home
            # still refuses over a snapshot recording other bytes.
            home = os.path.join(tmp, "home")
            os.makedirs(os.path.join(home, "skills", "s1"))
            open(os.path.join(home, "AGENTS.md"), "w").write("A\n")
            open(os.path.join(home, "skills", "s1", "SKILL.md"),
                 "w").write("skill\n")
            tampered = run_arm.snapshot_codex_home(home)
            tampered["files"]["AGENTS.md"] = agents_b
            with self.assertRaises(SystemExit):
                run_arm.verify_pinned_in_home(
                    home, pin_a, snapshot=tampered)
            # The untampered captured map verifies and reports
            # stage additions from that same map.
            clean = run_arm.snapshot_codex_home(home)
            self.assertEqual(
                run_arm.verify_pinned_in_home(
                    home, pin_a, snapshot=clean), [])

    # t7-2: a nested directory named sessions under a staged
    # skill was pruned at ANY depth, so changing a skill
    # resource it held left the cohort fingerprint unchanged.
    # Only the CODEX_HOME-root session-output directories are
    # excluded; nested skill/agent resources are inputs.
    def test_nested_sessions_resource_moves_fingerprint(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = os.path.join(tmp, "home")
            nested = os.path.join(home, "skills", "s1", "sessions")
            os.makedirs(nested)
            os.makedirs(os.path.join(home, "sessions"))
            os.makedirs(os.path.join(home, "archived_sessions"))
            open(os.path.join(home, "config.toml"), "w").write("x\n")
            open(os.path.join(home, "AGENTS.md"), "w").write("A\n")
            open(os.path.join(home, "skills", "s1", "SKILL.md"),
                 "w").write("see sessions/rules.txt\n")
            rules = os.path.join(nested, "rules.txt")
            open(rules, "w").write("rule one\n")
            open(os.path.join(home, "sessions", "r.jsonl"),
                 "w").write("{}\n")
            open(os.path.join(home, "archived_sessions", "r.jsonl"),
                 "w").write("{}\n")

            def fp():
                snap = run_arm.snapshot_codex_home(home)
                return snap, \
                    run_arm.attempt_config_fingerprint(
                        False, snap, "before", "gpt-6.2-sol",
                        "xhigh")["fingerprint_sha256"]

            snap1, fp1 = fp()
            self.assertIn("skills/s1/sessions/rules.txt",
                          snap1["files"])
            self.assertNotIn("sessions/r.jsonl", snap1["files"])
            self.assertNotIn("archived_sessions/r.jsonl",
                             snap1["files"])
            open(rules, "w").write("rule two\n")
            snap2, fp2 = fp()
            self.assertNotEqual(
                snap1["files"]["skills/s1/sessions/rules.txt"],
                snap2["files"]["skills/s1/sessions/rules.txt"])
            self.assertNotEqual(fp1, fp2)

    # t7-3: omitting only the pin field from prepared.json
    # (keeping its skills fingerprint) let an execute pin
    # certify a different control than the intact manifest
    # refuses. Execute-phase prepared metadata without a
    # recorded control refuses; plain prepare settings (no
    # prepared metadata) still pin the base themselves.
    def test_missing_prepared_pin_field_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            _pa, _pb, pin_a, pin_b = self._pins(tmp)
            prepared = {
                "arm": "before", "model": "gpt-6.2-sol",
                "effort": "xhigh",
                "home": os.path.join(tmp, "home"),
                "codex_home": os.path.join(tmp, "home", ".codex"),
                "scratch": tmp, "config_sha256": "cfg",
                "skills_fingerprint": {
                    "file_count": 1,
                    "aggregate_sha256":
                        pin_a["skills"]["aggregate_sha256"]}}
            with self.assertRaises(SystemExit) as cm:
                run_arm.resolve_execute_settings(prepared, pin=pin_b)
            self.assertIn("pin", str(cm.exception).lower())
            # A recorded pin missing one identity field refuses
            # too, never defaults that field.
            partial = dict(prepared, pin={
                "agents_sha256": pin_a["agents_sha256"]})
            with self.assertRaises(SystemExit):
                run_arm.resolve_execute_settings(partial, pin=pin_a)
            # Plain prepare-phase settings carry no prepared
            # metadata and still resolve against the pin.
            plain = {"arm": "before", "model": "gpt-6.2-sol",
                     "effort": "xhigh"}
            self.assertEqual(
                run_arm.resolve_execute_settings(plain, pin=pin_a)
                ["effort"], "xhigh")

    # t7-4: a current-format core (control fields present)
    # with pin_verified=true and a null control identity
    # rehashed cleanly and certified as pinned. Affirmative
    # claims need a complete non-null control; genuine
    # historical cores (no control fields) and unpinned cores
    # keep their existing paths.
    def test_null_control_identity_never_certifies(self):
        import hashlib
        null_core = run_arm.attempt_config_fingerprint(
            True, self.SNAP, "before", "gpt-6.2-sol", "xhigh")
        self.assertIsNone(null_core["control_pin"])
        self.assertIsNone(null_core["control_pin_sha256"])
        row = {"id": "T01", "thread_id": "th-1",
               "rollout": "/x/rollout-th-1.jsonl",
               "check_pass": True, "eligible": True,
               "pin_verified": True,
               "launch_settings": _good_launch_settings(),
               "config_fingerprint":
                   null_core["fingerprint_sha256"]}
        manifest = {"pin_verified": True,
                    "config_fingerprint": null_core,
                    "arm": "before", "model": "gpt-6.2-sol",
                    "effort": "xhigh",
                    "rollout_selection":
                        {"probe_eligible_tasks": ["T01"]}}
        with self.assertRaises(SystemExit) as cm:
            run_arm.verify_manifest_config_matches_cohort(
                manifest, [row])
        self.assertIn("control", str(cm.exception).lower())
        with tempfile.TemporaryDirectory() as tmp:
            scratch = self._recovery_scratch(tmp, null_core)
            with self.assertRaises(SystemExit):
                run_arm.recover_unpublished_binding_cohort(
                    scratch, None, ["T01"])
        # A dict control with null FIELDS, rehashed to match
        # its own incomplete identity, refuses on the same terms.
        incomplete = {"agents_sha256": None,
                      "skills_aggregate_sha256": None,
                      "model": "gpt-6.2-sol", "effort": "xhigh"}
        cp_sha = run_arm._control_pin_sha256(incomplete)
        hashed = {"pin_verified": True,
                  "effective_inputs":
                      null_core["effective_inputs"],
                  "control_pin_sha256": cp_sha,
                  "arm": "before", "model": "gpt-6.2-sol",
                  "effort": "xhigh"}
        forged = dict(null_core, control_pin=incomplete,
                      control_pin_sha256=cp_sha,
                      fingerprint_sha256=hashlib.sha256(
                          json.dumps(hashed, sort_keys=True).encode()
                      ).hexdigest())
        with self.assertRaises(SystemExit):
            run_arm.verify_manifest_config_matches_cohort(
                dict(manifest, config_fingerprint=forged),
                [dict(row, config_fingerprint=
                      forged["fingerprint_sha256"])])
        # Genuine historical core: no control fields at all,
        # hashed under its own pre-control-pin shape.
        hashed_legacy = {"pin_verified": True,
                         "effective_inputs":
                             null_core["effective_inputs"],
                         "arm": "before", "model": "gpt-6.2-sol",
                         "effort": "xhigh"}
        legacy = dict(hashed_legacy, fingerprint_sha256=
                      hashlib.sha256(json.dumps(
                          hashed_legacy, sort_keys=True).encode()
                      ).hexdigest())
        run_arm.verify_manifest_config_matches_cohort(
            dict(manifest, config_fingerprint=legacy),
            [dict(row, config_fingerprint=
                  legacy["fingerprint_sha256"])])
        # An unpinned null-control core stays valid unpinned.
        unpinned = run_arm.attempt_config_fingerprint(
            False, self.SNAP, "before", "gpt-6.2-sol", "xhigh")
        run_arm.verify_manifest_config_matches_cohort(
            {"pin_verified": False,
             "config_fingerprint": unpinned, "arm": "before",
             "model": "gpt-6.2-sol", "effort": "xhigh",
             "rollout_selection": {"probe_eligible_tasks": []}},
            [dict(row, pin_verified=False,
                  config_fingerprint=
                  unpinned["fingerprint_sha256"])])


class TestB7f6Turn8Findings(unittest.TestCase):
    # b7f6 turn-8 (item 21). F1 comparator owner-blocked, untouched.
    def _prepare_pinned(self, tmp):
        helper = TestPinnedInputs()
        pin_dir = os.path.join(tmp, "pin")
        os.makedirs(pin_dir)
        pin_path = helper._pin(
            pin_dir, "A\n", {"s1/SKILL.md": "skill\n"})
        live = os.path.join(tmp, "live")
        os.makedirs(os.path.join(live, "skills", "s1"))
        open(os.path.join(live, "AGENTS.md"), "w").write("A\n")
        open(os.path.join(live, "skills", "s1", "SKILL.md"),
             "w").write("skill\n")
        scratch = os.path.join(tmp, "scratch")
        _h, codex_home = run_arm.prepare_home(
            scratch, live, "/braind", "/bin/braind",
            "gpt-6.2-sol", "xhigh", True, [], pin_file=pin_path)
        return pin_path, live, scratch, codex_home

    def _mock_row(self, tid):
        return {"id": tid, "thread_id": None, "rollout": None,
                "codex_exit": 0, "check_pass": False, "seconds": 0}

    # t8-1: the explicitly invalid pilot (workspace-write)
    # still qualified as a pinned BEFORE arm. Pilot validity
    # is a pinned-arm precondition: the effective sandbox /
    # approval settings refuse before launch, and a rollout
    # whose own turn_context records workspace-write can
    # never certify in selection or recovery.
    def test_invalid_pilot_sandbox_never_certifies_pinned(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as tmp:
            pin_path, live, scratch, codex_home = \
                self._prepare_pinned(tmp)
            cfg = os.path.join(codex_home, "config.toml")
            text = open(cfg).read().replace(
                'sandbox_mode = "danger-full-access"',
                'sandbox_mode = "workspace-write"')
            open(cfg, "w").write(text)
            argv = ["run_arm.py", "--scratch", scratch, "--execute",
                    "--pin-file", pin_path,
                    "--live-codex-home", live, "--only", "T01"]
            with mock.patch.object(
                    run_arm, "run_one",
                    side_effect=lambda t, *a, **k:
                    self._mock_row(t["id"])) as run_one, \
                    mock.patch.object(sys, "argv", argv):
                with self.assertRaises(SystemExit) as cm:
                    run_arm.main()
            self.assertIn("sandbox", str(cm.exception).lower())
            run_one.assert_not_called()
        # Rollout-level: recorded turn_context distinguishes the
        # retained pilot from the genuine BEFORE arm.
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            def ctx(sandbox):
                return [{"timestamp": "2026-11-27T09:00:03Z",
                         "type": "turn_context",
                         "payload": {"approval_policy": "never",
                                     "sandbox_policy":
                                         {"type": sandbox}}}]

            u_bad = "aaaaaaaa-0000-0000-0000-000000000001"
            u_ok = "bbbbbbbb-0000-0000-0000-000000000002"
            bad = helper._row(
                "T01", u_bad,
                helper._rollout(tmp, u_bad, "T01",
                                extra_lines=ctx("workspace-write")))
            sel_bad = run_arm.build_rollout_selection(
                [bad], ["T01"])
            self.assertEqual(
                sel_bad.get("rollout_sandbox_mismatches"), ["T01"])
            self.assertEqual(sel_bad["sample_status"],
                             "insufficient-sample")
            ok = helper._row(
                "T01", u_ok,
                helper._rollout(tmp, u_ok, "T01", cwd=None,
                                extra_lines=ctx(
                                    "danger-full-access")))
            # Distinct path: reuse tmp but the ok rollout file
            # name carries u_ok, so no basename collision.
            sel_ok = run_arm.build_rollout_selection(
                [ok], ["T01"])
            self.assertEqual(
                sel_ok.get("rollout_sandbox_mismatches"), [])
            self.assertEqual(sel_ok["valid_rollout_tasks"],
                             ["T01"])

    # t8-2: one pre-run fingerprint certified tasks launched
    # under different instructions when AGENTS.md changed
    # between launches. Certification is per-launch: drift
    # discovered at a task boundary refuses before that task
    # runs or anything is recorded for it.
    def test_instruction_drift_between_launches_refused(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as tmp:
            pin_path, live, scratch, codex_home = \
                self._prepare_pinned(tmp)
            agents = os.path.join(codex_home, "AGENTS.md")

            def launch(task, *a, **k):
                if task["id"] == "T01":
                    open(agents, "w").write("B\n")
                return self._mock_row(task["id"])

            argv = ["run_arm.py", "--scratch", scratch, "--execute",
                    "--pin-file", pin_path,
                    "--live-codex-home", live,
                    "--only", "T01", "--only", "T02"]
            with mock.patch.object(run_arm, "run_one",
                                   side_effect=launch) as run_one, \
                    mock.patch.object(sys, "argv", argv):
                with self.assertRaises(SystemExit) as cm:
                    run_arm.main()
            self.assertEqual(run_one.call_count, 1)
            self.assertTrue(any(w in str(cm.exception).lower()
                                for w in ("changed", "drift",
                                          "fingerprint", "agents")))
            self.assertFalse(os.path.exists(
                os.path.join(scratch, "attempts")))
            self.assertFalse(os.path.exists(
                os.path.join(scratch, "results.json")))

    # t8-3: recovery certified pinned skill bytes that fresh
    # verification rejects, and accepted "unknown" as a
    # stored skills digest. Recovery applies exactly the
    # fresh verification: control digests are SHA-256 values
    # and the measured PINNED SUBSET of the skills tree must
    # equal the control (stage additions outside it are
    # allowed). An older record without that evidence needs
    # a matching retained execute snapshot, never trust.
    def test_recovery_verifies_pinned_skills_subset(self):
        import hashlib
        helper_pin = TestPinnedInputs()
        helper = TestB7f6Findings()

        def sha(text):
            return hashlib.sha256(text.encode()).hexdigest()

        def recovery(tmp, core, snapshot=None):
            scratch = os.path.join(tmp, "scratch")
            attempts = os.path.join(scratch, "attempts")
            os.makedirs(attempts)
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            rows = [helper._row(
                "T01", u1, helper._rollout(tmp, u1, "T01"),
                attempt=1, pin_verified=True,
                config_fingerprint=core["fingerprint_sha256"])]
            doc = {"attempt": 1, "task_ids": ["T01"],
                   "pin_verified": True,
                   "config_fingerprint": core, "tasks": rows}
            with open(os.path.join(attempts, "attempt-001.json"),
                      "w") as f:
                json.dump(doc, f)
            if snapshot is not None:
                with open(os.path.join(
                        scratch, "execute-snapshot.json"), "w") as f:
                    json.dump(snapshot, f)
            return scratch

        def rehash(core):
            hashed = {"pin_verified": bool(core["pin_verified"]),
                      "effective_inputs": core["effective_inputs"],
                      "control_pin_sha256":
                          core["control_pin_sha256"],
                      "arm": core["arm"], "model": core["model"],
                      "effort": core["effort"]}
            core = dict(core, fingerprint_sha256=hashlib.sha256(
                json.dumps(hashed, sort_keys=True).encode()
            ).hexdigest())
            return core

        with tempfile.TemporaryDirectory() as tmp:
            d = os.path.join(tmp, "pin")
            os.makedirs(d)
            pin = run_arm.load_pin(helper_pin._pin(
                d, "A\n", {"router/SKILL.md": "skill\n"}))
            snap_changed = {
                "aggregate_sha256": "agg-changed", "file_count": 3,
                "files": {"config.toml": sha("cfg\n"),
                          "AGENTS.md": pin["agents_sha256"],
                          "skills/router/SKILL.md":
                              sha("changed skill\n")}}
            core_changed = run_arm.attempt_config_fingerprint(
                True, snap_changed, "before", "gpt-6.2-sol",
                "xhigh", pin=pin)
            with tempfile.TemporaryDirectory() as t2:
                with self.assertRaises(SystemExit) as cm:
                    run_arm.recover_unpublished_binding_cohort(
                        recovery(t2, core_changed), None, ["T01"])
            self.assertIn("skill", str(cm.exception).lower())
            # Positive control: pinned subset intact, with a
            # stage addition outside the pinned subset.
            snap_good = {
                "aggregate_sha256": "agg-good", "file_count": 4,
                "files": {"config.toml": sha("cfg\n"),
                          "AGENTS.md": pin["agents_sha256"],
                          "skills/router/SKILL.md": sha("skill\n"),
                          "skills/stage/SKILL.md": sha("stage\n")}}
            core_good = run_arm.attempt_config_fingerprint(
                True, snap_good, "before", "gpt-6.2-sol", "xhigh",
                pin=pin)
            with tempfile.TemporaryDirectory() as t2:
                got = run_arm.recover_unpublished_binding_cohort(
                    recovery(t2, core_good), None, ["T01"])
            self.assertIs(got["pin_verified"], True)
            # Older record: same core hashed WITHOUT any
            # pinned-skills evidence. No retained snapshot ->
            # pinned certification withheld; a matching
            # retained snapshot proves the pinned subset
            # exactly (no additions in it) -> recovers.
            inputs_old = {k: v for k, v in
                          core_good["effective_inputs"].items()
                          if k != "pinned_skills_aggregate_sha256"}
            snap_exact = {
                "aggregate_sha256": "agg-good", "file_count": 3,
                "files": {"config.toml": sha("cfg\n"),
                          "AGENTS.md": pin["agents_sha256"],
                          "skills/router/SKILL.md":
                              sha("skill\n")}}
            core_old = run_arm.attempt_config_fingerprint(
                True, snap_exact, "before", "gpt-6.2-sol",
                "xhigh", pin=pin)
            core_old = rehash(dict(
                core_old,
                effective_inputs={k: v for k, v in
                                  core_old["effective_inputs"]
                                  .items()
                                  if k != "pinned_skills_"
                                          "aggregate_sha256"}))
            self.assertNotIn("pinned_skills_aggregate_sha256",
                             core_old["effective_inputs"])
            with tempfile.TemporaryDirectory() as t2:
                with self.assertRaises(SystemExit):
                    run_arm.recover_unpublished_binding_cohort(
                        recovery(t2, core_old), None, ["T01"])
            with tempfile.TemporaryDirectory() as t2:
                got = run_arm.recover_unpublished_binding_cohort(
                    recovery(t2, core_old, snapshot=snap_exact),
                    None, ["T01"])
            self.assertIs(got["pin_verified"], True)
            # "unknown" is not a SHA-256 control digest.
            bad_identity = dict(
                core_old["control_pin"],
                skills_aggregate_sha256="unknown")
            core_unknown = rehash(dict(
                core_old, control_pin=bad_identity,
                control_pin_sha256=run_arm._control_pin_sha256(
                    bad_identity)))
            with tempfile.TemporaryDirectory() as t2:
                with self.assertRaises(SystemExit):
                    run_arm.recover_unpublished_binding_cohort(
                        recovery(t2, core_unknown,
                                 snapshot=snap_exact),
                        None, ["T01"])

    # t8-4: a directory enumeration failure silently omitted
    # a staged skill whose files stayed directly readable,
    # so the snapshot fingerprinted fewer inputs than the
    # task could read. Enumeration failures are loud
    # refusals, never silent omissions.
    def test_enumeration_failure_refused_not_omitted(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as tmp:
            home = os.path.join(tmp, "home")
            router = os.path.join(home, "skills", "router")
            os.makedirs(router)
            open(os.path.join(home, "config.toml"), "w").write("x\n")
            skill = os.path.join(router, "SKILL.md")
            open(skill, "w").write("router skill\n")
            clean = run_arm.snapshot_codex_home(home)
            self.assertIn("skills/router/SKILL.md", clean["files"])
            self.assertTrue(open(skill).read())
            real_scandir = os.scandir

            def flaky(path="."):
                if str(path).rstrip(os.sep).endswith(
                        os.path.join("skills", "router")):
                    raise PermissionError("listing denied")
                return real_scandir(path)

            with mock.patch.object(os, "scandir", flaky):
                with self.assertRaises(SystemExit) as cm:
                    run_arm.snapshot_codex_home(home)
                with self.assertRaises(SystemExit):
                    run_arm.fingerprint_tree(
                        os.path.join(home, "skills"))
            self.assertTrue(any(w in str(cm.exception).lower()
                                for w in ("enumerat", "list",
                                          "scandir", "walk")))


class TestClosing0126Findings(unittest.TestCase):
    # Fresh closing-thread review 0126 turn-1 (item 21). Each
    # test below was written to FAIL on the reviewed code.
    # F1 comparator stays owner-blocked and untouched.

    def _ctx(self, sandbox, approval="never"):
        return [{"timestamp": "2026-11-27T09:00:03Z",
                 "type": "turn_context",
                 "payload": {"approval_policy": approval,
                             "sandbox_policy": {"type": sandbox}}}]

    # 0126-1: cleanup is confined to the locked arm root. A
    # linked repos parent in a restored scratch must never
    # direct run_one's rmtree into another arm's workspace.
    def test_cleanup_cannot_delete_workspace_outside_locked_arm(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(os.path.join(scratch, "home", ".codex"))
            outside = os.path.join(tmp, "other-arm-repos")
            task = run_arm.list_tasks({"T01"})[0]
            ws_name = "T01-" + task["slug"]
            outside_ws = os.path.join(outside, ws_name)
            os.makedirs(outside_ws)
            sentinel = os.path.join(outside_ws, "sentinel.txt")
            open(sentinel, "w").write("other arm work\n")
            os.symlink(outside, os.path.join(scratch, "repos"))
            repo = os.path.join(scratch, "repos", ws_name)
            home = os.path.join(scratch, "home")
            codex_home = os.path.join(home, ".codex")
            run_dir = os.path.join(scratch, "runs", "T01")

            class _Done:
                returncode = 0
                stdout = ""
                stderr = ""

            with mock.patch.object(run_arm.subprocess, "run",
                                   return_value=_Done()), \
                    mock.patch.object(run_arm, "run_check",
                                      return_value=_Done()):
                with self.assertRaises(SystemExit):
                    run_arm.run_one(
                        task, repo, home, codex_home, "gpt-6.2-sol",
                        "xhigh", 60, run_dir, live_codex=live)
            self.assertTrue(os.path.isfile(sentinel))
            self.assertEqual(open(sentinel).read(), "other arm work\n")

    # 0126-2: losing the published copy of a known failure is
    # terminal: a loud preflight refusal, never a retry opening
    # that lets an attempt-2 pass replace the published failure.
    def test_lost_published_copy_keeps_known_failure_terminal(self):
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(os.path.join(scratch, "attempts"))
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            src = os.path.join(tmp, "src",
                               f"rollout-2026-11-27T09-00-00-{u1}.jsonl")
            pub_home = os.path.join(scratch, "probe-homes", "digest1")
            pub = os.path.join(pub_home, ".codex", "sessions",
                               os.path.basename(src))
            # Partial restore: both the published copy and the
            # mutable source are gone; the manifest still names
            # the copy as T01's evidence.
            row = helper._row("T01", u1, src, check=False)
            prior = {"attempt": 1, "tasks": [row],
                     "probe_home": pub_home,
                     "rollout_selection": {
                         "probe_home_rollout_files": {"T01": pub}}}
            with self.assertRaises(SystemExit) as cm:
                run_arm.recover_unpublished_binding_cohort(
                    scratch, prior, ["T01"])
            self.assertIn("published", str(cm.exception).lower())

    # 0126-3: per-launch fingerprints cover every skill root
    # Codex actually loads: the scratch HOME root
    # ($HOME/.agents/skills) and enabled plugin skill roots
    # (CODEX_HOME/plugins/cache/.../skills), not only
    # CODEX_HOME/skills.
    def test_fingerprint_covers_home_and_plugin_skill_roots(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = os.path.join(tmp, "home")
            codex_home = os.path.join(home, ".codex")
            plugin_skill = os.path.join(
                codex_home, "plugins", "cache", "mkt", "plug",
                "1.0", "skills", "pskill")
            home_skill = os.path.join(home, ".agents", "skills",
                                      "hskill")
            os.makedirs(os.path.join(codex_home, "skills", "s1"))
            os.makedirs(plugin_skill)
            os.makedirs(home_skill)
            open(os.path.join(codex_home, "config.toml"), "w").write(
                'sandbox_mode = "danger-full-access"\n'
                '[plugins."plug@mkt"]\nenabled = true\n')
            open(os.path.join(codex_home, "AGENTS.md"), "w").write("A\n")
            open(os.path.join(codex_home, "skills", "s1", "SKILL.md"),
                 "w").write("base skill\n")
            p_path = os.path.join(plugin_skill, "SKILL.md")
            h_path = os.path.join(home_skill, "SKILL.md")
            open(p_path, "w").write("plugin skill one\n")
            open(h_path, "w").write("home skill one\n")

            def fp():
                snap = run_arm.snapshot_codex_home(codex_home)
                return run_arm.attempt_config_fingerprint(
                    False, snap, "before", "gpt-6.2-sol",
                    "xhigh")["fingerprint_sha256"]

            base = fp()
            open(p_path, "w").write("plugin skill two\n")
            self.assertNotEqual(base, fp(),
                                "plugin skill drift must move the "
                                "per-launch fingerprint")
            open(p_path, "w").write("plugin skill one\n")
            self.assertEqual(base, fp())
            open(h_path, "w").write("home skill two\n")
            self.assertNotEqual(base, fp(),
                                "HOME skill-root drift must move "
                                "the per-launch fingerprint")

    # 0126-4: legacy recovery evidence must come from the same
    # snapshot the attempt fingerprint measured: the retained
    # file map's whole skills aggregate, recomputed, must
    # equal the value in the hashed effective_inputs — a
    # clean (or stale-labelled) substitute snapshot certifies
    # nothing about a core measured under changed skills.
    def test_recovery_requires_same_snapshot_skill_evidence(self):
        import hashlib
        helper_pin = TestPinnedInputs()
        helper = TestB7f6Findings()

        def sha(text):
            return hashlib.sha256(text.encode()).hexdigest()

        def rehash(core):
            hashed = {"pin_verified": bool(core["pin_verified"]),
                      "effective_inputs": core["effective_inputs"],
                      "control_pin_sha256":
                          core["control_pin_sha256"],
                      "arm": core["arm"], "model": core["model"],
                      "effort": core["effort"]}
            return dict(core, fingerprint_sha256=hashlib.sha256(
                json.dumps(hashed, sort_keys=True).encode()
            ).hexdigest())

        def strip_subset(core):
            return rehash(dict(
                core, effective_inputs={
                    k: v for k, v in core["effective_inputs"].items()
                    if k != "pinned_skills_aggregate_sha256"}))

        def recovery(tmp, core, snapshot):
            scratch = os.path.join(tmp, "scratch")
            attempts = os.path.join(scratch, "attempts")
            os.makedirs(attempts)
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            rows = [helper._row(
                "T01", u1, helper._rollout(tmp, u1, "T01"),
                attempt=1, pin_verified=True,
                config_fingerprint=core["fingerprint_sha256"])]
            doc = {"attempt": 1, "task_ids": ["T01"],
                   "pin_verified": True,
                   "config_fingerprint": core, "tasks": rows}
            with open(os.path.join(attempts, "attempt-001.json"),
                      "w") as f:
                json.dump(doc, f)
            with open(os.path.join(
                    scratch, "execute-snapshot.json"), "w") as f:
                json.dump(snapshot, f)
            return scratch

        with tempfile.TemporaryDirectory() as tmp:
            d = os.path.join(tmp, "pin")
            os.makedirs(d)
            pin = run_arm.load_pin(helper_pin._pin(
                d, "A\n", {"router/SKILL.md": "skill\n"}))
            files_clean = {"config.toml": sha("cfg\n"),
                           "AGENTS.md": pin["agents_sha256"],
                           "skills/router/SKILL.md": sha("skill\n")}
            snap_clean = {"aggregate_sha256": "agg-same",
                          "file_count": 3, "files": files_clean}
            # Core measured with a CHANGED pinned skill, in the
            # older shape (no pinned-subset field, no snapshot
            # reference): only its hashed whole-skills aggregate
            # can tie it to a snapshot.
            snap_changed = {
                "aggregate_sha256": "agg-same", "file_count": 3,
                "files": dict(files_clean, **{
                    "skills/router/SKILL.md": sha("changed\n")})}
            core_changed = strip_subset(
                run_arm.attempt_config_fingerprint(
                    True, snap_changed, "before", "gpt-6.2-sol",
                    "xhigh", pin=pin))
            core_changed.pop("snapshot_aggregate_sha256", None)
            with tempfile.TemporaryDirectory() as t2:
                with self.assertRaises(SystemExit) as cm:
                    run_arm.recover_unpublished_binding_cohort(
                        recovery(t2, core_changed, snap_clean),
                        None, ["T01"], pin=pin)
            self.assertIn("skill", str(cm.exception).lower())
            # Stale aggregate label over substituted files: the
            # retained map keeps the pinned subset but is a
            # different measured tree than the core's.
            core_clean_old = strip_subset(
                run_arm.attempt_config_fingerprint(
                    True, snap_clean, "before", "gpt-6.2-sol",
                    "xhigh", pin=pin))
            snap_substituted = {
                "aggregate_sha256": "agg-same", "file_count": 4,
                "files": dict(files_clean, **{
                    "skills/stage/SKILL.md": sha("stage\n")})}
            with tempfile.TemporaryDirectory() as t2:
                with self.assertRaises(SystemExit):
                    run_arm.recover_unpublished_binding_cohort(
                        recovery(t2, core_clean_old,
                                 snap_substituted),
                        None, ["T01"], pin=pin)
            # Positive control: the very snapshot the core
            # measured recovers.
            with tempfile.TemporaryDirectory() as t2:
                got = run_arm.recover_unpublished_binding_cohort(
                    recovery(t2, core_clean_old, snap_clean),
                    None, ["T01"], pin=pin)
            self.assertIs(got["pin_verified"], True)

    # 0126-5: sandbox-invalid pilot checkers never count as
    # pinned observations: pinned recovery and final manifest
    # verification refuse a known checker result whose rollout
    # recorded workspace-write (or whose rollout is missing,
    # in recovery). The genuine danger-full-access arm is the
    # positive control.
    def test_sandbox_invalid_pilot_checkers_never_pinned(self):
        import hashlib
        helper_pin = TestPinnedInputs()
        helper = TestB7f6Findings()

        def sha(text):
            return hashlib.sha256(text.encode()).hexdigest()

        with tempfile.TemporaryDirectory() as tmp:
            d = os.path.join(tmp, "pin")
            os.makedirs(d)
            pin = run_arm.load_pin(helper_pin._pin(
                d, "A\n", {"router/SKILL.md": "skill\n"}))
            snap_good = {
                "aggregate_sha256": "agg-good", "file_count": 3,
                "files": {"config.toml": sha("cfg\n"),
                          "AGENTS.md": pin["agents_sha256"],
                          "skills/router/SKILL.md": sha("skill\n")}}
            core = run_arm.attempt_config_fingerprint(
                True, snap_good, "before", "gpt-6.2-sol", "xhigh",
                pin=pin)
            u_bad = "aaaaaaaa-0000-0000-0000-000000000001"
            u_ok = "bbbbbbbb-0000-0000-0000-000000000002"
            bad_row = helper._row(
                "T01", u_bad,
                helper._rollout(
                    tmp, u_bad, "T01",
                    extra_lines=self._ctx("workspace-write")),
                attempt=1, check=True, pin_verified=True,
                config_fingerprint=core["fingerprint_sha256"])
            ok_row = helper._row(
                "T01", u_ok,
                helper._rollout(
                    tmp, u_ok, "T01",
                    extra_lines=self._ctx("danger-full-access")),
                attempt=1, check=True, pin_verified=True,
                config_fingerprint=core["fingerprint_sha256"])
            manifest = {"pin_verified": True,
                        "config_fingerprint": core, "arm": "before",
                        "model": "gpt-6.2-sol", "effort": "xhigh",
                        "rollout_selection":
                            {"probe_eligible_tasks": []}}
            with self.assertRaises(SystemExit) as cm:
                run_arm.verify_manifest_config_matches_cohort(
                    manifest, [dict(bad_row)])
            self.assertIn("sandbox", str(cm.exception).lower())
            run_arm.verify_manifest_config_matches_cohort(
                manifest, [dict(ok_row)])

            def recovery(tmp2, row):
                scratch = os.path.join(tmp2, "scratch")
                attempts = os.path.join(scratch, "attempts")
                os.makedirs(attempts)
                doc = {"attempt": 1, "task_ids": ["T01"],
                       "pin_verified": True,
                       "config_fingerprint": core, "tasks": [row]}
                with open(os.path.join(
                        attempts, "attempt-001.json"), "w") as f:
                    json.dump(doc, f)
                return scratch

            with tempfile.TemporaryDirectory() as t2:
                with self.assertRaises(SystemExit):
                    run_arm.recover_unpublished_binding_cohort(
                        recovery(t2, dict(bad_row)), None, ["T01"],
                        pin=pin)
            missing_row = dict(ok_row, rollout=os.path.join(
                tmp, "gone", os.path.basename(ok_row["rollout"])))
            with tempfile.TemporaryDirectory() as t2:
                with self.assertRaises(SystemExit):
                    run_arm.recover_unpublished_binding_cohort(
                        recovery(t2, missing_row), None, ["T01"],
                        pin=pin)
            with tempfile.TemporaryDirectory() as t2:
                got = run_arm.recover_unpublished_binding_cohort(
                    recovery(t2, dict(ok_row)), None, ["T01"],
                    pin=pin)
            self.assertIs(got["pin_verified"], True)

    # 0126-6: attempt/rollout discovery never suppresses an
    # enumeration failure: only an absent optional root is
    # empty; a listing failure on an existing root refuses
    # loudly in discovery, numbering, recovery and selection.
    def test_discovery_enumeration_failures_refuse_loudly(self):
        from unittest import mock
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            attempts = os.path.join(scratch, "attempts")
            os.makedirs(attempts)
            with open(os.path.join(attempts, "attempt-001.json"),
                      "w") as f:
                json.dump({"attempt": 1, "task_ids": []}, f)
            real_listdir = os.listdir

            def flaky_listdir(path="."):
                if str(path).rstrip(os.sep).endswith("attempts"):
                    raise PermissionError("listing denied")
                return real_listdir(path)

            with mock.patch.object(os, "listdir", flaky_listdir):
                with self.assertRaises((SystemExit, PermissionError)):
                    run_arm.discover_attempt_records(scratch)
                with self.assertRaises((SystemExit, PermissionError)):
                    run_arm.next_attempt_number(scratch)
                with self.assertRaises((SystemExit, PermissionError)):
                    run_arm.recover_unpublished_binding_cohort(
                        scratch, None, ["T01"])
            # Rollout discovery: an archive listing failure must
            # not silently select the sole visible active copy.
            codex_home = os.path.join(tmp, "codex")
            sess = os.path.join(codex_home, "sessions")
            arch = os.path.join(codex_home, "archived_sessions")
            os.makedirs(arch)
            u = "aaaaaaaa-0000-0000-0000-000000000001"
            active = helper._rollout(sess, u, "T01")
            sel, _c = run_arm.select_thread_rollout(codex_home, u)
            self.assertEqual(sel, active)
            real_scandir = os.scandir

            def flaky_scandir(path="."):
                if "archived_sessions" in str(path):
                    raise PermissionError("listing denied")
                return real_scandir(path)

            with mock.patch.object(os, "scandir", flaky_scandir):
                with self.assertRaises((SystemExit, PermissionError)):
                    run_arm.select_thread_rollout(codex_home, u)

    # 0126-7: a control pin explicitly naming the invalid
    # pilot's launch settings refuses at load, before any
    # scratch state; it can never certify against the genuine
    # danger-full-access home.
    def test_control_pin_contradicting_mandatory_settings_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            pin = run_arm.load_pin(None)
            self.assertEqual(pin["sandbox_mode"],
                             "danger-full-access")
            bad = dict(pin, sandbox_mode="workspace-write",
                       approval_policy="on-request")
            bad_path = os.path.join(tmp, "bad-pin.json")
            with open(bad_path, "w") as f:
                json.dump(bad, f)
            with self.assertRaises(SystemExit) as cm:
                run_arm.load_pin(bad_path)
            self.assertIn("sandbox", str(cm.exception).lower())
            with self.assertRaises(SystemExit):
                run_arm.validate_pin(bad)
            for key, value in (("sandbox_mode", "workspace-write"),
                               ("approval_policy", "on-request")):
                with self.assertRaises(SystemExit):
                    run_arm.validate_pin(dict(pin, **{key: value}))


class TestClosing0126Turn2Findings(unittest.TestCase):
    # Review 0126 turn-2 (item 21). Each test below was written
    # to FAIL on c24397b. F1 comparator stays owner-blocked.

    def _ctx(self, sandbox, approval="never"):
        return [{"timestamp": "2026-11-27T09:00:03Z",
                 "type": "turn_context",
                 "payload": {"approval_policy": approval,
                             "sandbox_policy": {"type": sandbox}}}]

    def _good_settings(self):
        return {"sandbox_policies": ["danger-full-access"],
                "approval_policies": ["never"]}

    def _pin_core(self, tmp):
        import hashlib
        helper_pin = TestPinnedInputs()

        def sha(text):
            return hashlib.sha256(text.encode()).hexdigest()

        d = os.path.join(tmp, "pin")
        os.makedirs(d, exist_ok=True)
        pin = run_arm.load_pin(helper_pin._pin(
            d, "A\n", {"router/SKILL.md": "skill\n"}))
        files = {"config.toml": sha("cfg\n"),
                 "AGENTS.md": pin["agents_sha256"],
                 "skills/router/SKILL.md": sha("skill\n")}
        snap = {"aggregate_sha256": "agg-good", "file_count": 3,
                "files": files}
        core = run_arm.attempt_config_fingerprint(
            True, snap, "before", "gpt-6.2-sol", "xhigh", pin=pin)
        return pin, core, snap, sha

    def _rehash(self, core):
        import hashlib
        hashed = {"pin_verified": bool(core["pin_verified"]),
                  "effective_inputs": core["effective_inputs"],
                  "control_pin_sha256": core["control_pin_sha256"],
                  "arm": core["arm"], "model": core["model"],
                  "effort": core["effort"]}
        return dict(core, fingerprint_sha256=hashlib.sha256(
            json.dumps(hashed, sort_keys=True).encode()).hexdigest())

    def _recovery(self, tmp, core, row, snapshot=None):
        scratch = os.path.join(tmp, "scratch")
        attempts = os.path.join(scratch, "attempts")
        os.makedirs(attempts)
        doc = {"attempt": 1, "task_ids": [row["id"]],
               "pin_verified": True, "config_fingerprint": core,
               "tasks": [row]}
        with open(os.path.join(attempts, "attempt-001.json"),
                  "w") as f:
            json.dump(doc, f)
        if snapshot is not None:
            with open(os.path.join(
                    scratch, "execute-snapshot.json"), "w") as f:
                json.dump(snapshot, f)
        return scratch

    def _published(self, tmp, scratch, helper, check=False):
        u1 = "aaaaaaaa-0000-0000-0000-000000000001"
        src = helper._rollout(os.path.join(tmp, "src"), u1, "T01")
        probe_row = helper._row("T01", u1, src, check=check)
        digest = run_arm._published_selection_digest(
            {"tasks": [probe_row]}, {"T01": src})
        self.assertIsNotNone(digest)
        pub = os.path.join(scratch, "probe-homes", digest,
                           ".codex", "sessions",
                           os.path.basename(src))
        os.makedirs(os.path.dirname(pub))
        shutil.copyfile(src, pub)
        return u1, src, pub

    # 0126t2-1a: on a SECOND retry the row already names the
    # published copy (its source is provenance). Losing that
    # copy while the recorded source survives with the exact
    # published bytes must rebind the row to the VERIFIED
    # surviving bytes — never leave it pointing at the missing
    # copy, where it becomes replaceable and an attempt-3 pass
    # erases the published attempt-1 failure.
    def test_second_retry_surviving_copy_rebinds_and_stays_terminal(self):
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(os.path.join(scratch, "attempts"))
            u1, src, pub = self._published(tmp, scratch, helper)
            row = helper._row(
                "T01", u1, pub, check=False, rollout_source=src,
                rollout_from_published_copy=True)
            prior = {"attempt": 2, "tasks": [row],
                     "rollout_selection": {
                         "probe_home_rollout_files": {"T01": pub}}}
            os.unlink(pub)
            run_arm.rebind_published_rollout_copies(
                prior, scratch=scratch)
            # 0126 t3-1: the verified surviving bytes are
            # materialized back into the IMMUTABLE published
            # copy inside the locked arm and the row binds to
            # that copy — never to the mutable source, whose
            # later continuation displaced the failure.
            self.assertEqual(row["rollout"], pub)
            self.assertTrue(os.path.isfile(row["rollout"]))
            self.assertEqual(open(pub, "rb").read(),
                             open(src, "rb").read())
            replaceable = run_arm.retry_replaceable_ids(
                [row], ["T01"])
            self.assertNotIn("T01", replaceable)
            u3 = "cccccccc-0000-0000-0000-000000000001"
            p3 = helper._rollout(tmp, u3, "T01")
            merged = run_arm.merge_attempt_rows(
                [row], [helper._row("T01", u3, p3, attempt=3,
                                     check=True)],
                ["T01"], replaceable_ids=replaceable)
            self.assertEqual(
                [(r["attempt"], r["check_pass"])
                 for r in merged["selected"]], [(1, False)])

    # 0126t2-1b: a hash-read failure while recomputing the
    # published selection digest is absence of verification,
    # never acceptance of the existing copy.
    def test_published_copy_hash_failure_refuses(self):
        from unittest import mock
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(os.path.join(scratch, "attempts"))
            u1, src, pub = self._published(tmp, scratch, helper)
            row = helper._row("T01", u1, src, check=False)
            prior = {"attempt": 1, "tasks": [row],
                     "rollout_selection": {
                         "probe_home_rollout_files": {"T01": pub}}}
            real = run_arm.sha256_file

            def flaky(path):
                if os.path.realpath(path) == os.path.realpath(pub):
                    raise OSError("hash read denied")
                return real(path)

            with mock.patch.object(run_arm, "sha256_file", flaky):
                with self.assertRaises(SystemExit) as cm:
                    run_arm.rebind_published_rollout_copies(
                        prior, scratch=scratch)
            self.assertIn("digest", str(cm.exception).lower())

    # 0126t2-2: a rollout with NO turn_context records is
    # absence of launch-settings evidence, never affirmative
    # evidence: the intact pilot refuses, and stripping its
    # turn_context must refuse identically in recovery AND in
    # fresh manifest verification. A known checker with no
    # rollout but independent PERSISTED verified launch
    # settings keeps the protocol's treatment in both paths.
    def test_no_launch_settings_evidence_never_certifies_checker(self):
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            pin, core, _snap, _sha = self._pin_core(tmp)
            fp = core["fingerprint_sha256"]
            u_none = "aaaaaaaa-0000-0000-0000-000000000001"
            u_ok = "bbbbbbbb-0000-0000-0000-000000000002"
            def stripped_rollout(uuid, drop, extra_lines=()):
                # The reviewer's replay: a genuine rollout with
                # its evidence records omitted.
                p = helper._rollout(tmp, uuid, "T01",
                                    extra_lines=extra_lines)
                keep = [ln for ln in open(p).read().splitlines()
                        if drop not in ln]
                with open(p, "w") as f:
                    f.write("\n".join(keep) + "\n")
                return p

            noev_row = helper._row(
                "T01", u_none,
                stripped_rollout(u_none, '"turn_context"'),
                attempt=1, check=True, pin_verified=True,
                config_fingerprint=fp)
            manifest = {"pin_verified": True,
                        "config_fingerprint": core, "arm": "before",
                        "model": "gpt-6.2-sol", "effort": "xhigh",
                        "rollout_selection":
                            {"probe_eligible_tasks": []}}
            with self.assertRaises(SystemExit):
                run_arm.verify_manifest_config_matches_cohort(
                    manifest, [dict(noev_row)])
            with tempfile.TemporaryDirectory() as t2:
                with self.assertRaises(SystemExit):
                    run_arm.recover_unpublished_binding_cohort(
                        self._recovery(t2, core, dict(noev_row)),
                        None, ["T01"], pin=pin)
            # Only one of the two mandatory settings evidenced
            # is still absence of evidence for the other.
            half_row = helper._row(
                "T01", u_ok,
                stripped_rollout(u_ok, '"approval_policy"',
                                 extra_lines=[{
                                     "timestamp":
                                         "2026-11-27T09:00:03Z",
                                     "type": "turn_context",
                                     "payload": {"sandbox_policy":
                                                 {"type":
                                                  "danger-full-"
                                                  "access"}}}]),
                attempt=1, check=True, pin_verified=True,
                config_fingerprint=fp)
            with self.assertRaises(SystemExit):
                run_arm.verify_manifest_config_matches_cohort(
                    manifest, [dict(half_row)])
            # Positive control: affirmative rollout evidence.
            ok_row = helper._row(
                "T01", u_ok,
                helper._rollout(
                    tmp, u_ok, "T01",
                    extra_lines=self._ctx("danger-full-access")),
                attempt=1, check=True, pin_verified=True,
                config_fingerprint=fp)
            run_arm.verify_manifest_config_matches_cohort(
                manifest, [dict(ok_row)])
            with tempfile.TemporaryDirectory() as t2:
                got = run_arm.recover_unpublished_binding_cohort(
                    self._recovery(t2, core, dict(ok_row)),
                    None, ["T01"], pin=pin)
            self.assertIs(got["pin_verified"], True)
            # Known checker, rollout gone, but the attempt
            # persisted its verified per-launch settings:
            # accepted identically fresh and in recovery.
            kept_row = helper._row(
                "T01", u_ok, None, attempt=1, check=True,
                pin_verified=True, config_fingerprint=fp,
                launch_settings=self._good_settings())
            run_arm.verify_manifest_config_matches_cohort(
                manifest, [dict(kept_row)])
            with tempfile.TemporaryDirectory() as t2:
                got = run_arm.recover_unpublished_binding_cohort(
                    self._recovery(t2, core, dict(kept_row)),
                    None, ["T01"], pin=pin)
            self.assertIs(got["pin_verified"], True)
            # Persisted settings that CONTRADICT the protocol
            # refuse even with no rollout to contradict them.
            badkept_row = dict(
                kept_row, launch_settings={
                    "sandbox_policies": ["workspace-write"],
                    "approval_policies": ["never"]})
            with self.assertRaises(SystemExit):
                run_arm.verify_manifest_config_matches_cohort(
                    manifest, [dict(badkept_row)])
            with tempfile.TemporaryDirectory() as t2:
                with self.assertRaises(SystemExit):
                    run_arm.recover_unpublished_binding_cohort(
                        self._recovery(t2, core, dict(badkept_row)),
                        None, ["T01"], pin=pin)

    # 0126t2-3: a partial retry must discover a retained
    # sandbox contradiction in PREFLIGHT — the retained pilot
    # T01 row carries matching pin/fingerprint stamps, so a
    # T02-only retry once passed preflight, recorded its
    # attempt, and only then failed final verification.
    def test_partial_retry_preflight_refuses_retained_sandbox(self):
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            _pin, core, _snap, _sha = self._pin_core(tmp)
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            bad = helper._row(
                "T01", u1,
                helper._rollout(
                    tmp, u1, "T01",
                    extra_lines=self._ctx("workspace-write")),
                attempt=1, check=True, pin_verified=True,
                config_fingerprint=core["fingerprint_sha256"])
            with self.assertRaises(SystemExit) as cm:
                run_arm.refuse_incompatible_retained_contributors(
                    [bad], ["T02"], core,
                    prior_fingerprint=core, replaceable_ids=set())
            self.assertIn("sandbox", str(cm.exception).lower())
            # Positive control: the same retained row measured
            # under protocol settings does not block preflight.
            u2 = "bbbbbbbb-0000-0000-0000-000000000002"
            good = helper._row(
                "T01", u2,
                helper._rollout(
                    tmp, u2, "T01",
                    extra_lines=self._ctx("danger-full-access")),
                attempt=1, check=True, pin_verified=True,
                config_fingerprint=core["fingerprint_sha256"])
            run_arm.refuse_incompatible_retained_contributors(
                [good], ["T02"], core, prior_fingerprint=core,
                replaceable_ids=set())

    # 0126t2-4: the skill set is frozen at scratch creation.
    # The retained BEFORE arm's T01 saw zero plugin skill
    # roots and T02-T10 five, because the plugin cache
    # populated DURING T01. Prepare must materialize the
    # plugin skill roots before the first measured task so
    # the fingerprinted state is the state every task sees.
    def test_prepare_freezes_plugin_skill_roots_before_first_task(self):
        helper_pin = TestPinnedInputs()
        with tempfile.TemporaryDirectory() as tmp:
            pin = helper_pin._pin(tmp, "A\n",
                                  {"s1/SKILL.md": "skill\n"})
            live = os.path.join(tmp, "live")
            os.makedirs(os.path.join(live, "skills", "s1"))
            open(os.path.join(live, "AGENTS.md"), "w").write("A\n")
            open(os.path.join(live, "skills", "s1", "SKILL.md"),
                 "w").write("skill\n")
            pskill = os.path.join(
                live, "plugins", "cache", "mkt", "plug", "1.0",
                "skills", "pskill")
            os.makedirs(pskill)
            open(os.path.join(pskill, "SKILL.md"), "w").write(
                "plugin skill frozen\n")
            scratch = os.path.join(tmp, "scratch")
            _h, codex_home = run_arm.prepare_home(
                scratch, live, "/braind", "/bin/braind",
                "gpt-6.2-sol", "xhigh", True, [], pin_file=pin)
            frozen = os.path.join(
                codex_home, "plugins", "cache", "mkt", "plug",
                "1.0", "skills", "pskill", "SKILL.md")
            self.assertTrue(
                os.path.isfile(frozen),
                "plugin skill roots must exist at scratch "
                "creation, before any measured task runs")
            self.assertEqual(open(frozen).read(),
                             "plugin skill frozen\n")

            def fp():
                return run_arm.attempt_config_fingerprint(
                    False, run_arm.snapshot_codex_home(codex_home),
                    "before", "gpt-6.2-sol",
                    "xhigh")["fingerprint_sha256"]

            base = fp()
            self.assertEqual(base, fp(),
                             "frozen set fingerprints stably with "
                             "no task having run")
            open(frozen, "w").write("plugin skill drifted\n")
            self.assertNotEqual(base, fp(),
                                "drift after freezing still moves "
                                "the fingerprint (drift check kept)")

    # 0126t2-5: a genuine HISTORICAL core hashed only the
    # skills/ prefix; its unchanged retained snapshot (whose
    # plugin skill files the writer never hashed) must still
    # tie to it under the WRITER'S aggregate definition, with
    # the pinned subset then verified as before. A NEW core's
    # expanded aggregate stays distinct: plugin additions to
    # its snapshot refuse.
    def test_historical_snapshot_accepted_under_writer_aggregate(self):
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            pin, _core, _snap, sha = self._pin_core(tmp)
            plugin_rel = ("plugins/cache/mkt/plug/1.0/skills/"
                          "pskill/SKILL.md")
            files_hist = {
                "config.toml": sha("cfg\n"),
                "AGENTS.md": pin["agents_sha256"],
                "skills/router/SKILL.md": sha("skill\n"),
                plugin_rel: sha("plugin\n")}
            snap_hist = {"aggregate_sha256": "agg-same",
                         "file_count": len(files_hist),
                         "files": files_hist}
            base = run_arm.attempt_config_fingerprint(
                True, snap_hist, "before", "gpt-6.2-sol", "xhigh",
                pin=pin)
            legacy_inputs = {
                k: v for k, v in base["effective_inputs"].items()
                if k not in ("pinned_skills_aggregate_sha256",
                             "skills_aggregate_scope")}
            legacy_inputs["skills_aggregate_sha256"] = \
                run_arm._inputs_aggregate(files_hist, "skills/")
            core_hist = self._rehash(
                dict(base, effective_inputs=legacy_inputs))
            self.assertNotEqual(
                legacy_inputs["skills_aggregate_sha256"],
                run_arm._skills_inputs_aggregate(files_hist))
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            row = helper._row(
                "T01", u1,
                helper._rollout(
                    tmp, u1, "T01",
                    extra_lines=self._ctx("danger-full-access")),
                attempt=1, pin_verified=True,
                config_fingerprint=core_hist["fingerprint_sha256"])
            with tempfile.TemporaryDirectory() as t2:
                got = run_arm.recover_unpublished_binding_cohort(
                    self._recovery(t2, core_hist, dict(row),
                                   snapshot=snap_hist),
                    None, ["T01"], pin=pin)
            self.assertIs(got["pin_verified"], True)
            # A new-format core keeps its expanded distinct
            # scope: a snapshot that gained a plugin skill file
            # after measurement refuses even though its legacy
            # prefix aggregate is unchanged.
            files_clean = {k: v for k, v in files_hist.items()
                           if not k.startswith("plugins/")}
            snap_clean = {"aggregate_sha256": "agg-same",
                          "file_count": len(files_clean),
                          "files": files_clean}
            new_base = run_arm.attempt_config_fingerprint(
                True, snap_clean, "before", "gpt-6.2-sol",
                "xhigh", pin=pin)
            new_inputs = {
                k: v for k, v in new_base["effective_inputs"].items()
                if k != "pinned_skills_aggregate_sha256"}
            core_new = self._rehash(
                dict(new_base, effective_inputs=new_inputs))
            row_new = dict(
                row, config_fingerprint=core_new["fingerprint_sha256"])
            with tempfile.TemporaryDirectory() as t2:
                with self.assertRaises(SystemExit):
                    run_arm.recover_unpublished_binding_cohort(
                        self._recovery(t2, core_new, dict(row_new),
                                       snapshot=snap_hist),
                        None, ["T01"], pin=pin)

    # 0126t2-6: every FILE recovery follows is validated like
    # the attempts directory was: a linked attempt record or
    # a linked retained execute snapshot resolving outside
    # the locked scratch refuses before it is opened.
    def test_linked_attempt_record_and_snapshot_refuse(self):
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            attempts = os.path.join(scratch, "attempts")
            os.makedirs(attempts)
            outside_doc = os.path.join(tmp, "other-arm-attempt.json")
            with open(outside_doc, "w") as f:
                json.dump({"attempt": 1, "task_ids": []}, f)
            os.symlink(outside_doc,
                       os.path.join(attempts, "attempt-001.json"))
            with self.assertRaises(SystemExit) as cm:
                run_arm.discover_attempt_records(scratch)
            self.assertIn("outside", str(cm.exception).lower())
            with self.assertRaises(SystemExit) as cm:
                run_arm.recover_unpublished_binding_cohort(
                    scratch, None, ["T01"])
            self.assertIn("outside", str(cm.exception).lower())
            # Linked retained snapshot in legacy recovery: the
            # outside map WOULD certify the core if followed.
            pin, core, snap, _sha = self._pin_core(tmp)
            inputs = {
                k: v for k, v in core["effective_inputs"].items()
                if k != "pinned_skills_aggregate_sha256"}
            core_old = self._rehash(
                dict(core, effective_inputs=inputs))
            outside_snap = os.path.join(tmp, "outside-snap.json")
            with open(outside_snap, "w") as f:
                json.dump(snap, f)
            scratch2 = os.path.join(tmp, "scratch2")
            os.makedirs(scratch2)
            os.symlink(outside_snap, os.path.join(
                scratch2, "execute-snapshot.json"))
            with self.assertRaises(SystemExit) as cm:
                run_arm._recovered_pinned_skills_problem(
                    core_old, scratch2, pin=pin)
            self.assertIn("outside", str(cm.exception).lower())


class TestClosing0126Turn3Findings(unittest.TestCase):
    # Review 0126 turn-3 (item 21). Each test below was written
    # to FAIL on 6d02a21. F1 comparator stays owner-blocked.

    def _t2(self):
        return TestClosing0126Turn2Findings()

    def _ctx(self, sandbox, approval="never"):
        return [{"timestamp": "2026-11-27T09:00:03Z",
                 "type": "turn_context",
                 "payload": {"approval_policy": approval,
                             "sandbox_policy": {"type": sandbox}}}]

    def _stripped(self, helper, root, uuid, tid="T01"):
        p = helper._rollout(root, uuid, tid)
        keep = [ln for ln in open(p).read().splitlines()
                if '"turn_context"' not in ln]
        with open(p, "w") as f:
            f.write("\n".join(keep) + "\n")
        return p

    # 0126t3-1: a recovered published failure binds to an
    # immutable copy inside the locked arm. Losing BOTH tasks'
    # published copies while exact sources survive restores
    # the whole selection (multi-task), and a source that
    # CONTINUES after verification (one more user message)
    # cannot make the published failure replaceable.
    def test_published_failure_binds_to_restored_immutable_copies(self):
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(os.path.join(scratch, "attempts"))
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            u2 = "bbbbbbbb-0000-0000-0000-000000000002"
            src1 = helper._rollout(os.path.join(tmp, "s1"), u1, "T01")
            src2 = helper._rollout(os.path.join(tmp, "s2"), u2, "T02")
            probe_rows = [helper._row("T01", u1, src1, check=False),
                          helper._row("T02", u2, src2, check=True)]
            digest = run_arm._published_selection_digest(
                {"tasks": probe_rows}, {"T01": src1, "T02": src2})
            self.assertIsNotNone(digest)
            pubs = {}
            for tid, src in (("T01", src1), ("T02", src2)):
                pub = os.path.join(
                    scratch, "probe-homes", digest, ".codex",
                    "sessions", os.path.basename(src))
                os.makedirs(os.path.dirname(pub), exist_ok=True)
                shutil.copyfile(src, pub)
                pubs[tid] = pub
            rows = [helper._row(
                        "T01", u1, pubs["T01"], check=False,
                        rollout_source=src1,
                        rollout_from_published_copy=True),
                    helper._row(
                        "T02", u2, pubs["T02"], check=True,
                        rollout_source=src2,
                        rollout_from_published_copy=True)]
            prior = {"attempt": 1, "tasks": rows,
                     "rollout_selection": {
                         "probe_home_rollout_files": pubs}}
            for pub in pubs.values():
                os.unlink(pub)
            run_arm.rebind_published_rollout_copies(
                prior, scratch=scratch)
            for row, tid in zip(rows, ("T01", "T02")):
                self.assertEqual(row["rollout"], pubs[tid])
                self.assertTrue(os.path.isfile(pubs[tid]))
            # The source session continues AFTER verification.
            with open(src1, "a") as f:
                f.write(json.dumps(
                    {"timestamp": "2026-11-27T10:00:00Z",
                     "type": "event_msg",
                     "payload": {"type": "user_message",
                                 "message": "one more thing"}}) + "\n")
            replaceable = run_arm.retry_replaceable_ids(
                rows, ["T01", "T02"])
            self.assertNotIn("T01", replaceable)
            u3 = "cccccccc-0000-0000-0000-000000000001"
            p3 = helper._rollout(tmp, u3, "T01")
            merged = run_arm.merge_attempt_rows(
                rows, [helper._row("T01", u3, p3, attempt=2,
                                   check=True)],
                ["T01", "T02"], replaceable_ids=replaceable)
            self.assertEqual(
                [(r["id"], r["attempt"], r["check_pass"])
                 for r in merged["selected"]],
                [("T01", 1, False), ("T02", 1, True)])

    # 0126t3-1b: an out-of-arm published-copy mapping refuses
    # before its mutable source is ever considered.
    def test_out_of_arm_published_mapping_refuses(self):
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(os.path.join(scratch, "attempts"))
            u1, src, _pub = self._t2()._published(
                tmp, scratch, helper)
            digest = os.path.basename(os.path.dirname(
                os.path.dirname(os.path.dirname(_pub))))
            foreign = os.path.join(
                tmp, "other-arm", "probe-homes", digest, ".codex",
                "sessions", os.path.basename(src))
            os.makedirs(os.path.dirname(foreign))
            shutil.copyfile(src, foreign)
            row = helper._row("T01", u1, src, check=False)
            prior = {"attempt": 1, "tasks": [row],
                     "rollout_selection": {
                         "probe_home_rollout_files": {"T01": foreign}}}
            with self.assertRaises(SystemExit) as cm:
                run_arm.rebind_published_rollout_copies(
                    prior, scratch=scratch)
            self.assertIn("published", str(cm.exception).lower())
            self.assertEqual(row["rollout"], src)

    # 0126t3-2: launch settings may come only from the row's
    # OWN launch — its persisted verified settings or a
    # rollout validated as this arm/thread/task's own. A
    # pilot row with no persisted settings borrowing the
    # genuine BEFORE arm's rollout (session mismatch,
    # outside this arm's sessions) certifies nothing, in
    # recovery and in final manifest verification alike.
    def test_recovery_cannot_borrow_foreign_launch_settings(self):
        helper = TestB7f6Findings()
        t2 = self._t2()
        with tempfile.TemporaryDirectory() as tmp:
            pin, core, _snap, _sha = t2._pin_core(tmp)
            fp = core["fingerprint_sha256"]
            u_before = "bbbbbbbb-0000-0000-0000-000000000002"
            u_pilot = "aaaaaaaa-0000-0000-0000-000000000001"
            foreign = helper._rollout(
                os.path.join(tmp, "before-arm", "sessions"),
                u_before, "T01",
                extra_lines=self._ctx("danger-full-access"))
            borrowed = helper._row(
                "T01", u_pilot, foreign, attempt=1, check=True,
                pin_verified=True, config_fingerprint=fp)
            manifest = {"pin_verified": True,
                        "config_fingerprint": core, "arm": "before",
                        "model": "gpt-6.2-sol", "effort": "xhigh",
                        "rollout_selection":
                            {"probe_eligible_tasks": ["T01"]}}
            with self.assertRaises(SystemExit):
                run_arm.verify_manifest_config_matches_cohort(
                    manifest, [dict(borrowed)])
            with tempfile.TemporaryDirectory() as t:
                with self.assertRaises(SystemExit):
                    run_arm.recover_unpublished_binding_cohort(
                        t2._recovery(t, core, dict(borrowed)),
                        None, ["T01"], pin=pin)
            # Borrowing the foreign thread id too does not help
            # when the row's own recorded repo places its arm
            # sessions elsewhere: outside-arm stays foreign.
            repo = os.path.join(tmp, "scratch", "repos",
                                "T01-" + borrowed.get("slug", "x"))
            borrowed2 = helper._row(
                "T01", u_before, foreign, attempt=1, check=True,
                pin_verified=True, config_fingerprint=fp,
                repo=repo)
            with self.assertRaises(SystemExit):
                run_arm.verify_manifest_config_matches_cohort(
                    manifest, [dict(borrowed2)])
            # Positive controls: the row's OWN rollout, and
            # independent persisted verified settings recorded
            # for the actual launch, both certify.
            own = helper._row(
                "T01", u_pilot,
                helper._rollout(
                    os.path.join(tmp, "own"), u_pilot, "T01",
                    extra_lines=self._ctx("danger-full-access")),
                attempt=1, check=True, pin_verified=True,
                config_fingerprint=fp)
            run_arm.verify_manifest_config_matches_cohort(
                manifest, [dict(own)])
            with tempfile.TemporaryDirectory() as t:
                got = run_arm.recover_unpublished_binding_cohort(
                    t2._recovery(t, core, dict(own)),
                    None, ["T01"], pin=pin)
            self.assertIs(got["pin_verified"], True)

    # 0126t3-3: an unknown checker (check_pass=None) whose
    # rollout is probe-eligible still sits in the pinned
    # firing denominator, so it needs the SAME affirmative
    # launch evidence as a known checker — in recovery,
    # preflight and final verification. Stripping
    # turn_context must refuse identically in all three.
    def test_unknown_checker_needs_launch_evidence_everywhere(self):
        helper = TestB7f6Findings()
        t2 = self._t2()
        with tempfile.TemporaryDirectory() as tmp:
            pin, core, _snap, _sha = t2._pin_core(tmp)
            fp = core["fingerprint_sha256"]
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            noev = helper._row(
                "T01", u1,
                self._stripped(helper, tmp, u1),
                attempt=1, check=None, pin_verified=True,
                config_fingerprint=fp)
            run_arm.annotate_probe_eligibility([dict(noev)])
            manifest = {"pin_verified": True,
                        "config_fingerprint": core, "arm": "before",
                        "model": "gpt-6.2-sol", "effort": "xhigh",
                        "rollout_selection":
                            {"probe_eligible_tasks": ["T01"]}}
            with self.assertRaises(SystemExit, msg="final verify"):
                run_arm.verify_manifest_config_matches_cohort(
                    manifest, [dict(noev)])
            with tempfile.TemporaryDirectory() as t:
                with self.assertRaises(SystemExit, msg="recovery"):
                    run_arm.recover_unpublished_binding_cohort(
                        t2._recovery(t, core, dict(noev)),
                        None, ["T01"], pin=pin)
            with self.assertRaises(SystemExit, msg="preflight"):
                run_arm.refuse_incompatible_retained_contributors(
                    [dict(noev)], ["T02"], core,
                    prior_fingerprint=core, replaceable_ids=set())
            # Positive control: unknown checker WITH protocol
            # turn_context evidence passes all three.
            u2 = "bbbbbbbb-0000-0000-0000-000000000002"
            ok = helper._row(
                "T01", u2,
                helper._rollout(
                    os.path.join(tmp, "ok"), u2, "T01",
                    extra_lines=self._ctx("danger-full-access")),
                attempt=1, check=None, pin_verified=True,
                config_fingerprint=fp)
            run_arm.verify_manifest_config_matches_cohort(
                manifest, [dict(ok)])
            run_arm.refuse_incompatible_retained_contributors(
                [dict(ok)], ["T02"], core, prior_fingerprint=core,
                replaceable_ids=set())
            with tempfile.TemporaryDirectory() as t:
                got = run_arm.recover_unpublished_binding_cohort(
                    t2._recovery(t, core, dict(ok)),
                    None, ["T01"], pin=pin)
            self.assertIs(got["pin_verified"], True)

    # 0126t3-4: a NEW row whose stamped settings contradict
    # the protocol stops the attempt immediately — before the
    # next launch and before any exclusive attempt record —
    # so the scratch stays recoverable to its last consistent
    # state instead of being poisoned by an attempt recovery
    # must refuse forever.
    def test_new_sandbox_contradiction_quarantines_recoverably(self):
        from unittest import mock
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            pin_path, live, scratch, _ch = \
                TestB7f6Turn8Findings()._prepare_pinned(tmp)
            uuids = {"T01": "aaaaaaaa-0000-0000-0000-000000000001",
                     "T02": "bbbbbbbb-0000-0000-0000-000000000002"}

            def launch(task, *a, **k):
                tid = task["id"]
                sandbox = ("workspace-write" if tid == "T01"
                           else "danger-full-access")
                path = helper._rollout(
                    os.path.join(tmp, "runs", tid), uuids[tid], tid,
                    extra_lines=self._ctx(sandbox))
                return {"id": tid, "thread_id": uuids[tid],
                        "rollout": path, "codex_exit": 0,
                        "check_pass": True, "seconds": 0}

            argv = ["run_arm.py", "--scratch", scratch, "--execute",
                    "--pin-file", pin_path,
                    "--live-codex-home", live,
                    "--only", "T01", "--only", "T02"]
            with mock.patch.object(run_arm, "run_one",
                                   side_effect=launch) as run_one, \
                    mock.patch.object(sys, "argv", argv):
                with self.assertRaises(SystemExit) as cm:
                    run_arm.main()
            self.assertIn("sandbox", str(cm.exception).lower())
            self.assertEqual(run_one.call_count, 1,
                             "T02 must never launch after T01's "
                             "contradiction is observed")
            attempts = os.path.join(scratch, "attempts")
            recorded = (os.listdir(attempts)
                        if os.path.isdir(attempts) else [])
            self.assertEqual(recorded, [],
                             "the invalid attempt is diagnostic "
                             "only, never a completed attempt "
                             "record recovery must merge or refuse")
            self.assertFalse(os.path.exists(
                os.path.join(scratch, "results.json")))
            # The scratch is recoverable as-is: recovery sees
            # its last consistent (empty) cohort, not a refusal.
            got = run_arm.recover_unpublished_binding_cohort(
                scratch, None, ["T01", "T02"])
            self.assertEqual(got["tasks"], [])
            self.assertEqual(got["recovered_attempts"], [])

    # 0126t3-5: preflight verifies plugin-cache completeness.
    # A cold live source establishes a stable, verified empty
    # tree (never "absent, will populate during T01"); an
    # interrupted/partial copy and a tree that lost a file
    # after freezing refuse BEFORE the first measured task.
    def test_cold_or_partial_plugin_cache_refuses_preflight(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            codex_home = os.path.join(tmp, "codex")
            os.makedirs(codex_home)
            # Cold source: stable empty frozen tree + marker.
            self.assertTrue(run_arm.freeze_plugin_skill_roots(
                codex_home, live))
            self.assertTrue(os.path.isdir(
                os.path.join(codex_home, "plugins")))
            run_arm.verify_plugin_cache_frozen(codex_home)
            # Partial pre-existing copy (interrupted freeze):
            live2 = os.path.join(tmp, "live2")
            for rel in ("a/SKILL.md", "b/SKILL.md"):
                p = os.path.join(live2, "plugins", "cache", rel)
                os.makedirs(os.path.dirname(p), exist_ok=True)
                open(p, "w").write("skill\n")
            codex2 = os.path.join(tmp, "codex2")
            partial = os.path.join(
                codex2, "plugins", "cache", "a", "SKILL.md")
            os.makedirs(os.path.dirname(partial))
            open(partial, "w").write("skill\n")
            with self.assertRaises(SystemExit):
                run_arm.freeze_plugin_skill_roots(codex2, live2)
            with self.assertRaises(SystemExit):
                run_arm.verify_plugin_cache_frozen(codex2)
            # Complete verified copy, then a lost file refuses.
            codex3 = os.path.join(tmp, "codex3")
            os.makedirs(codex3)
            self.assertTrue(run_arm.freeze_plugin_skill_roots(
                codex3, live2))
            run_arm.verify_plugin_cache_frozen(codex3)
            os.unlink(os.path.join(
                codex3, "plugins", "cache", "b", "SKILL.md"))
            with self.assertRaises(SystemExit):
                run_arm.verify_plugin_cache_frozen(codex3)
            # Main-entry preflight: a prepared scratch whose
            # frozen plugin tree lost a file refuses before T01.
            helper_pin = TestPinnedInputs()
            pin = helper_pin._pin(tmp, "A\n",
                                  {"s1/SKILL.md": "skill\n"})
            live4 = os.path.join(tmp, "live4")
            os.makedirs(os.path.join(live4, "skills", "s1"))
            open(os.path.join(live4, "AGENTS.md"), "w").write("A\n")
            open(os.path.join(live4, "skills", "s1", "SKILL.md"),
                 "w").write("skill\n")
            pskill = os.path.join(
                live4, "plugins", "cache", "mkt", "plug", "1.0",
                "skills", "pskill", "SKILL.md")
            os.makedirs(os.path.dirname(pskill))
            open(pskill, "w").write("plugin skill\n")
            scratch = os.path.join(tmp, "scratch")
            _h, ch = run_arm.prepare_home(
                scratch, live4, "/braind", "/bin/braind",
                "gpt-6.2-sol", "xhigh", True, [], pin_file=pin)
            os.unlink(os.path.join(
                ch, "plugins", "cache", "mkt", "plug", "1.0",
                "skills", "pskill", "SKILL.md"))
            argv = ["run_arm.py", "--scratch", scratch, "--execute",
                    "--pin-file", pin, "--live-codex-home", live4,
                    "--only", "T01"]
            with mock.patch.object(run_arm, "run_one") as run_one, \
                    mock.patch.object(sys, "argv", argv):
                with self.assertRaises(SystemExit) as cm:
                    run_arm.main()
            self.assertIn("plugin", str(cm.exception).lower())
            run_one.assert_not_called()


class TestClosing0126Turn4Findings(unittest.TestCase):
    # Review 0126 turn-4 (item 21). Each test below was written
    # to FAIL on the reviewed runner. F1 comparator stays
    # owner-blocked and untouched.

    def _t2(self):
        return TestClosing0126Turn2Findings()

    # 0126t4-1: an EMPTY published-copy map is absence of
    # evidence, never permission to treat a published terminal
    # failure as replaceable. When the manifest still declares
    # its digest view, eligible tasks and published-copy count,
    # the mapping is reconstructed from that view and verified
    # against its digest — or the retry refuses.
    def test_empty_published_map_keeps_terminal_failure_terminal(self):
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(os.path.join(scratch, "attempts"))
            u1, src, pub = self._t2()._published(tmp, scratch, helper)
            pub_home = os.path.dirname(os.path.dirname(
                os.path.dirname(pub)))

            def make_prior():
                row = helper._row("T01", u1, src, check=False)
                return row, {
                    "attempt": 1, "tasks": [row],
                    "probe_home": pub_home,
                    "rollout_selection": {
                        "probe_home_rollout_files": {},
                        "probe_home_rollout_count": 1,
                        "valid_rollout_tasks": ["T01"],
                        "probe_eligible_tasks": ["T01"]}}

            # The reviewer's replay: the published copy is
            # available in the declared view, the original
            # source is gone, only the map field was lost.
            row, prior = make_prior()
            os.unlink(src)
            run_arm.rebind_published_rollout_copies(
                prior, scratch=scratch)
            self.assertEqual(row["rollout"], pub)
            replaceable = run_arm.retry_replaceable_ids(
                [row], ["T01"])
            self.assertNotIn(
                "T01", replaceable,
                "an empty published-copy map must not make a "
                "published failure replaceable")
            u3 = "cccccccc-0000-0000-0000-000000000001"
            p3 = helper._rollout(tmp, u3, "T01")
            merged = run_arm.merge_attempt_rows(
                [row], [helper._row("T01", u3, p3, attempt=2,
                                     check=True)],
                ["T01"], replaceable_ids=replaceable)
            self.assertEqual(
                [(r["attempt"], r["check_pass"])
                 for r in merged["selected"]], [(1, False)])
            # With the declared view's bytes unverifiable, the
            # retry refuses instead of falling back to any
            # mutable-source binding.
            row2, prior2 = make_prior()
            with open(pub, "a") as f:
                f.write('{"type":"tampered"}\n')
            with self.assertRaises(SystemExit) as cm:
                run_arm.rebind_published_rollout_copies(
                    prior2, scratch=scratch)
            self.assertIn("published", str(cm.exception).lower())
            self.assertEqual(row2["rollout"], src)

    # 0126t4-2: final pin verification reads only the staged
    # (published) bytes. A retained unknown-checker row whose
    # SOURCE rollout records protocol launch settings but
    # whose staged copy does not cannot join a pinned
    # selection, because recovery could never reproduce its
    # certification from the published view.
    def test_final_pin_verification_reads_staged_bytes_only(self):
        from unittest import mock
        helper = TestB7f6Findings()
        t2 = self._t2()
        with tempfile.TemporaryDirectory() as tmp:
            _pin, core, _snap, _sha = t2._pin_core(tmp)
            fp = core["fingerprint_sha256"]
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            src = helper._rollout(tmp, u1, "T01", work=True)
            manifest = {"pin_verified": True,
                        "config_fingerprint": core,
                        "arm": "before", "model": "gpt-6.2-sol",
                        "effort": "xhigh"}
            real_copy = shutil.copyfile

            def strip_on_stage(s, d):
                if ".staging-" in str(d):
                    keep = [ln for ln in open(s).read().splitlines()
                            if '"turn_context"' not in ln]
                    with open(d, "w") as f:
                        f.write("\n".join(keep) + "\n")
                else:
                    real_copy(s, d)

            def fresh_row():
                row = helper._row(
                    "T01", u1, src, check=None, pin_verified=True,
                    config_fingerprint=fp)
                run_arm.annotate_probe_eligibility([row])
                self.assertTrue(row["eligible"])
                return row

            # Control: staged bytes carrying the source's
            # evidence certify.
            run_arm.build_probe_home_and_selection(
                scratch, [fresh_row()], live, order=["T01"],
                manifest=dict(manifest))
            with mock.patch.object(shutil, "copyfile",
                                   strip_on_stage):
                with self.assertRaises(SystemExit) as cm:
                    run_arm.build_probe_home_and_selection(
                        scratch, [fresh_row()], live,
                        order=["T01"], manifest=dict(manifest))
            self.assertIn("sandbox", str(cm.exception).lower())
            # Independently persisted per-launch settings still
            # certify a staged copy without turn_context.
            row = fresh_row()
            row["launch_settings"] = _good_launch_settings()
            with mock.patch.object(shutil, "copyfile",
                                   strip_on_stage):
                run_arm.build_probe_home_and_selection(
                    scratch, [row], live, order=["T01"],
                    manifest=dict(manifest))

    # 0126t4-3a: recovery installs a restored published copy
    # only after its bytes pass digest verification in private
    # staging. A source append during copying refuses with
    # the published view untouched, so restoring the correct
    # source bytes makes the retry succeed.
    def test_failed_restore_leaves_published_view_untouched(self):
        from unittest import mock
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(os.path.join(scratch, "attempts"))
            u1, src, pub = self._t2()._published(tmp, scratch, helper)

            def make_prior():
                row = helper._row(
                    "T01", u1, pub, check=False, rollout_source=src,
                    rollout_from_published_copy=True)
                return row, {"attempt": 1, "tasks": [row],
                             "rollout_selection": {
                                 "probe_home_rollout_files":
                                     {"T01": pub}}}

            os.unlink(pub)
            real_copy = shutil.copyfile

            def appending_copy(s, d):
                real_copy(s, d)
                with open(d, "a") as f:
                    f.write('{"type":"appended-during-copy"}\n')

            _row, prior = make_prior()
            with mock.patch.object(shutil, "copyfile",
                                   appending_copy):
                with self.assertRaises(SystemExit):
                    run_arm.rebind_published_rollout_copies(
                        prior, scratch=scratch)
            self.assertFalse(
                os.path.exists(pub),
                "an unverified restore must never be installed "
                "at the published path readers see")
            row, prior = make_prior()
            run_arm.rebind_published_rollout_copies(
                prior, scratch=scratch)
            self.assertEqual(row["rollout"], pub)
            self.assertEqual(open(pub, "rb").read(),
                             open(src, "rb").read())

    # 0126t4-3b: fresh staging requires every staged content
    # hash to succeed before a view is installed. A hash-read
    # error refuses and leaves no digest-named view behind
    # (a digest computed over an UNREADABLE placeholder named
    # a view no later retry could verify).
    def test_staged_hash_failure_installs_no_view(self):
        from unittest import mock
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            src = helper._rollout(tmp, u1, "T01")
            rows = [helper._row("T01", u1, src, check=True)]
            real = run_arm.sha256_file

            def flaky(path):
                if ".staging-" in str(path):
                    raise OSError("hash read denied")
                return real(path)

            with mock.patch.object(run_arm, "sha256_file", flaky):
                with self.assertRaises(SystemExit) as cm:
                    run_arm.build_probe_home(
                        scratch, rows, live, order=["T01"])
            self.assertIn("hash", str(cm.exception).lower())
            homes = os.path.join(scratch, "probe-homes")
            installed = (os.listdir(homes)
                         if os.path.isdir(homes) else [])
            self.assertEqual(installed, [],
                             "no view may be installed from "
                             "unhashed staged bytes")

    # 0126t4-4: recovery derives the arm boundary from the
    # locked scratch even when its sessions directories are
    # missing (partial restore). Dropping the boundary let
    # another arm's retained rollout certify a legacy pinned
    # row with no recorded repo or persisted settings.
    def test_recovery_missing_sessions_dirs_keeps_boundary(self):
        helper = TestB7f6Findings()
        t2 = self._t2()
        with tempfile.TemporaryDirectory() as tmp:
            pin, core, _snap, _sha = t2._pin_core(tmp)
            fp = core["fingerprint_sha256"]
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            foreign = helper._rollout(
                os.path.join(tmp, "other-arm", "sessions"), u1,
                "T01",
                extra_lines=t2._ctx("danger-full-access"))
            legacy = helper._row(
                "T01", u1, foreign, attempt=1, check=True,
                pin_verified=True, config_fingerprint=fp)
            with tempfile.TemporaryDirectory() as t:
                scratch = t2._recovery(t, core, dict(legacy))
                os.makedirs(os.path.join(
                    scratch, "home", ".codex"))
                # Both sessions directories stay absent.
                with self.assertRaises(SystemExit) as cm:
                    run_arm.recover_unpublished_binding_cohort(
                        scratch, None, ["T01"], pin=pin)
            self.assertTrue(any(
                w in str(cm.exception).lower()
                for w in ("sandbox", "evidence", "certify")))
            # Positive control: independent persisted verified
            # settings certify without any sessions tree.
            with tempfile.TemporaryDirectory() as t:
                ok = dict(legacy,
                          launch_settings=_good_launch_settings())
                scratch = t2._recovery(t, core, ok)
                os.makedirs(os.path.join(
                    scratch, "home", ".codex"))
                got = run_arm.recover_unpublished_binding_cohort(
                    scratch, None, ["T01"], pin=pin)
            self.assertIs(got["pin_verified"], True)

    # 0126t4-5: the empty plugin-cache marker freezes content
    # from creation, including the first launch. A writable
    # empty tree passes preflight today while Codex populates
    # it during T01 (retained BEFORE: T01 zero plugin roots,
    # T02-T10 five); population must be impossible, and a
    # writable empty tree must not verify.
    def test_empty_plugin_cache_frozen_from_creation(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            codex_home = os.path.join(tmp, "codex")
            os.makedirs(codex_home)
            self.assertTrue(run_arm.freeze_plugin_skill_roots(
                codex_home, live))
            plugins = os.path.join(codex_home, "plugins")
            run_arm.verify_plugin_cache_frozen(codex_home)
            # Exercise first-launch population: it must fail.
            with self.assertRaises(PermissionError):
                os.makedirs(os.path.join(
                    plugins, "cache", "mkt", "plug"))
            # A writable empty tree (the reviewed state) does
            # not pass preflight.
            os.chmod(plugins, 0o755)
            with self.assertRaises(SystemExit) as cm:
                run_arm.verify_plugin_cache_frozen(codex_home)
            self.assertIn("plugin", str(cm.exception).lower())
            os.chmod(plugins, 0o555)

    # 0126t4-6: the completeness marker is compatible with
    # unchanged scratches from the previous runner. When the
    # current plugin files match the retained execute snapshot
    # tied to the measured attempt, verification establishes
    # the marker and proceeds; insufficient or contradicting
    # historical evidence refuses without writing one.
    def test_older_scratch_marker_established_from_snapshot(self):
        from unittest import mock
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            codex_home = os.path.join(scratch, "home", ".codex")
            pskill = os.path.join(
                codex_home, "plugins", "cache", "mkt", "plug",
                "1.0", "skills", "pskill", "SKILL.md")
            os.makedirs(os.path.dirname(pskill))
            open(pskill, "w").write("plugin skill\n")
            open(os.path.join(codex_home, "config.toml"),
                 "w").write('sandbox_mode = "danger-full-access"\n')
            snap = run_arm.snapshot_codex_home(codex_home)
            with open(os.path.join(
                    scratch, "execute-snapshot.json"), "w") as f:
                json.dump(snap, f)
            # The measured attempt that snapshot belongs to
            # (0126 t5-4): migration requires the link.
            _core = run_arm.attempt_config_fingerprint(
                False, snap, "before", "gpt-6.2-sol", "xhigh")
            os.makedirs(os.path.join(scratch, "attempts"))
            with open(os.path.join(
                    scratch, "attempts", "attempt-001.json"),
                    "w") as f:
                json.dump(
                    {"attempt": 1, "task_ids": [],
                     "pin_verified": False,
                     "config_fingerprint": _core, "tasks": []}, f)
            marker = os.path.join(codex_home, "plugins-frozen.json")
            self.assertFalse(os.path.exists(marker))
            # Direct verification without the retained snapshot
            # still refuses (a partial tree proves nothing).
            with self.assertRaises(SystemExit):
                run_arm.verify_plugin_cache_frozen(codex_home)
            run_arm.verify_plugin_cache_frozen(
                codex_home, scratch=scratch, live_codex=live)
            self.assertTrue(
                os.path.isfile(marker),
                "a snapshot-matching older tree establishes "
                "its marker instead of locking the retry out")
            # Drift against the snapshot refuses and writes no
            # new marker over the established one.
            before = open(marker).read()
            open(pskill, "w").write("drifted\n")
            os.unlink(marker)
            with self.assertRaises(SystemExit):
                run_arm.verify_plugin_cache_frozen(
                    codex_home, scratch=scratch, live_codex=live)
            self.assertFalse(os.path.exists(marker))
            self.assertNotEqual(before, "")
            # Main path: a complete older prepared scratch
            # (marker deleted to simulate the previous runner,
            # retained snapshot intact, measured state present)
            # executes its retry instead of refusing pre-T01.
            helper_pin = TestPinnedInputs()
            pin = helper_pin._pin(tmp, "A\n",
                                  {"s1/SKILL.md": "skill\n"})
            live4 = os.path.join(tmp, "live4")
            os.makedirs(os.path.join(live4, "skills", "s1"))
            open(os.path.join(live4, "AGENTS.md"), "w").write("A\n")
            open(os.path.join(live4, "skills", "s1", "SKILL.md"),
                 "w").write("skill\n")
            lp = os.path.join(
                live4, "plugins", "cache", "mkt", "plug", "1.0",
                "skills", "pskill", "SKILL.md")
            os.makedirs(os.path.dirname(lp))
            open(lp, "w").write("plugin skill\n")
            scratch4 = os.path.join(tmp, "scratch4")
            _h, ch4 = run_arm.prepare_home(
                scratch4, live4, "/braind", "/bin/braind",
                "gpt-6.2-sol", "xhigh", True, [], pin_file=pin)
            os.unlink(os.path.join(ch4, "plugins-frozen.json"))
            snap4 = run_arm.snapshot_codex_home(ch4)
            with open(os.path.join(
                    scratch4, "execute-snapshot.json"), "w") as f:
                json.dump(snap4, f)
            # The published measured attempt naming that
            # snapshot (0126 t5-4): an unlinked snapshot can
            # no longer establish the marker.
            core4 = run_arm.attempt_config_fingerprint(
                False, snap4, "before", "gpt-6.2-sol", "xhigh")
            with open(os.path.join(
                    scratch4, "results.json"), "w") as f:
                json.dump(
                    {"attempt": 1, "tasks": [],
                     "pin_verified": False,
                     "config_fingerprint": core4,
                     "active_layer":
                         run_arm._active_layer_from_fingerprint(
                             core4)}, f)
            os.makedirs(os.path.join(scratch4, "attempts"))
            open(os.path.join(scratch4, "attempts", ".keep"),
                 "w").write("")
            argv = ["run_arm.py", "--scratch", scratch4,
                    "--execute", "--pin-file", pin,
                    "--live-codex-home", live4, "--only", "T01"]
            with mock.patch.object(
                    run_arm, "run_one",
                    side_effect=lambda t, *a, **k:
                    {"id": t["id"], "thread_id": None,
                     "rollout": None, "codex_exit": 0,
                     "check_pass": False, "seconds": 0}), \
                    mock.patch.object(sys, "argv", argv):
                self.assertEqual(run_arm.main(), 0)
            self.assertTrue(os.path.isfile(
                os.path.join(ch4, "plugins-frozen.json")))

    # 0126t4-7: the sandbox quarantine applies only to pinned
    # scope. An explicitly unpinned (--no-pin) diagnostic that
    # records workspace-write keeps its settings and its
    # non-comparable result instead of aborting after spending
    # its first task (the retained pilot's documented path).
    def test_unpinned_diagnostic_survives_sandbox_contradiction(self):
        from unittest import mock
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            _h, codex_home = run_arm.prepare_home(
                scratch, live, "/braind", "/bin/braind",
                "gpt-6.2-sol", "xhigh", False, [], pin_file=False)
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"

            def launch(task, *a, **k):
                path = helper._rollout(
                    os.path.join(codex_home, "sessions"), u1,
                    task["id"],
                    extra_lines=self._t2()._ctx("workspace-write"))
                return {"id": task["id"], "thread_id": u1,
                        "rollout": path, "codex_exit": 0,
                        "check_pass": True, "seconds": 0}

            argv = ["run_arm.py", "--scratch", scratch, "--execute",
                    "--no-pin", "--live-codex-home", live,
                    "--only", "T01"]
            with mock.patch.object(run_arm, "run_one",
                                   side_effect=launch) as run_one, \
                    mock.patch.object(sys, "argv", argv):
                self.assertEqual(run_arm.main(), 0)
            self.assertEqual(run_one.call_count, 1)
            results = json.load(open(
                os.path.join(scratch, "results.json")))
            self.assertIs(results["pin_verified"], False)
            row = results["tasks"][0]
            self.assertIs(row["check_pass"], True)
            self.assertIn(
                "workspace-write",
                row.get("launch_settings", {}).get(
                    "sandbox_policies", []),
                "the unpinned diagnostic preserves its own "
                "recorded settings")


class TestClosing0126Turn5Findings(unittest.TestCase):
    # Review 0126 turn-5 (item 21). Each test below was
    # written to FAIL on the reviewed runner. F1 comparator
    # stays owner-blocked and untouched.

    def _t2(self):
        return TestClosing0126Turn2Findings()

    def _published2(self, tmp, scratch, helper):
        u1 = "aaaaaaaa-0000-0000-0000-000000000001"
        u2 = "bbbbbbbb-0000-0000-0000-000000000002"
        src1 = helper._rollout(os.path.join(tmp, "s1"), u1, "T01")
        src2 = helper._rollout(os.path.join(tmp, "s2"), u2, "T02")
        probe = [helper._row("T01", u1, src1, check=False),
                 helper._row("T02", u2, src2, check=True)]
        digest = run_arm._published_selection_digest(
            {"tasks": probe}, {"T01": src1, "T02": src2})
        self.assertIsNotNone(digest)
        pubs = {}
        for tid, src in (("T01", src1), ("T02", src2)):
            pub = os.path.join(scratch, "probe-homes", digest,
                               ".codex", "sessions",
                               os.path.basename(src))
            os.makedirs(os.path.dirname(pub), exist_ok=True)
            shutil.copyfile(src, pub)
            pubs[tid] = pub
        home = os.path.join(scratch, "probe-homes", digest)
        return (u1, src1), (u2, src2), pubs, home

    # 0126t5-1: a NONEMPTY but partial published-copy map is
    # judged against the manifest's declared view, digest,
    # task ids and count exactly as an empty one. A null or
    # missing entry reconstructs from the declared view; an
    # entry naming a DIFFERENT (older) view refuses. Partial
    # evidence never makes a published failure replaceable.
    def test_partial_published_map_never_upgrades_failure(self):
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            # The reviewer's exact replay: one published
            # failure, its source deleted, map {"T01": null}.
            scratch1 = os.path.join(tmp, "scratch1")
            os.makedirs(os.path.join(scratch1, "attempts"))
            u, src, pub = self._t2()._published(
                tmp, scratch1, helper)
            home1 = os.path.dirname(os.path.dirname(
                os.path.dirname(pub)))
            row1 = helper._row("T01", u, src, check=False)
            prior1 = {"attempt": 1, "tasks": [row1],
                      "probe_home": home1,
                      "rollout_selection": {
                          "probe_home_rollout_files":
                              {"T01": None},
                          "probe_home_rollout_count": 1,
                          "valid_rollout_tasks": ["T01"],
                          "probe_eligible_tasks": ["T01"]}}
            os.unlink(src)
            run_arm.rebind_published_rollout_copies(
                prior1, scratch=scratch1)
            self.assertEqual(row1["rollout"], pub)
            replaceable1 = run_arm.retry_replaceable_ids(
                [row1], ["T01"])
            self.assertNotIn("T01", replaceable1)
            u9 = "dddddddd-0000-0000-0000-000000000009"
            p9 = helper._rollout(
                os.path.join(tmp, "retry"), u9, "T01")
            merged1 = run_arm.merge_attempt_rows(
                [row1], [helper._row("T01", u9, p9, attempt=2,
                                     check=True)],
                ["T01"], replaceable_ids=replaceable1)
            self.assertEqual(
                [(r["attempt"], r["check_pass"])
                 for r in merged1["selected"]], [(1, False)])
            scratch = os.path.join(tmp, "scratch")
            os.makedirs(os.path.join(scratch, "attempts"))
            (u1, src1), (u2, src2), pubs, home = \
                self._published2(tmp, scratch, helper)

            def make_prior(mapping):
                rows = [helper._row("T01", u1, src1, check=False),
                        helper._row("T02", u2, src2, check=True)]
                return rows, {
                    "attempt": 1, "tasks": rows,
                    "probe_home": home,
                    "rollout_selection": {
                        "probe_home_rollout_files": mapping,
                        "probe_home_rollout_count": 2,
                        "valid_rollout_tasks": ["T01", "T02"],
                        "probe_eligible_tasks": ["T01", "T02"]}}

            # The immutable copy is present, its source is
            # gone, and the map names T01 as null.
            os.unlink(src1)
            for mapping in ({"T01": None, "T02": pubs["T02"]},
                            {"T02": pubs["T02"]}):
                rows, prior = make_prior(dict(mapping))
                run_arm.rebind_published_rollout_copies(
                    prior, scratch=scratch)
                self.assertEqual(
                    rows[0]["rollout"], pubs["T01"],
                    "a partial map must reconstruct the missing "
                    "entry from the declared view")
                replaceable = run_arm.retry_replaceable_ids(
                    rows, ["T01", "T02"])
                self.assertNotIn("T01", replaceable)
                u3 = "cccccccc-0000-0000-0000-000000000001"
                p3 = helper._rollout(tmp, u3, "T01")
                merged = run_arm.merge_attempt_rows(
                    rows, [helper._row("T01", u3, p3, attempt=2,
                                       check=True)],
                    ["T01", "T02"], replaceable_ids=replaceable)
                self.assertEqual(
                    [(r["id"], r["attempt"], r["check_pass"])
                     for r in merged["selected"]],
                    [("T01", 1, False), ("T02", 1, True)])
            # A valid OLDER same-arm map (T02 alone, its own
            # digest view) does not verify against the newer
            # two-task view the manifest declares: refuse,
            # leaving rows untouched.
            old_digest = run_arm._published_selection_digest(
                {"tasks": [helper._row("T02", u2, src2,
                                       check=True)]},
                {"T02": src2})
            self.assertIsNotNone(old_digest)
            old_pub = os.path.join(
                scratch, "probe-homes", old_digest, ".codex",
                "sessions", os.path.basename(src2))
            os.makedirs(os.path.dirname(old_pub))
            shutil.copyfile(src2, old_pub)
            rows, prior = make_prior({"T02": old_pub})
            with self.assertRaises(SystemExit) as cm:
                run_arm.rebind_published_rollout_copies(
                    prior, scratch=scratch)
            self.assertIn("published", str(cm.exception).lower())
            self.assertEqual(rows[0]["rollout"], src1)
            self.assertEqual(rows[1]["rollout"], src2)

    # 0126t5-2: pruning a staged copy never erases its
    # sandbox contradiction. Source and persisted launch
    # settings are valid, but the staged copy records
    # workspace-write: its known checker still counts toward
    # task_success, so pinned publication must refuse.
    def test_staged_sandbox_contradiction_survives_pruning(self):
        from unittest import mock
        helper = TestB7f6Findings()
        with tempfile.TemporaryDirectory() as tmp:
            _pin, core, _snap, _sha = self._t2()._pin_core(tmp)
            fp = core["fingerprint_sha256"]
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            scratch = os.path.join(tmp, "scratch")
            u1 = "aaaaaaaa-0000-0000-0000-000000000001"
            src = helper._rollout(tmp, u1, "T01", work=True)
            row = helper._row(
                "T01", u1, src, check=True, pin_verified=True,
                config_fingerprint=fp,
                launch_settings=_good_launch_settings())
            run_arm.annotate_probe_eligibility([row])
            self.assertTrue(row["eligible"])
            manifest = {"pin_verified": True,
                        "config_fingerprint": core,
                        "arm": "before", "model": "gpt-6.2-sol",
                        "effort": "xhigh"}
            real_copy = shutil.copyfile

            def contradict_on_stage(s, d):
                if ".staging-" in str(d):
                    with open(d, "w") as f:
                        f.write(open(s).read().replace(
                            "danger-full-access",
                            "workspace-write"))
                else:
                    real_copy(s, d)

            with mock.patch.object(shutil, "copyfile",
                                   contradict_on_stage):
                with self.assertRaises(SystemExit) as cm:
                    run_arm.build_probe_home_and_selection(
                        scratch, [row], live, order=["T01"],
                        manifest=dict(manifest))
            self.assertIn("sandbox", str(cm.exception).lower())

    def _plugin_scratch(self, tmp, name, plugin_files=None,
                        link_attempt=True, snap_mutate=None):
        # A markerless plugin tree plus the retained execute
        # snapshot a pre-marker runner left behind.
        scratch = os.path.join(tmp, name)
        codex_home = os.path.join(scratch, "home", ".codex")
        os.makedirs(os.path.join(codex_home, "plugins"),
                    exist_ok=True)
        for rel, text in (plugin_files or {}).items():
            p = os.path.join(codex_home, "plugins", rel)
            os.makedirs(os.path.dirname(p), exist_ok=True)
            with open(p, "w") as f:
                f.write(text)
        with open(os.path.join(codex_home, "config.toml"),
                  "w") as f:
            f.write('sandbox_mode = "danger-full-access"\n')
        snap = run_arm.snapshot_codex_home(codex_home)
        doc = snap_mutate(dict(snap)) if snap_mutate else snap
        with open(os.path.join(
                scratch, "execute-snapshot.json"), "w") as f:
            json.dump(doc, f)
        if link_attempt:
            core = run_arm.attempt_config_fingerprint(
                False, snap, "before", "gpt-6.2-sol", "xhigh")
            attempts = os.path.join(scratch, "attempts")
            os.makedirs(attempts, exist_ok=True)
            with open(os.path.join(
                    attempts, "attempt-001.json"), "w") as f:
                json.dump(
                    {"attempt": 1, "task_ids": ["T01"],
                     "pin_verified": False,
                     "config_fingerprint": core,
                     "tasks": [{"id": "T01"}]}, f)
        live = os.path.join(tmp, name + "-live")
        os.makedirs(live, exist_ok=True)
        return scratch, codex_home, snap, live

    # 0126t5-3: marker migration writes only inside the
    # locked scratch. A plugin tree linked to another arm
    # refuses before any fingerprint, chmod or marker write
    # can touch that arm's directory.
    def test_plugin_migration_refuses_tree_outside_scratch(self):
        with tempfile.TemporaryDirectory() as tmp:
            scratch, codex_home, _snap, live = \
                self._plugin_scratch(tmp, "scratch")
            plugins = os.path.join(codex_home, "plugins")
            os.rmdir(plugins)
            other = os.path.join(tmp, "other-arm", "plugins")
            os.makedirs(other)
            os.chmod(other, 0o755)
            os.symlink(other, plugins)
            marker = os.path.join(codex_home,
                                   "plugins-frozen.json")
            with self.assertRaises(SystemExit) as cm:
                run_arm.verify_plugin_cache_frozen(
                    codex_home, scratch=scratch, live_codex=live)
            self.assertIn("outside", str(cm.exception).lower())
            self.assertEqual(
                os.stat(other).st_mode & 0o777, 0o755,
                "migration must not chmod another arm's tree")
            self.assertFalse(os.path.exists(marker))

    # 0126t5-4: a retained snapshot establishes the marker
    # only when it is verifiable (its file map recomputes to
    # a recorded aggregate) AND tied to a measured attempt
    # (an attempt record whose fingerprint core names that
    # snapshot). Absent either, the scratch stays untouched.
    def test_plugin_migration_requires_attempt_linked_snapshot(self):
        files = {"cache/mkt/plug/1.0/skills/pskill/SKILL.md":
                 "plugin skill\n"}
        with tempfile.TemporaryDirectory() as tmp:
            # Control: complete, attempt-linked snapshot.
            scratch, codex_home, _s, live = self._plugin_scratch(
                tmp, "linked", plugin_files=files)
            run_arm.verify_plugin_cache_frozen(
                codex_home, scratch=scratch, live_codex=live)
            self.assertTrue(os.path.isfile(os.path.join(
                codex_home, "plugins-frozen.json")))
            # A document with only the current plugin file
            # map: no aggregate, no attempt reference.
            def files_only(snap):
                return {"files": snap["files"]}
            scratch, codex_home, _s, live = self._plugin_scratch(
                tmp, "filesonly", plugin_files=files,
                link_attempt=False, snap_mutate=files_only)
            with self.assertRaises(SystemExit):
                run_arm.verify_plugin_cache_frozen(
                    codex_home, scratch=scratch, live_codex=live)
            self.assertFalse(os.path.exists(os.path.join(
                codex_home, "plugins-frozen.json")),
                "an unlinked snapshot must not establish a "
                "marker")
            # A self-consistent snapshot no measured attempt
            # names is still not historical evidence.
            scratch, codex_home, _s, live = self._plugin_scratch(
                tmp, "unlinked", plugin_files=files,
                link_attempt=False)
            with self.assertRaises(SystemExit):
                run_arm.verify_plugin_cache_frozen(
                    codex_home, scratch=scratch, live_codex=live)
            self.assertFalse(os.path.exists(os.path.join(
                codex_home, "plugins-frozen.json")))

    # 0126t5-5: the migration comparison uses the historical
    # snapshot writer's file-selection rules. Python
    # bytecode under __pycache__ — excluded by that writer —
    # does not change the historical tree's identity; the
    # current-format marker is established after the
    # writer-rules comparison succeeds.
    def test_plugin_migration_ignores_historical_bytecode(self):
        files = {"cache/mkt/plug/1.0/skills/pskill/SKILL.md":
                 "plugin skill\n",
                 "cache/mkt/plug/1.0/tests/test_plug.py":
                 "def test_plug():\n    pass\n"}
        with tempfile.TemporaryDirectory() as tmp:
            scratch, codex_home, snap, live = \
                self._plugin_scratch(tmp, "scratch",
                                     plugin_files=files)
            pyc = os.path.join(
                codex_home, "plugins", "cache", "mkt", "plug",
                "1.0", "tests", "__pycache__",
                "test_plug.cpython-312.pyc")
            os.makedirs(os.path.dirname(pyc))
            with open(pyc, "wb") as f:
                f.write(b"\x6f\x0d\x0d\x0aderived-bytecode")
            run_arm.verify_plugin_cache_frozen(
                codex_home, scratch=scratch, live_codex=live)
            marker = json.load(open(os.path.join(
                codex_home, "plugins-frozen.json")))
            measured = [r for r in snap["files"]
                        if r.startswith("plugins/")]
            self.assertEqual(marker["file_count"],
                             len(measured) + 1)

    # 0126t5-6: an empty frozen cache is proven structurally
    # at freeze time: a read-only plugin root containing a
    # WRITABLE cache child can still be populated during
    # T01, so verification refuses it; migration freezes
    # every descendant directory, not only the root.
    def test_empty_plugin_cache_descendants_frozen(self):
        with tempfile.TemporaryDirectory() as tmp:
            live = os.path.join(tmp, "live")
            os.makedirs(live)
            codex_home = os.path.join(tmp, "codex")
            cache = os.path.join(codex_home, "plugins", "cache")
            os.makedirs(cache)
            plugins = os.path.dirname(cache)
            run_arm._write_plugins_frozen_marker(
                codex_home, live, "test fixture")
            os.chmod(cache, 0o755)
            os.chmod(plugins, 0o555)
            try:
                with self.assertRaises(SystemExit) as cm:
                    run_arm.verify_plugin_cache_frozen(codex_home)
                self.assertIn("plugin",
                              str(cm.exception).lower())
            finally:
                os.chmod(plugins, 0o755)
            # Migration freezes the whole empty tree.
            scratch, codex2, _s, live2 = self._plugin_scratch(
                tmp, "scratch2")
            cache2 = os.path.join(codex2, "plugins", "cache")
            os.makedirs(cache2)
            os.chmod(cache2, 0o755)
            plugins2 = os.path.dirname(cache2)
            try:
                run_arm.verify_plugin_cache_frozen(
                    codex2, scratch=scratch, live_codex=live2)
                self.assertEqual(
                    os.stat(cache2).st_mode & 0o222, 0,
                    "migration must freeze writable cache "
                    "descendants, not only the plugin root")
                self.assertEqual(
                    os.stat(plugins2).st_mode & 0o222, 0)
            finally:
                os.chmod(plugins2, 0o755)
                os.chmod(cache2, 0o755)
            # First-launch freeze: copying a live EMPTY tree
            # with an existing cache child freezes that child
            # at freeze time, before any measured task.
            live3 = os.path.join(tmp, "live3")
            os.makedirs(os.path.join(live3, "plugins", "cache"))
            codex3 = os.path.join(tmp, "codex3")
            os.makedirs(codex3)
            self.assertTrue(run_arm.freeze_plugin_skill_roots(
                codex3, live3))
            cache3 = os.path.join(codex3, "plugins", "cache")
            plugins3 = os.path.dirname(cache3)
            try:
                run_arm.verify_plugin_cache_frozen(codex3)
                self.assertEqual(
                    os.stat(cache3).st_mode & 0o222, 0)
            finally:
                os.chmod(plugins3, 0o755)
                os.chmod(cache3, 0o755)


if __name__ == "__main__":
    unittest.main()
