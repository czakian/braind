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
                "gpt-6.2-sol", "xhigh", False, [])
            cfg = open(os.path.join(codex_home, "config.toml")).read()
            self.assertIn('sandbox_mode = "danger-full-access"', cfg)
            self.assertIn("[mcp_servers.brains]", cfg)
            self.assertEqual(cfg.count("[mcp_servers."), 2)  # brains + its env


if __name__ == "__main__":
    unittest.main()
