import json, os, sqlite3, sys, tempfile, unittest
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import probe

def call(name, batch=0, success=True, verb=None):
    cat, v = probe.classify_tool(name)
    return {"name": name, "category": cat, "verb": verb if verb is not None else v,
            "batch": batch, "success": success}

class TestClassify(unittest.TestCase):
    def test_brains_spellings(self):
        for n in ["mcp__brains__think", "mcp__brains.think", "brains.learn"]:
            cat, verb = probe.classify_tool(n)
            self.assertEqual(cat, "brains", n)
        self.assertEqual(probe.classify_tool("mcp__brains__relearn"), ("brains", "relearn"))
    def test_work_and_admin(self):
        self.assertEqual(probe.classify_tool("Edit")[0], "work")
        self.assertEqual(probe.classify_tool("Bash")[0], "work")
        self.assertEqual(probe.classify_tool("TodoWrite")[0], "admin")
        self.assertEqual(probe.classify_tool("exec_command")[0], "work")
        self.assertEqual(probe.classify_tool("apply_patch")[0], "work")
        self.assertEqual(probe.classify_tool("write_todos")[0], "admin")
        self.assertEqual(probe.classify_tool("read_file")[0], "work")
        self.assertEqual(probe.classify_tool("manage_task")[0], "admin")
    def test_flags_think_before_work(self):
        f = probe.compute_flags([call("mcp__brains__think"), call("Read"), call("mcp__brains__learn")])
        self.assertTrue(f["T"]); self.assertTrue(f["L"]); self.assertFalse(f["Z"])
    def test_flags_work_first_no_T(self):
        f = probe.compute_flags([call("Bash"), call("mcp__brains__think")])
        self.assertFalse(f["T"]); self.assertTrue(f["think_anywhere"]); self.assertFalse(f["Z"])
    def test_flags_zero_braind(self):
        f = probe.compute_flags([call("Read"), call("Edit")])
        self.assertTrue(f["Z"]); self.assertFalse(f["T"]); self.assertFalse(f["L"])
    def test_failed_learn_not_L(self):
        f = probe.compute_flags([call("mcp__brains__learn", success=False)])
        self.assertFalse(f["L"]); self.assertTrue(f["L_attempt"]); self.assertFalse(f["L_success_unknown"])
    def test_unknown_success_learn(self):
        f = probe.compute_flags([call("mcp__brains__learn", success=None)])
        self.assertFalse(f["L"]); self.assertTrue(f["L_success_unknown"])
    def test_same_batch_sensitivity(self):
        f = probe.compute_flags([call("mcp__brains__think", batch=1), call("Read", batch=1)])
        self.assertTrue(f["T"]); self.assertFalse(f["T_strict_batch"])

class TestClaudeParse(unittest.TestCase):
    def test_parse(self):
        lines = [
            json.dumps({"type":"user","timestamp":"2026-11-20T00:00:00Z","sessionId":"s1","isMeta":False,
                        "message":{"role":"user","content":"please fix the widget bug now"}}),
            json.dumps({"type":"assistant","timestamp":"2026-11-20T00:01:00Z","sessionId":"s1",
                        "message":{"role":"assistant","content":[
                            {"type":"tool_use","id":"t1","name":"mcp__brains__think","input":{}},
                            {"type":"tool_use","id":"t2","name":"Read","input":{}}]}}),
            json.dumps({"type":"user","timestamp":"2026-11-20T00:02:00Z","sessionId":"s1",
                        "message":{"role":"user","content":[
                            {"type":"tool_result","tool_use_id":"t1","is_error":False,"content":"ok"},
                            {"type":"tool_result","tool_use_id":"t2","is_error":False,"content":"ok"}]}}),
            json.dumps({"type":"assistant","timestamp":"2026-11-20T00:03:00Z","sessionId":"s1",
                        "message":{"role":"assistant","content":[
                            {"type":"tool_use","id":"t3","name":"mcp__brains__learn","input":{}}]}}),
            json.dumps({"type":"user","timestamp":"2026-11-20T00:04:00Z","sessionId":"s1",
                        "message":{"role":"user","content":[
                            {"type":"tool_result","tool_use_id":"t3","is_error":True,"content":"boom"}]}}),
        ]
        s = probe.parse_claude(iter(lines))
        self.assertEqual(s["session_id"], "s1")
        self.assertTrue(s["has_user_prompt"])
        self.assertEqual([c["name"] for c in s["calls"]], ["mcp__brains__think","Read","mcp__brains__learn"])
        self.assertEqual(s["calls"][2]["success"], False)
        f = probe.compute_flags(s["calls"])
        self.assertTrue(f["T"]); self.assertFalse(f["L"]); self.assertTrue(f["L_attempt"])

class TestCodexParse(unittest.TestCase):
    def test_nested_exec(self):
        lines = [
            json.dumps({"timestamp":"2026-11-20T00:00:00Z","type":"session_meta",
                        "payload":{"session_id":"c1","thread_source":"user"}}),
            json.dumps({"timestamp":"2026-11-20T00:00:01Z","type":"response_item",
                        "payload":{"type":"additional_tools","tools":[{"type":"namespace","name":"functions","tools":[{"name":"mcp__brains__think"}]}]}}),
            json.dumps({"timestamp":"2026-11-20T00:00:02Z","type":"response_item",
                        "payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"fix the thing please, it is broken"}]}}),
            json.dumps({"timestamp":"2026-11-20T00:01:00Z","type":"response_item",
                        "payload":{"type":"custom_tool_call","name":"exec","call_id":"e1",
                                   "input":"const r=await tools.mcp__brains__think({query:'x'}); const o=await tools.exec_command({cmd:'ls'});"}}),
            json.dumps({"timestamp":"2026-11-20T00:01:05Z","type":"response_item",
                        "payload":{"type":"custom_tool_call_output","call_id":"e1",
                                   "output":[{"type":"input_text","text":"Script completed\nOutput:\nok"}]}}),
            json.dumps({"timestamp":"2026-11-20T00:02:00Z","type":"response_item",
                        "payload":{"type":"custom_tool_call","name":"exec","call_id":"e2",
                                   "input":"await tools.mcp__brains__learn({title:'t'})"}}),
            json.dumps({"timestamp":"2026-11-20T00:02:05Z","type":"response_item",
                        "payload":{"type":"custom_tool_call_output","call_id":"e2",
                                   "output":[{"type":"input_text","text":"Script failed\nError: boom"}]}}),
        ]
        s = probe.parse_codex(iter(lines))
        self.assertEqual(s["session_id"], "c1")
        self.assertTrue(s["has_user_prompt"]); self.assertTrue(s["exposed"])
        self.assertEqual([c["name"] for c in s["calls"]], ["mcp__brains__think","exec_command","mcp__brains__learn"])
        self.assertEqual(s["calls"][2]["success"], False)  # proxy: script failed
        f = probe.compute_flags(s["calls"])
        self.assertTrue(f["T"]); self.assertFalse(f["T_strict_batch"]); self.assertFalse(f["L"])

class TestCodexIdentity(unittest.TestCase):
    def test_rollout_id_not_root_session_id(self):
        lines = [json.dumps({"timestamp":"2026-11-20T00:00:00Z","type":"session_meta",
                    "payload":{"id":"own-1","session_id":"root-9","thread_source":"subagent"}}),
                 json.dumps({"timestamp":"2026-11-20T00:00:01Z","type":"response_item",
                    "payload":{"type":"message","role":"user","content":[
                        {"type":"input_text","text":"# AGENTS.md instructions blah blah"},
                        {"type":"input_text","text":"<environment_context>x</environment_context>"}]}})]
        s = probe.parse_codex(iter(lines))
        self.assertEqual(s["session_id"], "own-1")
        self.assertTrue(s["subagent"])
        self.assertFalse(s["has_user_prompt"])  # injections only

class TestMuseParse(unittest.TestCase):
    def test_tool_batch(self):
        def rec(seq, ptype, payload):
            return json.dumps({"schema_version":1,"sequence":seq,"recorded_at":1795721617490559,
                               "payload_type":ptype,"payload":payload,"stream":{"kind":"session","id":"m1"}})
        lines = [
            rec(1,"runtime.user_intent.accepted",{"kind":"accepted"}),
            rec(2,"runtime.mcp_tool_identity_catalog",{"entries":[{"canonical_id":"mcp__brains__think"}]}),
            rec(3,"tool_batch.effect.started",{"kind":"tool_batch_effect","record":{"call_id":"a1","tool_name":"mcp__brains__think","model_call_index":0}}),
            rec(4,"tool_batch.effect.terminal",{"kind":"tool_batch_effect","record":{"call_id":"a1","outcome":{"kind":"completed"}}}),
            rec(5,"tool_batch.effect.started",{"kind":"tool_batch_effect","record":{"call_id":"a2","tool_name":"muse.bash","model_call_index":1}}),
            rec(6,"tool_batch.effect.terminal",{"kind":"tool_batch_effect","record":{"call_id":"a2","outcome":{"kind":"completed"}}}),
            rec(7,"tool_batch.effect.started",{"kind":"tool_batch_effect","record":{"call_id":"a3","tool_name":"mcp__brains__learn","model_call_index":2}}),
            rec(8,"tool_batch.effect.terminal",{"kind":"tool_batch_effect","record":{"call_id":"a3","outcome":{"kind":"failed"}}}),
        ]
        s = probe.parse_muse(iter(lines))
        self.assertTrue(s["has_user_prompt"]); self.assertTrue(s["exposed"])
        self.assertEqual([c["name"] for c in s["calls"]], ["mcp__brains__think","muse.bash","mcp__brains__learn"])
        self.assertEqual(s["calls"][2]["success"], False)
        f = probe.compute_flags(s["calls"])
        self.assertTrue(f["T"]); self.assertFalse(f["L"])

class TestAgyParse(unittest.TestCase):
    def test_db_fixture(self):
        d = tempfile.mkdtemp()
        p = os.path.join(d, "conv1.db")
        con = sqlite3.connect(p)
        con.execute("CREATE TABLE trajectory_meta (trajectory_id text, cascade_id text, trajectory_type integer, source integer)")
        con.execute("INSERT INTO trajectory_meta VALUES ('t1','conv1',0,0)")
        con.execute("CREATE TABLE steps (idx integer, step_type integer, status integer, has_subtrajectory numeric, metadata blob, error_details blob, step_payload blob)")
        def blob(callid, tool, args=""):
            return b"\x0a\x05" + callid.encode() + b"\x12\x05" + tool.encode() + b"\x1a" + args.encode()
        con.execute("INSERT INTO steps VALUES (0,101,3,0,NULL,NULL,?)", (b"user message here",))
        con.execute("INSERT INTO steps VALUES (1,132,3,0,NULL,NULL,?)",
                    (blob("call_1","call_mcp_tool",'{"Arguments":{"query":"x"},"ServerName":"brains","ToolName":"think"}'),))
        con.execute("INSERT INTO steps VALUES (2,132,3,0,NULL,NULL,?)", (blob("call_2","read_file",'{"Path":"/x"}'),))
        con.execute("INSERT INTO steps VALUES (3,132,7,0,NULL,?,?)",
                    (b"err", blob("call_3","call_mcp_tool",'{"Arguments":{},"ServerName":"brains","ToolName":"learn"}')))
        con.commit(); con.close()
        s = probe.parse_agy_db(p)
        self.assertEqual([c["name"] for c in s["calls"]], ["brains.think","read_file","brains.learn"])
        self.assertEqual(s["calls"][2]["success"], False)
        f = probe.compute_flags(s["calls"])
        self.assertTrue(f["T"]); self.assertFalse(f["L"]); self.assertTrue(f["L_attempt"])

class TestV11ClaudeBatchByMessageId(unittest.TestCase):
    def _lines(self, same_id):
        def asst(mid, tid, name):
            return json.dumps({"type":"assistant","timestamp":"2026-11-20T00:01:00Z","sessionId":"s1",
                "message":{"id":mid,"role":"assistant","content":[{"type":"tool_use","id":tid,"name":name,"input":{}}]}})
        def res(tid):
            return json.dumps({"type":"user","timestamp":"2026-11-20T00:02:00Z","sessionId":"s1",
                "message":{"role":"user","content":[{"type":"tool_result","tool_use_id":tid,"is_error":False,"content":"ok"}]}})
        return [
            json.dumps({"type":"user","timestamp":"2026-11-20T00:00:00Z","sessionId":"s1","isMeta":False,
                        "message":{"role":"user","content":"please fix the widget bug now"}}),
            asst("msgA","t1","mcp__brains__think"), res("t1"),
            asst("msgA" if same_id else "msgB","t2","Read"), res("t2"),
        ]
    def test_split_rows_same_message_id_same_batch(self):
        s = probe.parse_claude(iter(self._lines(True)))
        f = probe.compute_flags(s["calls"])
        self.assertTrue(f["T"])  # call-order T kept
        self.assertFalse(f["T_strict_batch"])  # same assistant message
        self.assertEqual(s["calls"][0]["batch"], s["calls"][1]["batch"])
    def test_distinct_message_ids_strict_batch(self):
        s = probe.parse_claude(iter(self._lines(False)))
        f = probe.compute_flags(s["calls"])
        self.assertTrue(f["T"]); self.assertTrue(f["T_strict_batch"])

class TestV11CodexDiscoveryAndL(unittest.TestCase):
    def _base(self):
        return [
            json.dumps({"timestamp":"2026-11-20T00:00:00Z","type":"session_meta","payload":{"id":"c1","thread_source":"user"}}),
            json.dumps({"timestamp":"2026-11-20T00:00:02Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"fix the thing please, it is broken"}]}}),
        ]
    def _exec(self, cid, inp, out):
        return [
            json.dumps({"timestamp":"2026-11-20T00:01:00Z","type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":cid,"input":inp}}),
            json.dumps({"timestamp":"2026-11-20T00:01:05Z","type":"response_item","payload":{"type":"custom_tool_call_output","call_id":cid,"output":[{"type":"input_text","text":out}]}}),
        ]
    def test_discovery_exec_not_work_adjusted_T(self):
        lines = self._base()
        lines += self._exec("e0", "text(ALL_TOOLS.filter(x=>/think$/.test(x.name)));", "Script completed\nOutput:\n[]")
        lines += self._exec("e1", "await tools.mcp__brains__think({query:'x'})", "Script completed\nOutput:\nok")
        lines += self._exec("e2", "await tools.exec_command({cmd:'ls'})", "Script completed\nOutput:\nok")
        s = probe.parse_codex(iter(lines))
        self.assertEqual(s["calls"][0]["category"], "discovery")
        f = probe.compute_flags(s["calls"])
        self.assertFalse(f["T"])  # v1 semantics: discovery counted as work-first
        self.assertTrue(f["T_discovery_adjusted"])
        self.assertTrue(f["T_discovery_adjusted_strict_batch"])
        self.assertEqual(f["n_discovery_calls"], 1)
        self.assertEqual(f["n_work_calls"], 1)
    def test_aborted_learn_not_success(self):
        lines = self._base()
        lines += self._exec("e1", "await tools.mcp__brains__learn({title:'t'})", "aborted before dispatch")
        s = probe.parse_codex(iter(lines))
        self.assertEqual(s["calls"][0]["success"], False)
        f = probe.compute_flags(s["calls"])
        self.assertFalse(f["L"]); self.assertTrue(f["L_attempt"]); self.assertFalse(f["L_success_unknown"])
    def test_unrecognized_output_is_unknown_not_success(self):
        lines = self._base()
        lines += self._exec("e1", "await tools.mcp__brains__learn({title:'t'})", "some unrecognized payload")
        s = probe.parse_codex(iter(lines))
        self.assertIsNone(s["calls"][0]["success"])
        f = probe.compute_flags(s["calls"])
        self.assertFalse(f["L"]); self.assertTrue(f["L_success_unknown"])

class TestV11AgyLengthDelimited(unittest.TestCase):
    def test_tool_name_length_delimited_no_tag_bleed(self):
        # field1 len-delim call_id, field2 len-delim tool, then field6 tag 0x32 ('2')
        def fld(tag, payload):
            return bytes([tag, len(payload)]) + payload
        head = b"\x08\x84\x01" + fld(0x0a, b"call_123") + fld(0x12, b"call_mcp_tool") + b"\x32\x0c\x08\x01"
        self.assertEqual(probe._agy_tool_from_head(head), "call_mcp_tool")
        head2 = fld(0x0a, b"call_9") + fld(0x12, b"read_file") + b"\x32\x0c\x08\x01"
        self.assertEqual(probe._agy_tool_from_head(head2), "read_file")
    def test_unknown_mcp_category_not_work(self):
        self.assertEqual(probe.classify_tool("call_mcp_tool:unknown")[0], "unknown")
        f = probe.compute_flags([{"name":"call_mcp_tool:unknown","category":"unknown","verb":None,"batch":1,"success":None},
                                  call("Read")])
        self.assertEqual(f["n_work_calls"], 1)
        self.assertEqual(f["n_unknown_calls"], 1)

class TestV11AgyTranscriptBatchAlign(unittest.TestCase):
    def test_reconcile_within_planner_batch_only(self):
        d = tempfile.mkdtemp()
        p = os.path.join(d, "conv2.db")
        tf = os.path.join(d, "transcript_full.jsonl")
        con = sqlite3.connect(p)
        con.execute("CREATE TABLE trajectory_meta (trajectory_id text, cascade_id text, trajectory_type integer, source integer)")
        con.execute("INSERT INTO trajectory_meta VALUES ('t1','conv2',0,0)")
        con.execute("CREATE TABLE steps (idx integer, step_type integer, status integer, has_subtrajectory numeric, metadata blob, error_details blob, step_payload blob)")
        def fld(tag, payload):
            return bytes([tag, len(payload)]) + payload
        def blob(callid, tool, args=b"{}"):
            return fld(0x0a, callid.encode()) + fld(0x12, tool.encode()) + b"\x32\x02" + args
        con.execute("INSERT INTO steps VALUES (0,101,3,0,NULL,NULL,?)", (b"user message here",))
        con.execute("INSERT INTO steps VALUES (1,132,3,0,NULL,NULL,?)", (blob("call_1","call_mcp_tool"),))
        con.execute("INSERT INTO steps VALUES (2,132,3,0,NULL,NULL,?)", (blob("call_2","read_file"),))
        con.execute("INSERT INTO steps VALUES (3,132,3,0,NULL,NULL,?)", (blob("call_3","call_mcp_tool"),))
        con.execute("INSERT INTO steps VALUES (4,132,3,0,NULL,NULL,?)", (blob("call_4","call_mcp_tool"),))
        con.commit(); con.close()
        with open(tf, "w") as f:
            # batch 0 plans TWO mcp calls but only one DB step executes it;
            # sequential consumption would misassign 'state' to step 3
            f.write(json.dumps({"step_index":0,"type":"PLANNER_RESPONSE","tool_calls":[
                {"name":"call_mcp_tool","args":{"ServerName":"brains","ToolName":"think"}},
                {"name":"call_mcp_tool","args":{"ServerName":"brains","ToolName":"state"}}]})+"\n")
            f.write(json.dumps({"step_index":2,"type":"PLANNER_RESPONSE","tool_calls":[
                {"name":"call_mcp_tool","args":{"ServerName":"brains","ToolName":"learn"}}]})+"\n")
        s = probe.parse_agy_db(p, tf)
        # step4 has no pair left in its batch -> stays unknown, never borrows
        self.assertEqual([c["name"] for c in s["calls"]],
                         ["brains.think","read_file","brains.learn","call_mcp_tool:unknown"])
        self.assertEqual(s["tf_reconciled"], 2)
        self.assertEqual(s["calls"][3]["category"], "unknown")

class TestV11ProspectiveFirst50(unittest.TestCase):
    def test_order_by_start_first50_ids(self):
        from datetime import datetime, timezone, timedelta
        base = datetime(2026,11,27,tzinfo=timezone.utc)
        rows = []
        for i in reversed(range(60)):
            rows.append({"harness":"muse","session_id":f"s{i:02d}","path":f"/p/{i}",
                         "start":base+timedelta(hours=i),"subagent":False,"eligible":True,
                         "decode_status":"decoded"})
        rows.append({"harness":"muse","session_id":"sub0","path":"/p/sub","start":base,
                     "subagent":True,"eligible":True,"decode_status":"decoded"})
        rows.append({"harness":"muse","session_id":"inel","path":"/p/inel","start":base,
                     "subagent":False,"eligible":False,"decode_status":"decoded"})
        sel = probe.prospective_select(rows, "muse", base, base+timedelta(days=30), limit=50)
        self.assertEqual([r["session_id"] for r in sel], [f"s{i:02d}" for i in range(50)])

class TestV12CodexHeaderBeforePayload(unittest.TestCase):
    def test_failed_header_payload_quotes_completed_not_success(self):
        succ, label = probe._codex_output_success(
            "Script failed\nOutput:\nlog line: Script completed\nmore quoting Script completed")
        self.assertEqual((succ, label), (False, "failed"))
    def test_running_header_payload_quotes_completed_is_unknown(self):
        succ, label = probe._codex_output_success(
            "Script running with cell ID 3\nOutput:\nearlier output said Script completed")
        self.assertEqual(succ, None); self.assertEqual(label, "running")
    def test_completed_header_payload_mentioning_aborted_still_success(self):
        succ, label = probe._codex_output_success(
            "Script completed\nWall time 0.2 seconds\nOutput:\nThe transaction was aborted")
        self.assertEqual((succ, label), (True, "completed"))
    def test_aborted_header_is_failure(self):
        self.assertEqual(probe._codex_output_success("aborted by user after 0.1s"), (False, "aborted"))
        self.assertEqual(probe._codex_output_success("aborted before dispatch"), (False, "aborted"))
    def test_learn_via_parse_failed_quoting_completed_not_L(self):
        lines = [
            json.dumps({"timestamp":"2026-11-20T00:00:00Z","type":"session_meta","payload":{"id":"c9","thread_source":"user"}}),
            json.dumps({"timestamp":"2026-11-20T00:00:02Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"fix the thing please, it is broken"}]}}),
            json.dumps({"timestamp":"2026-11-20T00:01:00Z","type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"e1","input":"await tools.mcp__brains__learn({title:'t'})"}}),
            json.dumps({"timestamp":"2026-11-20T00:01:05Z","type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"e1","output":[{"type":"input_text","text":"Script failed\nOutput:\nprevious run: Script completed"}]}}),
        ]
        s = probe.parse_codex(iter(lines))
        self.assertEqual(s["calls"][0]["success"], False)
        self.assertFalse(probe.compute_flags(s["calls"])["L"])

class TestV12AgyStructuredStartAndFixedJoin(unittest.TestCase):
    def test_transcript_start_first_created_at(self):
        d = tempfile.mkdtemp(); tf = os.path.join(d, "transcript_full.jsonl")
        with open(tf, "w") as f:
            f.write(json.dumps({"step_index":0,"type":"SYSTEM_MESSAGE","created_at":"2026-11-26T19:34:26Z"})+"\n")
            f.write(json.dumps({"step_index":1,"type":"GENERIC","created_at":"2026-11-27T03:00:00Z"})+"\n")
        st = probe._agy_transcript_start(tf)
        self.assertEqual(st.isoformat(), "2026-11-26T19:34:26+00:00")
    def test_fixed_join_counts_roster_regardless_of_window(self):
        from datetime import datetime, timezone
        inwin = datetime(2026,11,1,tzinfo=timezone.utc); late = datetime(2026,11,27,3,tzinfo=timezone.utc)
        def row(sid, start, Z, T=False, L=False):
            return {"harness":"agy","session_id":sid,"path":f"/p/{sid}","start":start,
                    "subagent":False,"eligible":True,"decode_status":"decoded_heuristic",
                    "Z":Z,"T":T,"L":L}
        rows = [row("a",inwin,True), row("b",late,True), row("c",inwin,False,T=True,L=True),
                row("extra",inwin,True)]
        fm = probe.agy_fixed_membership(rows, ["a","b","c","gone"])
        self.assertEqual(fm["denominator"], 4)
        self.assertEqual(fm["joined"], 3)
        self.assertEqual(fm["missing_session_ids"], ["gone"])
        self.assertEqual((fm["Z"], fm["T"], fm["L"]), (2, 1, 1))
        self.assertEqual(fm["Z_rate_over_roster"], 0.5)

class TestV12PromptStrata(unittest.TestCase):
    REVIEW = ("# Your role: independent reviewer (claude)\nYou are an independent senior reviewer.\n"
              "## First: adopt your persona and /think — recall past decisions\n"
              "Think before reading the work.\n"
              "- Do not `learn`, `relearn`, `forget` or write plan/state records unless the\n"
              "  brief explicitly authorizes it.\n- Do not modify files, commit, push.\n")
    def test_review_prompt_strata(self):
        s = probe.classify_prompt_strata(self.REVIEW)
        self.assertTrue(s["review_prompted"]); self.assertTrue(s["think_prescribed"])
        self.assertTrue(s["write_restricted"]); self.assertFalse(s["write_authorized"])
        self.assertTrue(s["strata_computed"])
    def test_plain_prompt_not_review_authorized(self):
        # v1.3 residual fix: no directive detected != positively authorized.
        s = probe.classify_prompt_strata("please fix the widget bug and update the docs")
        self.assertFalse(s["review_prompted"]); self.assertFalse(s["write_restricted"])
        self.assertFalse(s["write_authorized"]); self.assertTrue(s["strata_computed"])
    def test_restricted_without_review(self):
        s = probe.classify_prompt_strata("Audit this. Do not learn or relearn anything.")
        self.assertFalse(s["review_prompted"]); self.assertTrue(s["write_restricted"])
    def test_no_text_not_computed(self):
        s = probe.classify_prompt_strata("")
        self.assertFalse(s["strata_computed"]); self.assertIsNone(s["review_prompted"])
    def test_claude_parse_captures_strata(self):
        lines = [json.dumps({"type":"user","timestamp":"2026-11-20T00:00:00Z","sessionId":"s1","isMeta":False,
                             "message":{"role":"user","content":self.REVIEW}}),
                 json.dumps({"type":"assistant","timestamp":"2026-11-20T00:01:00Z","sessionId":"s1",
                             "message":{"id":"m1","role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Read","input":{}}]}})]
        s = probe.parse_claude(iter(lines))
        self.assertTrue(s["strata"]["review_prompted"]); self.assertTrue(s["strata"]["write_restricted"])
    def test_codex_parse_captures_strata(self):
        lines = [json.dumps({"timestamp":"2026-11-20T00:00:00Z","type":"session_meta","payload":{"id":"c1","thread_source":"user"}}),
                 json.dumps({"timestamp":"2026-11-20T00:00:02Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":self.REVIEW}]}})]
        s = probe.parse_codex(iter(lines))
        self.assertTrue(s["strata"]["review_prompted"]); self.assertTrue(s["strata"]["write_restricted"])

if __name__ == "__main__":
    unittest.main(verbosity=2)

class TestV13OperativeStrata(unittest.TestCase):
    # a22a turn-3 F1: two false positives + one missed /think directive.
    # Strings are minimal distillations of the real transcript excerpts
    # (claude 4b214f2e L2668 compact summary; claude 7041b738 L7063 compact
    # summary; codex 01a20fdd L690 authored prompt), hand-verified.
    def test_hyphen_identifier_never_is_not_a_restriction(self):
        t = ("check vs run: the engine-never-calls-tools rule; later the owner "
             "said make sure you're /learning these decisions as we go")
        s = probe.classify_prompt_strata(t)
        self.assertFalse(s["write_restricted"]); self.assertTrue(s["write_authorized"])
    def test_quoted_rejected_rule_plus_permission_not_restricted(self):
        t = ('They said the handoff\'s "never attach" rule is wrong: "the whole '
             'point is you can attach and /think and /learn to keep knowledge"')
        s = probe.classify_prompt_strata(t)
        self.assertFalse(s["write_restricted"]); self.assertTrue(s["write_authorized"])
    def test_compact_summary_excluded_from_claude_strata(self):
        lines = [json.dumps({"type":"user","timestamp":"2026-11-20T00:00:00Z","sessionId":"s1","isMeta":False,
                             "message":{"role":"user","content":"please build the widget and learn decisions as we go"}}),
                 json.dumps({"type":"user","timestamp":"2026-11-20T01:00:00Z","sessionId":"s1","isMeta":False,"isCompactSummary":True,
                             "message":{"role":"user","content":"Summary: the engine-never-calls-tools design; a rejected never attach rule; learn review outcomes later"}}),
                 json.dumps({"type":"assistant","timestamp":"2026-11-20T01:01:00Z","sessionId":"s1",
                             "message":{"id":"m1","role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Read","input":{}}]}})]
        s = probe.parse_claude(iter(lines))
        self.assertFalse(s["strata"]["write_restricted"]); self.assertTrue(s["strata"]["write_authorized"])
    def test_only_compact_summary_is_not_authored(self):
        lines = [json.dumps({"type":"user","timestamp":"2026-11-20T00:00:00Z","sessionId":"s1","isMeta":False,"isCompactSummary":True,
                             "message":{"role":"user","content":"This session is being continued. Do not learn anything."}})]
        s = probe.parse_claude(iter(lines))
        self.assertFalse(s["has_user_prompt"]); self.assertFalse(s["strata"]["strata_computed"])
    def test_bare_slash_think_directive_prescribed(self):
        s = probe.classify_prompt_strata("/attach plan/cad-mcp-parts and /think about the handoff there")
        self.assertTrue(s["think_prescribed"])
    def test_quoted_think_rule_not_prescribed(self):
        s = probe.classify_prompt_strata("The reviewer's role, `/think` rule and reply protocol are fixed in reviewer-prompt.md")
        self.assertFalse(s["think_prescribed"])
    def test_superseding_permission_after_restriction(self):
        t = ("Old handoff: do not learn anything yet.\n"
             "Owner update: that is wrong, you may /learn durable findings as you go")
        s = probe.classify_prompt_strata(t)
        self.assertFalse(s["write_restricted"]); self.assertTrue(s["write_authorized"])
    def test_review_boilerplate_still_restricted(self):
        s = probe.classify_prompt_strata(TestV12PromptStrata.REVIEW)
        self.assertTrue(s["write_restricted"]); self.assertTrue(s["think_prescribed"])

    def test_backticked_slash_learn_durable_authorized(self):
        s = probe.classify_prompt_strata("mandatory dual gates, `/learn` durable findings as you go, touch ONLY wb-* worktrees")
        self.assertTrue(s["write_authorized"]); self.assertFalse(s["write_restricted"])
    def test_double_space_make_sure_learning_authorized(self):
        s = probe.classify_prompt_strata("make  sure you're /learning these decisions as we go as well")
        self.assertTrue(s["write_authorized"]); self.assertFalse(s["write_restricted"])
    def test_late_directive_beyond_500k_seen(self):
        pad = "please continue the build work now. " * 20000  # ~700KB authored
        lines = [json.dumps({"type":"user","timestamp":"2026-11-20T00:00:00Z","sessionId":"s1","isMeta":False,
                             "message":{"role":"user","content":pad}}),
                 json.dumps({"type":"user","timestamp":"2026-11-20T01:00:00Z","sessionId":"s1","isMeta":False,
                             "message":{"role":"user","content":"When you get to 95% weekly usage, save /learn and update the project state"}})]
        s = probe.parse_claude(iter(lines))
        self.assertTrue(s["strata"]["write_authorized"]); self.assertFalse(s["strata"]["write_restricted"])
    def test_neutral_prompt_is_undetected_not_authorized(self):
        # a22a F1 residual: absence of a detected restriction is NOT
        # positive authorization (hand-verified: 5/11 non-review roots
        # carry no brains directive at all).
        s = probe.classify_prompt_strata("please fix the widget bug and update the docs")
        self.assertFalse(s["write_restricted"]); self.assertFalse(s["write_authorized"])
    def test_save_slash_learn_is_positive_authorization(self):
        s = probe.classify_prompt_strata("When you get to 95% weekly usage, save /learn and update the project state")
        self.assertFalse(s["write_restricted"]); self.assertTrue(s["write_authorized"])
    def test_learning_as_you_go_is_positive_authorization(self):
        s = probe.classify_prompt_strata("once you have completed your first round of the plan, /learning as you go, execute a review")
        self.assertFalse(s["write_restricted"]); self.assertTrue(s["write_authorized"])

