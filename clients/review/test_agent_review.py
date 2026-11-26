#!/usr/bin/env python3
"""Offline round trip of agent-review against fake codex/claude/agy/muse CLIs.

Each fake logs its argv, its prompt and whether the calling session's
CLAUDECODE leaked, then replies QUESTIONS on the first turn and COMPLETE once
it sees the author's answer. The test checks what a real review depends on:
the brains reach the prompt, each harness resumes the session turn 1 opened,
the status trailer is parsed, overrides apply, and failures are reported.

    python3 clients/review/test_agent_review.py
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

RUNNER = Path(__file__).resolve().parent / "agent-review"

FAKE = textwrap.dedent(r'''
    #!/usr/bin/env python3
    import json, os, sys
    harness = os.path.basename(sys.argv[0])
    argv = sys.argv[1:]
    def opt_early(name):
        return argv[argv.index(name) + 1] if name in argv else None
    if harness == "agy":
        prompt = next(a for a in argv if a.startswith("--print="))[len("--print="):]
    elif harness == "muse":
        prompt = open(opt_early("--prompt-file")).read()
    else:
        prompt = sys.stdin.read()
    with open(os.environ["FAKE_LOG"], "a") as log:
        log.write(json.dumps({"harness": harness, "argv": argv, "prompt": prompt,
                              "claudecode": "CLAUDECODE" in os.environ}) + "\n")
    if os.environ.get("FAKE_FAIL") == harness:
        print("boom", file=sys.stderr); sys.exit(7)
    answered = "Message from the author" in prompt
    reply = (json.dumps({"schema": "agent-review/result@1", "status": "complete",
                         "verdict": "ready", "summary": "ok", "questions": [],
                         "findings": [], "verified": ["fake"], "not_verified": [],
                         "knowledge_base_notes": {"records_consulted": [], "proposed_records": []}})
             if answered else
             json.dumps({"schema": "agent-review/result@1", "status": "questions",
                         "verdict": None, "summary": "need one answer",
                         "questions": [{"id": "q1", "question": "Which interval?",
                                        "changes": "bounds the finding"}],
                         "findings": [], "verified": [], "not_verified": [],
                         "knowledge_base_notes": {"records_consulted": [], "proposed_records": []}}))
    def opt(name):
        return argv[argv.index(name) + 1] if name in argv else None
    if harness == "codex":
        thread = argv[argv.index("-") - 1] if "resume" in argv else "thread-1"
        print(json.dumps({"type": "thread.started", "thread_id": thread}))
        open(opt("-o"), "w").write(reply)
    elif harness == "claude":
        print(json.dumps({"is_error": False, "result": reply,
                          "session_id": opt("--session-id") or opt("--resume")}))
    elif harness == "muse":
        print(json.dumps({"payload_type": "run.terminal.completed",
                          "stream": {"kind": "session", "id": opt("--session-id")},
                          "payload": {"terminal": "completed", "text": reply}}))
    else:
        print(json.dumps({"status": "SUCCESS", "response": reply,
                          "conversation_id": opt("--conversation") or "conv-1"}))
''').lstrip()


class AgentReviewTest(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="agent-review-test-"))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        bin_dir = self.tmp / "bin"
        bin_dir.mkdir()
        for name in ("codex", "claude", "agy", "muse"):
            fake = bin_dir / name
            fake.write_text(FAKE)
            fake.chmod(0o755)
        self.log = self.tmp / "calls.jsonl"
        self.env = {**os.environ, "PATH": f"{bin_dir}:{os.environ['PATH']}",
                    "AGENT_REVIEW_STATE": str(self.tmp / "state"),
                    "FAKE_LOG": str(self.log), "CLAUDECODE": "1"}
        self.env.pop("FAKE_FAIL", None)

    def run_cli(self, *args, stdin="", env=None):
        return subprocess.run([sys.executable, str(RUNNER), *args], input=stdin, text=True,
                              capture_output=True, env=env or self.env, cwd=self.tmp)

    def calls(self):
        return [json.loads(line) for line in self.log.read_text().splitlines()]

    def field(self, out, name):
        return next(l.split(":", 1)[1].strip() for l in out.splitlines() if l.startswith(name + ":"))

    def round_trip(self, reviewer, *extra):
        start = self.run_cli("start", "--reviewer", reviewer, "--brains", "proj_brain,skills/",
                             *extra, stdin="Review clamp.py.")
        self.assertEqual(start.returncode, 0, start.stderr + start.stdout)
        self.assertIn("review-status: QUESTIONS", start.stdout)
        rid = self.field(start.stdout, "review-id")
        reply = self.run_cli("reply", rid, stdin="1. [-180, 180).")
        self.assertEqual(reply.returncode, 0, reply.stderr + reply.stdout)
        self.assertIn("review-status: COMPLETE", reply.stdout)
        first, second = self.calls()
        self.assertIn('brains: ["proj_brain", "skills/"]', first["prompt"])
        self.assertIn("# Brief from the author\n\nReview clamp.py.", first["prompt"])
        self.assertIn("1. [-180, 180).", second["prompt"])
        self.assertFalse(first["claudecode"] or second["claudecode"])
        return first["argv"], second["argv"]

    def test_codex_resumes_its_thread(self):
        a1, a2 = self.round_trip("codex")
        self.assertNotIn("resume", a1)
        self.assertEqual(a2[:2], ["exec", "resume"])
        self.assertEqual(a2[a2.index("-") - 1], "thread-1")
        self.assertEqual(a1[a1.index("-m") + 1], "gpt-6.2-astra")
        self.assertIn('model_reasoning_effort="xhigh"', a1)
        self.assertIn('mcp_servers.brains.tools.think.approval_mode="approve"', a1)
        self.assertIn('sandbox_mode="read-only"', a2)

    def test_claude_resumes_its_session(self):
        a1, a2 = self.round_trip("claude", "--effort", "low", "--model", "claude-sonnet-5-5")
        session = a1[a1.index("--session-id") + 1]
        self.assertEqual(a2[a2.index("--resume") + 1], session)
        self.assertEqual(a1[a1.index("--effort") + 1], "low")
        self.assertEqual(a1[a1.index("--model") + 1], "claude-sonnet-5-5")

    def test_muse_reuses_its_session_id(self):
        a1, a2 = self.round_trip("muse")
        session = a1[a1.index("--session-id") + 1]
        self.assertEqual(a2[a2.index("--session-id") + 1], session)
        self.assertEqual(a1[a1.index("--model") + 1], "muse-wonder-full-1.0")
        self.assertEqual(a1[a1.index("--reasoning-effort") + 1], "xhigh")
        self.assertIn("--disable-write", a1)
        self.assertIn("--disable-shell", a1)
        self.assertIn("--prompt-file", a1)

    def test_agy_resumes_its_conversation(self):
        a1, a2 = self.round_trip("gemini")
        self.assertNotIn("--conversation", a1)
        self.assertEqual(a2[a2.index("--conversation") + 1], "conv-1")
        self.assertEqual(a1[a1.index("--model") + 1], "gemini-4-neon")
        self.assertEqual(a1[a1.index("--effort") + 1], "xhigh")

    def test_detach_then_wait(self):
        start = self.run_cli("start", "--reviewer", "codex", "--brains", "none", "--detach",
                             stdin="Review it.")
        self.assertEqual(start.returncode, 3, start.stderr)
        rid = self.field(start.stdout, "review-id")
        waited = self.run_cli("wait", rid, "--timeout", "60", "--json")
        self.assertEqual(waited.returncode, 0, waited.stderr)
        self.assertEqual(json.loads(waited.stdout)["review_status"], "QUESTIONS")

    def test_failed_turn_is_reported(self):
        env = {**self.env, "FAKE_FAIL": "agy"}
        start = self.run_cli("start", "--reviewer", "gemini", "--brains", "none",
                             stdin="Review it.", env=env)
        self.assertEqual(start.returncode, 1)
        self.assertIn("state: failed", start.stdout)
        self.assertIn("cannot be resumed", start.stdout)

    def test_json_request_and_parsed_result(self):
        request = {"schema": "agent-review/request@1", "reviewer": "muse",
                   "what": {"paths": ["clamp.py"], "diff": "uncommitted"},
                   "intent": "clamp review", "brains": ["proj_brain", "skills/"]}
        req_file = self.tmp / "request.json"
        req_file.write_text(json.dumps(request))
        start = self.run_cli("start", "--reviewer", "muse", "--brains", "proj_brain,skills/",
                             "--request-file", str(req_file))
        self.assertEqual(start.returncode, 0, start.stderr + start.stdout)
        self.assertIn("review-status: QUESTIONS", start.stdout)
        rid = self.field(start.stdout, "review-id")
        first = self.calls()[0]
        self.assertIn("# Review request (JSON)", first["prompt"])
        self.assertIn('"intent": "clamp review"', first["prompt"])
        self.run_cli("reply", rid, stdin="1. [-180, 180).")
        shown = self.run_cli("show", rid, "--json")
        result = json.loads(shown.stdout)["result"]
        self.assertEqual(result["status"], "complete")
        self.assertEqual(result["verdict"], "ready")
        mismatched = self.run_cli("start", "--reviewer", "codex", "--brains", "proj_brain,skills/",
                                  "--request-file", str(req_file), stdin="")
        self.assertEqual(mismatched.returncode, 2)
        self.assertIn("names reviewer", mismatched.stderr)

    def test_result_parsing_variants(self):
        import importlib.machinery, importlib.util
        loader = importlib.machinery.SourceFileLoader("agent_review", str(RUNNER))
        spec = importlib.util.spec_from_loader("agent_review", loader)
        mod = importlib.util.module_from_spec(spec)
        loader.exec_module(mod)
        fenced = 'note\n```json\n{"schema": "agent-review/result@1", "status": "complete", "findings": []}\n```\n'
        self.assertEqual(mod.parse_result(fenced)["status"], "complete")
        self.assertEqual(mod.review_status("old style\n\nREVIEW-STATUS: QUESTIONS\n"), "QUESTIONS")
        self.assertIsNone(mod.parse_result("no json here"))

    def test_muse_failed_turn_is_reported(self):
        env = {**self.env, "FAKE_FAIL": "muse"}
        start = self.run_cli("start", "--reviewer", "muse", "--brains", "none",
                             stdin="Review it.", env=env)
        self.assertEqual(start.returncode, 1)
        self.assertIn("state: failed", start.stdout)

    def test_invalid_effort_and_missing_brains_are_refused(self):
        bad = self.run_cli("start", "--reviewer", "gemini", "--brains", "x", "--effort", "ultra",
                           stdin="Review it.")
        self.assertEqual(bad.returncode, 2)
        self.assertIn("not valid for gemini", bad.stderr)
        missing = self.run_cli("start", "--reviewer", "codex", stdin="Review it.")
        self.assertEqual(missing.returncode, 2)
        self.assertIn("--brains", missing.stderr)


if __name__ == "__main__":
    unittest.main()
