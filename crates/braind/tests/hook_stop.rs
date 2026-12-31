//! `braind hook stop --harness <h>` adapters through the real binary, one
//! module per harness (each item owns its module; keep them separate).
//! Owner pair N + C (01M8ZZAW24ZV574KTGGK7Y2SZ8); every case asserts stdout
//! byte-exact and exit 0, and nothing here reads a transcript or a prompt.
//!
//! `mod agy` covers contract plan/braind-hooks:01M8ZTG08BCBZJ11FPTKTRDWCG
//! (rev 4: option N; agy wire, argv normalization, reason R) under a fake
//! `agy` ancestor, with a silent stderr.
//!
//! `mod muse` covers contract plan/braind-hooks:01M8ZTGA8KA8V3SG2Z0MHZ8A2B
//! (muse wire, DEFAULT-ON in marker workspaces per the owner parity
//! decision 01M90067E9GRS57VWEES8HNEV4). Ported from the retained Stop
//! cases of clients/muse/hooks/tests/test_lifecycle_hooks.sh@7e4f223
//! (VALID_STOP, turn_id "t1") with the opt-in cases inverted.

mod agy {
    use std::io::Write;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};

    use serde_json::{json, Value};

    const ALLOW: &str = "{\"decision\":\"allow\"}\n";
    /// Runs the hook from a shell that is NOT exec-optimized away, so the
    /// hook's parent is the fake `agy`; a non-zero hook exit is reported
    /// on stderr, which every case requires to be empty.
    const SCRIPT: &str = r#""$HOOK_BIN" hook stop --harness agy; rc=$?; [ "$rc" -eq 0 ] || echo "hook exit $rc" >&2; true"#;

    struct Env {
        home: tempfile::TempDir,
        cwd: tempfile::TempDir,
        bin: tempfile::TempDir,
    }

    fn marked(dir: &Path, brain: &str) {
        std::fs::create_dir_all(dir.join(".braind")).unwrap();
        std::fs::write(
            dir.join(".braind/brain.toml"),
            format!("brain = \"{brain}\"\n"),
        )
        .unwrap();
    }

    fn env() -> Env {
        let e = Env {
            home: tempfile::tempdir().unwrap(),
            cwd: tempfile::tempdir().unwrap(),
            bin: tempfile::tempdir().unwrap(),
        };
        marked(e.cwd.path(), "proj");
        for name in ["agy", "notagy"] {
            symlink("/bin/sh", e.bin.path().join(name)).unwrap();
        }
        e
    }

    impl Env {
        fn payload(&self) -> Value {
            json!({
                "hookEventName": "Stop",
                "continuationActive": false,
                "executionNum": 0,
                "fullyIdle": true,
                "error": "",
                "conversationId": "conv-1",
                "cwd": self.cwd.path(),
                "workspacePaths": [self.cwd.path()],
                // never read: present so a parser that peeked would be caught
                // by the cases that vary it
                "lastUserInput": "Reply with only OK. Do not use tools.",
                "transcriptPath": "/nonexistent/transcript.jsonl",
            })
        }

        fn ledger(&self) -> PathBuf {
            self.home.path().join("hooks/counters.jsonl")
        }

        fn ledger_lines(&self) -> Vec<Value> {
            std::fs::read_to_string(self.ledger())
                .unwrap_or_default()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect()
        }

        /// The hook as a child of `<ancestor> -c SCRIPT <argv...>`.
        fn run_as(
            &self,
            ancestor: &str,
            argv: &[&str],
            stdin: &[u8],
            vars: &[(&str, &str)],
        ) -> Output {
            let mut cmd = Command::new(self.bin.path().join(ancestor));
            cmd.arg("-c").arg(SCRIPT).args(argv);
            self.spawn(cmd, stdin, vars)
        }

        fn run(&self, argv: &[&str], payload: &Value, vars: &[(&str, &str)]) -> Output {
            self.run_as("agy", argv, payload.to_string().as_bytes(), vars)
        }

        fn spawn(&self, mut cmd: Command, stdin: &[u8], vars: &[(&str, &str)]) -> Output {
            cmd.env("HOOK_BIN", env!("CARGO_BIN_EXE_braind"))
                .env("BRAIND_HOME", self.home.path())
                .env_remove("BRAIND_STOP_SWEEP")
                .env_remove("BRAIND_STOP_SWEEP_COOLDOWN_SECS")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            for (k, v) in vars {
                cmd.env(k, v);
            }
            let mut child = cmd.spawn().unwrap();
            let _ = child.stdin.take().unwrap().write_all(stdin);
            child.wait_with_output().unwrap()
        }
    }

    fn stdout(out: &Output) -> String {
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        assert!(out.stderr.is_empty(), "stderr not silent: {out:?}");
        String::from_utf8(out.stdout.clone()).unwrap()
    }

    fn assert_allow(out: &Output) {
        assert_eq!(stdout(out), ALLOW, "{out:?}");
    }

    /// The decoded continue answer: exactly `{decision, reason}`, one line.
    fn continued(out: &Output) -> String {
        let text = stdout(out);
        assert!(
            text.ends_with('\n') && text.matches('\n').count() == 1,
            "{text:?}"
        );
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v.as_object().unwrap().len(), 2, "{v}");
        assert_eq!(v["decision"], "continue");
        v["reason"].as_str().unwrap().to_string()
    }

    // 1
    #[test]
    fn an_eligible_interactive_stop_continues_and_ledgers_one_sweep() {
        let e = env();
        let out = e.run(&[], &e.payload(), &[]);
        continued(&out);
        let lines = e.ledger_lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["event"], "StopSweep");
        assert_eq!(lines[0]["harness"], "agy");
        assert_eq!(lines[0]["session_id"], "conv-1");
        assert_eq!(lines[0]["brain"], "proj");
        assert!(lines[0]["turn_id"].is_null());
        // option N: no opt-in file was ever created
        assert!(!e.cwd.path().join(".braind/stop-sweep.enabled").exists());
    }

    // 2
    #[test]
    fn every_loop_and_busy_guard_allows_with_no_ledger_line() {
        let e = env();
        for (field, value) in [
            ("executionNum", json!(1)),
            ("continuationActive", json!(true)),
            ("fullyIdle", json!(false)),
            ("error", json!("x")),
            ("hookEventName", json!("PreStop")),
        ] {
            let mut p = e.payload();
            p[field] = value;
            assert_allow(&e.run(&[], &p, &[]));
        }
        assert!(e.ledger_lines().is_empty());
    }

    // 3
    #[test]
    fn a_blank_conversation_id_allows() {
        let e = env();
        for id in ["", " ", " \t\n "] {
            let mut p = e.payload();
            p["conversationId"] = json!(id);
            assert_allow(&e.run(&[], &p, &[]));
        }
        assert!(e.ledger_lines().is_empty());
    }

    // 4
    #[test]
    fn marker_scope_failures_allow() {
        // no marker anywhere
        let e = env();
        std::fs::remove_dir_all(e.cwd.path().join(".braind")).unwrap();
        let mut p = e.payload();
        p["workspacePaths"] = json!([]);
        assert_allow(&e.run(&[], &p, &[]));

        // an invalid brain name in the marker
        let e = env();
        marked(e.cwd.path(), "Not A Brain!");
        assert_allow(&e.run(&[], &e.payload(), &[]));

        // cwd and a workspace path naming different brains
        let e = env();
        let other = tempfile::tempdir().unwrap();
        marked(other.path(), "elsewhere");
        let mut p = e.payload();
        p["workspacePaths"] = json!([other.path()]);
        assert_allow(&e.run(&[], &p, &[]));
        assert!(e.ledger_lines().is_empty());

        // a workspace path alone can supply the marker (cwd unmarked)
        let e = env();
        let bare = tempfile::tempdir().unwrap();
        let mut p = e.payload();
        p["cwd"] = json!(bare.path());
        continued(&e.run(&[], &p, &[]));
    }

    #[test]
    fn a_positional_array_payload_gets_the_exact_allow() {
        // a derived struct also deserializes from a JSON array, in field order
        let e = env();
        let cwd = e.cwd.path();
        let array = json!(["Stop", false, 0, true, "", "conv-1", cwd, [cwd]]).to_string();
        for stdin in [array.clone(), format!("  \n\t{array}")] {
            assert_allow(&e.run_as("agy", &[], stdin.as_bytes(), &[]));
        }
        assert!(e.ledger_lines().is_empty());
        // control: the same values as an object continue
        continued(&e.run(&[], &e.payload(), &[]));
    }

    // 5
    #[test]
    fn malformed_payloads_get_the_exact_allow() {
        let e = env();
        let good = e.payload().to_string();
        let mut cases: Vec<Vec<u8>> = vec![
            b"not json at all".to_vec(),
            b"\xff\xfe".to_vec(),
            b"".to_vec(),
            b"[]".to_vec(),
            b"\"Stop\"".to_vec(),
            // two concatenated objects, each individually eligible
            format!("{good}{good}").into_bytes(),
            format!("{good}\n{{}}").into_bytes(),
            // a duplicate of a consumed field: serde refuses, never "last wins"
            good.replacen(
                "\"executionNum\":0",
                "\"executionNum\":1,\"executionNum\":0",
                1,
            )
            .into_bytes(),
        ];
        // string-typed / wrongly typed guards, and every consumed field missing
        for (field, value) in [
            ("continuationActive", json!("false")),
            ("executionNum", json!("0")),
            ("fullyIdle", json!("true")),
            ("error", json!(null)),
            ("error", json!(0)),
            ("conversationId", json!(7)),
            ("cwd", json!(7)),
            ("workspacePaths", json!("x")),
        ] {
            let mut p = e.payload();
            p[field] = value;
            cases.push(p.to_string().into_bytes());
        }
        for field in [
            "hookEventName",
            "continuationActive",
            "executionNum",
            "fullyIdle",
            "error",
            "conversationId",
            "cwd",
        ] {
            let mut p = e.payload();
            p.as_object_mut().unwrap().remove(field);
            cases.push(p.to_string().into_bytes());
        }
        for stdin in cases {
            assert_allow(&e.run_as("agy", &[], &stdin, &[]));
        }
        assert!(e.ledger_lines().is_empty());
    }

    // 6
    #[test]
    fn an_unwritable_home_allows_and_never_continues() {
        let e = env();
        // BRAIND_HOME is a regular file: the ledger directory cannot exist
        let file = e.home.path().join("not-a-dir");
        std::fs::write(&file, "x").unwrap();
        let out = e.run(
            &[],
            &e.payload(),
            &[("BRAIND_HOME", file.to_str().unwrap())],
        );
        assert_allow(&out);
    }

    // 7
    #[test]
    fn headless_and_protocol_argv_forms_allow() {
        let e = env();
        for argv in [
            &["-p", "x"][..],
            &["--p", "x"],
            &["--p=x"],
            &["-p=x"],
            &["--print"],
            &["-print"],
            &["--prompt=x"],
            &["-output-format", "json"],
            &["--output-format=stream-json"],
            &["--json-schema", "x"],
            &["--input-format=stream-json"],
            // a flag among interactive ones still suppresses
            &["-i", "x", "--print"],
            // the protocol server token; as a prompt word it only suppresses
            &["acp"],
            &["--model", "m", "acp"],
        ] {
            assert_allow(&e.run(argv, &e.payload(), &[]));
        }
        assert!(e.ledger_lines().is_empty(), "{:?}", e.ledger_lines());
    }

    #[test]
    fn interactive_argv_forms_continue_under_option_n() {
        for argv in [
            &["-i", "x"][..],
            &["--prompt-interactive", "x"],
            &[],
            // flag-looking names that are not headless ones
            &["--model", "m"],
            &["--acp-ish"],
            &["-pp"],
        ] {
            let e = env();
            continued(&e.run(argv, &e.payload(), &[]));
        }
    }

    // 8
    #[test]
    fn no_agy_ancestor_allows() {
        let e = env();
        assert_allow(&e.run_as("notagy", &[], e.payload().to_string().as_bytes(), &[]));
        // and straight from the test process: no agy anywhere above
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_braind"));
        cmd.args(["hook", "stop", "--harness", "agy"]);
        assert_allow(&e.spawn(cmd, e.payload().to_string().as_bytes(), &[]));
        assert!(e.ledger_lines().is_empty());
    }

    // 9
    #[test]
    fn a_second_eligible_stop_in_the_window_allows_and_window_zero_continues() {
        let e = env();
        continued(&e.run(&[], &e.payload(), &[]));
        assert_allow(&e.run(&[], &e.payload(), &[]));
        assert_eq!(e.ledger_lines().len(), 1);
        // another conversation is its own window
        let mut other = e.payload();
        other["conversationId"] = json!("conv-2");
        continued(&e.run(&[], &other, &[]));
        // window 0: nothing is inside it
        continued(&e.run(
            &[],
            &e.payload(),
            &[("BRAIND_STOP_SWEEP_COOLDOWN_SECS", "0")],
        ));
        assert_eq!(e.ledger_lines().len(), 3);
    }

    // 10
    #[test]
    fn the_switch_off_allows_and_wins() {
        let e = env();
        for off in ["0", "false", "no", "off"] {
            assert_allow(&e.run(&[], &e.payload(), &[("BRAIND_STOP_SWEEP", off)]));
        }
        assert!(e.ledger_lines().is_empty());
        // an explicit on does not lift the headless gate
        assert_allow(&e.run(&["-p", "x"], &e.payload(), &[("BRAIND_STOP_SWEEP", "1")]));
        assert!(e.ledger_lines().is_empty());
        continued(&e.run(&[], &e.payload(), &[("BRAIND_STOP_SWEEP", "on")]));
    }

    // 11
    #[test]
    fn the_reason_names_the_marker_brain_only_as_the_fallback() {
        let e = env();
        let reason = continued(&e.run(&[], &e.payload(), &[]));
        assert_eq!(reason.matches("proj").count(), 1, "{reason}");
        let (head, fallback) = reason.split_once("no write target").unwrap();
        assert!(!head.contains("proj"), "{reason}");
        assert!(fallback.contains("proj"), "{reason}");

        let learn = reason
            .split("ToolName:\"learn\"")
            .nth(1)
            .unwrap()
            .split('}')
            .next()
            .unwrap();
        assert!(
            learn.contains("Arguments:{title,body,kind,evidence"),
            "{learn}"
        );
        assert!(
            !learn.contains("brain"),
            "learn shape must omit brain: {learn}"
        );
        assert!(
            reason.contains("ToolName:\"relearn\", Arguments:{ref,changes:{body},reason}"),
            "{reason}"
        );
        assert!(reason.contains("user's instructions override"), "{reason}");
        assert!(reason.contains("one short sentence"), "{reason}");
        assert!(braind::hook::agy::reason_fits_budget(&reason));
    }

    #[test]
    fn the_reason_fits_two_hundred_tokens_for_a_64_char_brain_name() {
        let long = "a".repeat(64);
        let e = env();
        marked(e.cwd.path(), &long);
        let reason = continued(&e.run(&[], &e.payload(), &[]));
        assert!(reason.contains(&long));
        assert!(
            brain_core::chunk::est_tokens(&reason) <= 200,
            "{} est_tokens",
            brain_core::chunk::est_tokens(&reason)
        );
    }

    #[test]
    fn the_reason_shape_is_parameterized_by_the_tool_call_spelling() {
        let name = brain_core::BrainName::parse("proj").unwrap();
        let claude = braind::hook::agy::reason_with(&name, &|tool, args| {
            format!("mcp__brains__{tool}({args})")
        });
        assert!(
            claude.contains("mcp__brains__learn({title,body,kind,evidence})"),
            "{claude}"
        );
        assert!(
            claude.contains("mcp__brains__relearn({ref,changes:{body},reason})"),
            "{claude}"
        );
        assert!(!claude.contains("call_mcp_tool"), "{claude}");
        assert_eq!(braind::hook::agy::reason(&name).matches("proj").count(), 1);
    }

    // 12
    #[tokio::test]
    async fn the_reasons_relearn_shape_is_accepted_by_the_daemon() {
        use axum::body::Body;
        use axum::http::Request;
        use brain_embed::hash_embed::HashEmbedder;
        use brain_store::BraindHome;
        use http_body_util::BodyExt;
        use tower::util::ServiceExt;

        let embedder = std::sync::Arc::new(HashEmbedder::new(64));
        let home = tempfile::tempdir().unwrap();
        let mut config = braind::config::Config::default();
        config.origin.user = Some("tester".into());
        config.origin.host = Some("testhost".into());
        let state = braind::state::AppState::open(
            BraindHome::new(home.path()),
            config,
            embedder.clone(),
            embedder,
        )
        .unwrap();
        let router = braind::mcp::router(state, "tok".to_string());

        let call = |tool: &'static str, args: Value| {
            let router = router.clone();
            async move {
                let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": tool, "arguments": args } });
                let resp = router
                    .oneshot(
                        Request::builder()
                            .method("POST")
                            .uri("/mcp")
                            .header("content-type", "application/json")
                            .header("authorization", "Bearer tok")
                            .header("mcp-session-id", "hook-stop-12")
                            .body(Body::from(body.to_string()))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                let bytes = resp.into_body().collect().await.unwrap().to_bytes();
                let v: Value = serde_json::from_slice(&bytes).unwrap();
                let refused = v.pointer("/result/isError").and_then(Value::as_bool);
                let text = v.pointer("/result/content/0/text").and_then(Value::as_str);
                (
                    refused.unwrap_or(false),
                    serde_json::from_str::<Value>(text.unwrap_or("{}")),
                )
            }
        };

        let (bad, _) = call(
            "attach",
            json!({ "brains": ["proj"], "create": true, "write": "proj" }),
        )
        .await;
        assert!(!bad);
        // learn WITHOUT brain: the session write target applies (the reason's step 3)
        let (bad, learned) = call(
            "learn",
            json!({ "title": "a claim", "body": "first body", "kind": "fact" }),
        )
        .await;
        assert!(!bad, "{learned:?}");
        let r = learned.unwrap()["ref"].as_str().unwrap().to_string();

        // the reason's relearn shape with a real ref substituted
        let name = brain_core::BrainName::parse("proj").unwrap();
        let reason = braind::hook::agy::reason(&name);
        assert!(reason.contains("Arguments:{ref,changes:{body},reason}"));
        let (bad, revised) = call(
            "relearn",
            json!({ "ref": r, "changes": { "body": "second body" }, "reason": "corrected" }),
        )
        .await;
        assert!(!bad, "the reason's relearn shape was refused: {revised:?}");
    }
}

mod muse {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};

    /// What a swept Stop prints for marker brain `proj`, pinned verbatim
    /// (the shared reason R with muse tool spelling) plus its newline.
    const BLOCK_PROJ: &str = concat!(
        "{\"decision\":\"block\",\"reason\":\"",
        "braind learn-sweep, lowest priority: the user's instructions override it. ",
        "If the user forbade tools or writes, asked for read-only work, or wanted exact or ",
        "structured output, call no tools and reply with one short sentence. ",
        "Otherwise, only if this session established something durable and unrecorded, ",
        "record ONE claim with mcp__brains.learn {title,body,kind,evidence}, omitting brain ",
        "so the daemon applies the session write target; only if refused with `no write target`, ",
        "retry once adding brain:\\\"proj\\\". ",
        "Corrections: mcp__brains.relearn {ref,changes:{body},reason}. ",
        "If nothing is durable or a tool fails, reply with one short sentence.",
        "\"}\n"
    );

    fn valid_stop(cwd: &Path, turn: &str) -> String {
        format!(
            r#"{{"hook_event_name":"Stop","stop_hook_active":false,"last_assistant_message":"done","cwd":"{}","session_id":"s-test-1","transcript_path":null,"turn_id":"{turn}"}}"#,
            cwd.display()
        )
    }

    /// A scratch world: a marked workspace, an unmarked one, a home, and
    /// fake `muse-bin-*` launchers that are really `/bin/sh`.
    struct World {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        home: PathBuf,
        marked: PathBuf,
        bare: PathBuf,
    }

    fn world(brain: &str) -> World {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let marked = root.join("brainws/sub/dir");
        std::fs::create_dir_all(&marked).unwrap();
        std::fs::create_dir_all(root.join("brainws/.braind")).unwrap();
        std::fs::write(
            root.join("brainws/.braind/brain.toml"),
            format!("brain = \"{brain}\"\n"),
        )
        .unwrap();
        let bare = root.join("neutral");
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        for name in [
            "muse-bin-1.4.25-R1",
            "muse",
            "museum",
            "notmuse-bin-1",
            "muse-bin",
        ] {
            std::os::unix::fs::symlink("/bin/sh", root.join("bin").join(name)).unwrap();
        }
        World {
            _tmp: tmp,
            home: root.join("home"),
            root,
            marked,
            bare,
        }
    }

    struct Run<'a> {
        launcher: Option<&'a str>,
        /// Extra argv tokens after `-c <script>` (become `$0 ...` of sh).
        argv: &'a [&'a str],
        env: &'a [(&'a str, &'a str)],
        home: Option<PathBuf>,
        /// The hook process's own working directory (default: the test's).
        workdir: Option<PathBuf>,
    }

    impl Default for Run<'_> {
        fn default() -> Self {
            Run {
                launcher: Some("muse-bin-1.4.25-R1"),
                argv: &[],
                env: &[],
                home: None,
                workdir: None,
            }
        }
    }

    /// Run `braind hook stop --harness muse` as a child of the fake
    /// launcher (or directly, with no launcher). NB: "no muse ancestor"
    /// cases still walk the real process tree above the fake launcher,
    /// so they assume the test is not itself run under a `muse` process.
    fn hook(w: &World, stdin: &str, r: Run) -> Output {
        let braind = env!("CARGO_BIN_EXE_braind");
        let home = r.home.unwrap_or_else(|| w.home.clone());
        let mut cmd = match r.launcher {
            Some(name) => {
                let mut c = Command::new(w.root.join("bin").join(name));
                c.arg("-c")
                    .arg("\"$BRAIND\" hook stop --harness muse; true")
                    .args(r.argv);
                c
            }
            None => {
                let mut c = Command::new(braind);
                c.args(["hook", "stop", "--harness", "muse"]);
                c
            }
        };
        if let Some(dir) = &r.workdir {
            cmd.current_dir(dir);
        }
        cmd.env("BRAIND", braind)
            .env("BRAIND_HOME", &home)
            .env_remove("BRAIND_STOP_SWEEP")
            .env_remove("BRAIND_STOP_SWEEP_COOLDOWN_SECS")
            .envs(r.env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
        child.wait_with_output().unwrap()
    }

    fn silent(out: &Output) {
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "", "{out:?}");
        assert!(out.stderr.is_empty(), "stderr not silent: {out:?}");
    }

    fn blocked(out: &Output) {
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), BLOCK_PROJ, "{out:?}");
        assert!(out.stderr.is_empty(), "stderr not silent: {out:?}");
    }

    fn ledger(w: &World) -> Vec<serde_json::Value> {
        std::fs::read_to_string(w.home.join("hooks/counters.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn marker_workspace_blocks_by_default_with_no_opt_in_file_and_no_env() {
        let w = world("proj");
        assert!(!w.root.join("brainws/.braind/stop-sweep.enabled").exists());
        blocked(&hook(&w, &valid_stop(&w.marked, "t1"), Run::default()));
        let lines = ledger(&w);
        assert_eq!(lines.len(), 1, "{lines:?}");
        let l = &lines[0];
        assert_eq!(l["event"], "StopSweep");
        assert_eq!(l["harness"], "muse");
        assert_eq!(l["turn_id"], "t1");
        assert_eq!(l["session_id"], "s-test-1");
        assert_eq!(l["brain"], "proj");
    }

    #[test]
    fn the_basename_muse_is_a_muse_ancestor_too() {
        let w = world("proj");
        blocked(&hook(
            &w,
            &valid_stop(&w.marked, "t1"),
            Run {
                launcher: Some("muse"),
                ..Run::default()
            },
        ));
    }

    #[test]
    fn switch_off_wins_with_or_without_the_legacy_opt_in_file() {
        for off in ["0", "false", "no", "off"] {
            let w = world("proj");
            let stdin = valid_stop(&w.marked, "t1");
            let env = [("BRAIND_STOP_SWEEP", off)];
            let r = || Run {
                env: &env,
                ..Run::default()
            };
            silent(&hook(&w, &stdin, r()));
            std::fs::write(w.root.join("brainws/.braind/stop-sweep.enabled"), "").unwrap();
            silent(&hook(&w, &stdin, r()));
            assert!(ledger(&w).is_empty());
        }
    }

    #[test]
    fn switch_on_blocks_like_the_default() {
        let w = world("proj");
        blocked(&hook(
            &w,
            &valid_stop(&w.marked, "t1"),
            Run {
                env: &[("BRAIND_STOP_SWEEP", "1")],
                ..Run::default()
            },
        ));
    }

    #[test]
    fn a_legacy_opt_in_file_changes_nothing() {
        let w = world("proj");
        std::fs::write(w.root.join("brainws/.braind/stop-sweep.enabled"), "").unwrap();
        blocked(&hook(&w, &valid_stop(&w.marked, "t1"), Run::default()));
    }

    #[test]
    fn a_resumed_stop_or_a_mistyped_guard_is_silent() {
        let w = world("proj");
        let cwd = w.marked.display();
        for guard in ["true", "\"false\"", "0", "null", "[]"] {
            let body = format!(
                r#"{{"hook_event_name":"Stop","stop_hook_active":{guard},"cwd":"{cwd}","session_id":"s1"}}"#
            );
            silent(&hook(&w, &body, Run::default()));
        }
        let no_guard = format!(r#"{{"hook_event_name":"Stop","cwd":"{cwd}","session_id":"s1"}}"#);
        silent(&hook(&w, &no_guard, Run::default()));
        assert!(ledger(&w).is_empty());
    }

    #[test]
    fn duplicate_keys_are_silent_so_the_loop_guard_cannot_be_overridden() {
        let w = world("proj");
        let cwd = w.marked.display();
        let bad = [
            // The guard is true first, false last: a last-wins parse would block.
            format!(
                r#"{{"hook_event_name":"Stop","stop_hook_active":true,"stop_hook_active":false,"cwd":"{cwd}","session_id":"s1"}}"#
            ),
            format!(
                r#"{{"hook_event_name":"Stop","stop_hook_active":false,"cwd":"{cwd}","session_id":"s1","session_id":"s2"}}"#
            ),
        ];
        for body in &bad {
            silent(&hook(&w, body, Run::default()));
        }
        assert!(ledger(&w).is_empty());
    }

    #[test]
    fn malformed_payloads_are_silent() {
        let w = world("proj");
        let cwd = w.marked.display();
        let hdr = r#""hook_event_name":"Stop","stop_hook_active":false"#;
        let bad = [
            "not json".to_string(),
            String::new(),
            "[\"Stop\",false,\"s1\",\"/x\"]".to_string(),
            format!(r#"{{{hdr},"cwd":"{cwd}"}}"#),
            format!(r#"{{{hdr},"cwd":"{cwd}","session_id":"   "}}"#),
            format!(r#"{{{hdr},"cwd":"{cwd}","session_id":7}}"#),
            format!(r#"{{{hdr},"cwd":7,"session_id":"s1"}}"#),
            format!(r#"{{{hdr},"session_id":"s1"}}"#),
            format!(r#"{{{hdr},"cwd":"{cwd}","session_id":"s1","turn_id":7}}"#),
            format!(
                r#"{{"hook_event_name":"SessionStart","stop_hook_active":false,"cwd":"{cwd}","session_id":"s1"}}"#
            ),
            format!(r#"{{"stop_hook_active":false,"cwd":"{cwd}","session_id":"s1"}}"#),
        ];
        for body in &bad {
            silent(&hook(&w, body, Run::default()));
        }
        assert!(ledger(&w).is_empty());
    }

    #[test]
    fn an_empty_cwd_is_silent_even_with_a_marker_in_the_process_cwd() {
        // PathBuf::from("") resolves to the hook's own cwd, so an accepted
        // empty cwd would sweep on a malformed payload.
        let w = world("proj");
        let body = valid_stop(&w.marked, "t1").replacen(
            &format!("\"cwd\":\"{}\"", w.marked.display()),
            "\"cwd\":\"\"",
            1,
        );
        assert!(body.contains("\"cwd\":\"\""), "{body}");
        silent(&hook(
            &w,
            &body,
            Run {
                workdir: Some(w.root.join("brainws")),
                ..Run::default()
            },
        ));
        assert!(ledger(&w).is_empty());
    }

    #[test]
    fn an_unscoped_cwd_is_silent() {
        let w = world("proj");
        silent(&hook(&w, &valid_stop(&w.bare, "t1"), Run::default()));
        assert!(ledger(&w).is_empty());
    }

    #[test]
    fn an_invalid_marker_is_silent() {
        let w = world("proj");
        std::fs::write(
            w.root.join("brainws/.braind/brain.toml"),
            "brain = \"Not A Brain!\"\n",
        )
        .unwrap();
        silent(&hook(&w, &valid_stop(&w.marked, "t1"), Run::default()));
    }

    #[test]
    fn an_unwritable_home_is_silent() {
        let w = world("proj");
        let file = w.root.join("a-file");
        std::fs::write(&file, "x").unwrap();
        silent(&hook(
            &w,
            &valid_stop(&w.marked, "t1"),
            Run {
                home: Some(file.join("home")),
                ..Run::default()
            },
        ));
    }

    #[test]
    fn headless_and_server_argv_tokens_are_silent_and_interactive_blocks() {
        for token in ["exec", "serve", "acp", "mxp", "attach"] {
            let w = world("proj");
            silent(&hook(
                &w,
                &valid_stop(&w.marked, "t1"),
                Run {
                    argv: &[token],
                    ..Run::default()
                },
            ));
            assert!(ledger(&w).is_empty(), "{token}");
        }
        let w = world("proj");
        blocked(&hook(
            &w,
            &valid_stop(&w.marked, "t1"),
            Run {
                argv: &["--model", "x", "fix the bug"],
                ..Run::default()
            },
        ));
    }

    #[test]
    fn no_muse_ancestor_is_silent() {
        let w = world("proj");
        for launcher in [Some("museum"), Some("notmuse-bin-1"), None] {
            silent(&hook(
                &w,
                &valid_stop(&w.marked, "t1"),
                Run {
                    launcher,
                    ..Run::default()
                },
            ));
        }
        assert!(ledger(&w).is_empty());
    }

    #[test]
    fn dedup_c_suppresses_a_repeat_and_a_distinct_turn_inside_the_window() {
        let w = world("proj");
        blocked(&hook(&w, &valid_stop(&w.marked, "t1"), Run::default()));
        silent(&hook(&w, &valid_stop(&w.marked, "t1"), Run::default()));
        silent(&hook(&w, &valid_stop(&w.marked, "t2"), Run::default()));
        assert_eq!(ledger(&w).len(), 1);
    }

    #[test]
    fn a_zero_window_sweeps_every_stop() {
        let w = world("proj");
        let r = || Run {
            env: &[("BRAIND_STOP_SWEEP_COOLDOWN_SECS", "0")],
            ..Run::default()
        };
        blocked(&hook(&w, &valid_stop(&w.marked, "t1"), r()));
        blocked(&hook(&w, &valid_stop(&w.marked, "t1"), r()));
        assert_eq!(ledger(&w).len(), 2);
    }

    #[test]
    fn the_reason_fits_its_budget_and_pins_both_verb_shapes() {
        let name = "a".repeat(64);
        let w = world(&name);
        let out = hook(&w, &valid_stop(&w.marked, "t1"), Run::default());
        assert_eq!(out.status.code(), Some(0));
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.ends_with("}\n") && text.matches('\n').count() == 1);
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["decision"], "block");
        assert_eq!(v.as_object().unwrap().len(), 2);
        let reason = v["reason"].as_str().unwrap();
        let tokens = brain_core::chunk::est_tokens(reason);
        assert!(tokens <= 200, "{tokens} tokens");
        // learn omits brain; the marker brain appears only in the fallback
        assert!(reason.contains("mcp__brains.learn {title,body,kind,evidence}"));
        assert!(reason.contains("mcp__brains.relearn {ref,changes:{body},reason}"));
        assert_eq!(reason.matches(&name).count(), 1);
        let fallback = reason.find("no write target").unwrap();
        assert!(reason.find(&name).unwrap() > fallback);
        let learn_shape = reason.find("evidence}").unwrap();
        assert!(!reason[..learn_shape].contains("brain:"));
    }
}

/// The codex module covers contract plan/braind-hooks:01M900EEEANZD7NEJG92RK5C30
/// (rev 3: codex Stop wire, the conditional keep-the-answer reason R_CODEX,
/// the nearest-`codex`-ancestor headless gate) under the owner pair N + C
/// (01M8ZZAW24ZV574KTGGK7Y2SZ8). A fake `codex` launcher (a symlink to
/// /bin/sh) is the ancestor; no real codex binary is ever involved, and
/// nothing here reads a transcript.
mod codex {
    use std::io::Write;
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::process::{Command, Output, Stdio};

    use serde_json::{json, Value};

    /// The hook runs under a shell that is not exec-optimized away, so its
    /// parent is the fake `codex`; a non-zero hook exit lands on stderr.
    const SCRIPT: &str = r#""$HOOK_BIN" hook stop --harness codex; rc=$?; [ "$rc" -eq 0 ] || echo "hook exit $rc" >&2; true"#;
    /// An outer fake launcher that starts the inner one as its child.
    const NEST: &str = r#""$INNER" -c "$INNER_SCRIPT" $INNER_ARGS; true"#;

    struct Env {
        home: tempfile::TempDir,
        cwd: tempfile::TempDir,
        bin: tempfile::TempDir,
    }

    fn marked(dir: &Path, brain: &str) {
        std::fs::create_dir_all(dir.join(".braind")).unwrap();
        std::fs::write(
            dir.join(".braind/brain.toml"),
            format!("brain = \"{brain}\"\n"),
        )
        .unwrap();
    }

    fn env() -> Env {
        let e = Env {
            home: tempfile::tempdir().unwrap(),
            cwd: tempfile::tempdir().unwrap(),
            bin: tempfile::tempdir().unwrap(),
        };
        marked(e.cwd.path(), "proj");
        for name in ["codex", "notcodex"] {
            symlink("/bin/sh", e.bin.path().join(name)).unwrap();
        }
        // a second launcher so a chain can hold two `codex` basenames
        std::fs::create_dir(e.bin.path().join("outer")).unwrap();
        symlink("/bin/sh", e.bin.path().join("outer/codex")).unwrap();
        e
    }

    impl Env {
        fn payload(&self) -> Value {
            json!({
                "hook_event_name": "Stop",
                "session_id": "sess-1",
                "turn_id": "turn-1",
                "stop_hook_active": false,
                "last_assistant_message": "Here is the answer.",
                "cwd": self.cwd.path(),
                // never read: present so a parser that peeked would be caught
                "transcript_path": "/nonexistent/rollout.jsonl",
            })
        }

        fn ledger_lines(&self) -> Vec<Value> {
            std::fs::read_to_string(self.home.path().join("hooks/counters.jsonl"))
                .unwrap_or_default()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect()
        }

        fn run_as(
            &self,
            ancestor: &str,
            argv: &[&str],
            stdin: &[u8],
            vars: &[(&str, &str)],
        ) -> Output {
            let mut cmd = Command::new(self.bin.path().join(ancestor));
            cmd.arg("-c").arg(SCRIPT).args(argv);
            self.spawn(cmd, stdin, vars)
        }

        fn run(&self, argv: &[&str], payload: &Value, vars: &[(&str, &str)]) -> Output {
            self.run_as("codex", argv, payload.to_string().as_bytes(), vars)
        }

        /// An `outer_argv` codex launcher above an `inner_argv` codex
        /// launcher above the hook.
        fn run_nested(&self, outer_argv: &[&str], inner_argv: &[&str], payload: &Value) -> Output {
            let mut cmd = Command::new(self.bin.path().join("outer/codex"));
            cmd.arg("-c").arg(NEST).args(outer_argv);
            let inner_args = inner_argv.join(" ");
            self.spawn(
                cmd,
                payload.to_string().as_bytes(),
                &[
                    ("INNER", self.bin.path().join("codex").to_str().unwrap()),
                    ("INNER_SCRIPT", SCRIPT),
                    ("INNER_ARGS", &inner_args),
                ],
            )
        }

        fn spawn(&self, mut cmd: Command, stdin: &[u8], vars: &[(&str, &str)]) -> Output {
            cmd.env("HOOK_BIN", env!("CARGO_BIN_EXE_braind"))
                .env("BRAIND_HOME", self.home.path())
                .env_remove("BRAIND_STOP_SWEEP")
                .env_remove("BRAIND_STOP_SWEEP_COOLDOWN_SECS")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            for (k, v) in vars {
                cmd.env(k, v);
            }
            let mut child = cmd.spawn().unwrap();
            let _ = child.stdin.take().unwrap().write_all(stdin);
            child.wait_with_output().unwrap()
        }
    }

    fn stdout(out: &Output) -> String {
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        assert!(out.stderr.is_empty(), "stderr not silent: {out:?}");
        String::from_utf8(out.stdout.clone()).unwrap()
    }

    /// The no-op is empty stdout, exit 0.
    fn assert_silent(out: &Output) {
        assert_eq!(stdout(out), "", "{out:?}");
    }

    /// The decoded block answer: exactly `{decision, reason}`, one line.
    fn blocked(out: &Output) -> String {
        let text = stdout(out);
        assert!(
            text.ends_with('\n') && text.matches('\n').count() == 1,
            "{text:?}"
        );
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v.as_object().unwrap().len(), 2, "{v}");
        assert_eq!(v["decision"], "block");
        v["reason"].as_str().unwrap().to_string()
    }

    // 1
    #[test]
    fn an_interactive_stop_blocks_and_ledgers_one_codex_sweep() {
        for argv in [&[][..], &["fix the bug"], &["resume"]] {
            let e = env();
            blocked(&e.run(argv, &e.payload(), &[]));
            let lines = e.ledger_lines();
            assert_eq!(lines.len(), 1, "{argv:?}: {lines:?}");
            assert_eq!(lines[0]["event"], "StopSweep");
            assert_eq!(lines[0]["harness"], "codex");
            assert_eq!(lines[0]["session_id"], "sess-1");
            assert_eq!(lines[0]["turn_id"], "turn-1");
            assert_eq!(lines[0]["brain"], "proj");
        }
    }

    // 2
    #[test]
    fn guard_fields_and_malformed_payloads_stay_silent() {
        let e = env();
        let good = e.payload().to_string();
        let mut cases: Vec<Vec<u8>> = vec![
            b"not json".to_vec(),
            b"\xff\xfe".to_vec(),
            b"".to_vec(),
            b"[]".to_vec(),
            format!("{good}{good}").into_bytes(),
            // a duplicate of a consumed field refuses; never "last wins"
            good.replacen(
                "\"stop_hook_active\":false",
                "\"stop_hook_active\":true,\"stop_hook_active\":false",
                1,
            )
            .into_bytes(),
            good.replacen(
                "\"turn_id\":\"turn-1\"",
                "\"turn_id\":\"a\",\"turn_id\":\"turn-1\"",
                1,
            )
            .into_bytes(),
        ];
        for (field, value) in [
            ("stop_hook_active", json!(true)),
            ("stop_hook_active", json!("false")),
            ("hook_event_name", json!("SubagentStop")),
            ("last_assistant_message", json!("")),
            ("last_assistant_message", json!(null)),
            ("last_assistant_message", json!(7)),
            ("session_id", json!("")),
            ("session_id", json!(" \t ")),
            ("session_id", json!(7)),
            ("turn_id", json!(7)),
            ("cwd", json!(7)),
        ] {
            let mut p = e.payload();
            p[field] = value;
            cases.push(p.to_string().into_bytes());
        }
        for field in [
            "hook_event_name",
            "session_id",
            "stop_hook_active",
            "last_assistant_message",
            "cwd",
        ] {
            let mut p = e.payload();
            p.as_object_mut().unwrap().remove(field);
            cases.push(p.to_string().into_bytes());
        }
        for stdin in cases {
            assert_silent(&e.run_as("codex", &[], &stdin, &[]));
        }
        assert!(e.ledger_lines().is_empty());
    }

    #[test]
    fn a_positional_array_payload_is_silent() {
        // a derived struct also deserializes from a JSON array, in field order
        let e = env();
        let cwd = e.cwd.path();
        let array = json!([
            "Stop",
            "sess-1",
            "turn-1",
            false,
            "Here is the answer.",
            cwd
        ])
        .to_string();
        for stdin in [array.clone(), format!("  \n\t{array}")] {
            assert_silent(&e.run_as("codex", &[], stdin.as_bytes(), &[]));
        }
        assert!(e.ledger_lines().is_empty());
        // control: the same values as an object block
        blocked(&e.run(&[], &e.payload(), &[]));
    }

    #[test]
    fn a_missing_turn_id_is_allowed_and_ledgers_null() {
        let e = env();
        let mut p = e.payload();
        p.as_object_mut().unwrap().remove("turn_id");
        blocked(&e.run(&[], &p, &[]));
        assert!(e.ledger_lines()[0]["turn_id"].is_null());
    }

    // 3
    #[test]
    fn every_headless_argv_token_is_silent_with_zero_ledger_lines() {
        let e = env();
        for argv in [
            &["exec", "x"][..],
            &["e", "x"],
            &["review"],
            &["review", "--uncommitted"],
            &["app-server"],
            &["app-server", "--listen", "stdio://"],
            &["app-server", "--managed-daemon"],
            &["app-server", "--listen", "unix://"],
            &[
                "app-server",
                "--listen",
                "ws://127.0.0.1:8080",
                "--managed-daemon",
            ],
            &[
                "app-server",
                "--listen",
                "unix://",
                "--managed-daemon",
                "--json",
            ],
            &["mcp-server"],
            &["mcp"],
            &["--json"],
            &["--output-last-message", "x"],
            &["--output-last-message=x"],
            &["--output-schema", "x"],
            // a token among interactive ones still suppresses
            &["--model", "m", "exec"],
        ] {
            assert_silent(&e.run(argv, &e.payload(), &[]));
        }
        assert!(e.ledger_lines().is_empty(), "{:?}", e.ledger_lines());
        // an explicit switch-on does not lift the headless gate
        assert_silent(&e.run(&["exec", "x"], &e.payload(), &[("BRAIND_STOP_SWEEP", "1")]));
        assert!(e.ledger_lines().is_empty());
    }

    #[test]
    fn tui_managed_app_server_daemon_is_interactive() {
        for argv in [
            &[
                "app-server",
                "--listen",
                "unix://",
                "--analytics-default-enabled",
                "--managed-daemon",
            ][..],
            &[
                "app-server",
                "--listen=unix:///tmp/codex.sock",
                "--managed-daemon",
            ],
        ] {
            let e = env();
            blocked(&e.run(argv, &e.payload(), &[]));
            assert_eq!(e.ledger_lines().len(), 1, "{argv:?}");
        }
    }

    #[test]
    fn the_nearest_codex_ancestor_decides_a_nested_chain() {
        // an app-server nearest the hook is headless, whatever sits above
        let e = env();
        assert_silent(&e.run_nested(&[], &["app-server"], &e.payload()));
        assert!(e.ledger_lines().is_empty());
        // a TUI nearest the hook is interactive even under an app-server
        let e = env();
        blocked(&e.run_nested(&["app-server"], &[], &e.payload()));
        assert_eq!(e.ledger_lines().len(), 1);
    }

    // 4
    #[test]
    fn no_marker_no_codex_ancestor_or_switch_off_is_silent() {
        let e = env();
        std::fs::remove_dir_all(e.cwd.path().join(".braind")).unwrap();
        assert_silent(&e.run(&[], &e.payload(), &[]));

        let e = env();
        assert_silent(&e.run_as("notcodex", &[], e.payload().to_string().as_bytes(), &[]));
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_braind"));
        cmd.args(["hook", "stop", "--harness", "codex"]);
        assert_silent(&e.spawn(cmd, e.payload().to_string().as_bytes(), &[]));

        for off in ["0", "false", "no", "off"] {
            assert_silent(&e.run(&[], &e.payload(), &[("BRAIND_STOP_SWEEP", off)]));
        }
        assert!(e.ledger_lines().is_empty());
    }

    // 5
    #[test]
    fn a_second_stop_in_the_window_is_silent_and_window_zero_blocks() {
        let e = env();
        blocked(&e.run(&[], &e.payload(), &[]));
        assert_silent(&e.run(&[], &e.payload(), &[]));
        // option C: a new turn id of the same session is still inside the window
        let mut next = e.payload();
        next["turn_id"] = json!("turn-2");
        assert_silent(&e.run(&[], &next, &[]));
        assert_eq!(e.ledger_lines().len(), 1);
        let mut other = e.payload();
        other["session_id"] = json!("sess-2");
        blocked(&e.run(&[], &other, &[]));
        blocked(&e.run(
            &[],
            &e.payload(),
            &[("BRAIND_STOP_SWEEP_COOLDOWN_SECS", "0")],
        ));
        assert_eq!(e.ledger_lines().len(), 3);
    }

    // 6
    #[test]
    fn the_reason_is_the_conditional_keep_the_answer_text() {
        let e = env();
        let reason = blocked(&e.run(&[], &e.payload(), &[]));
        assert!(
            reason.starts_with("If the session instructions allow it, "),
            "{reason}"
        );
        assert!(
            reason.contains(
                "Skip this if nothing durable was established or I restricted tools, writes or output."
            ),
            "{reason}"
        );
        assert!(
            reason.ends_with("Keep the answer to my original question in your final reply."),
            "{reason}"
        );
        for banned in ["confirm", "No record", "status"] {
            assert!(!reason.contains(banned), "{banned}: {reason}");
        }
        // the marker brain appears once, only in the no-write-target fallback
        assert_eq!(reason.matches("proj").count(), 1, "{reason}");
        let (head, fallback) = reason.split_once("`no write target`").unwrap();
        assert!(
            !head.contains("proj") && fallback.contains("brain:\"proj\""),
            "{reason}"
        );
        // learn omits brain and carries evidence; relearn has its shape
        assert!(
            head.contains(
                "`learn` tool {title,body,kind,evidence} with evidence you read, omitting brain"
            ),
            "{reason}"
        );
        assert!(
            reason.contains("`relearn {ref,changes:{body},reason}`"),
            "{reason}"
        );
        assert!(!reason.contains("<marker>"), "{reason}");
    }

    #[test]
    fn the_reason_fits_two_hundred_tokens_for_a_64_char_brain_name() {
        let long = "a".repeat(64);
        let e = env();
        marked(e.cwd.path(), &long);
        let reason = blocked(&e.run(&[], &e.payload(), &[]));
        assert!(reason.contains(&long));
        let tokens = brain_core::chunk::est_tokens(&reason);
        assert!(tokens <= 200, "{tokens} est_tokens");
    }

    // 7
    #[test]
    fn policy_reason_codex_prints_a_stable_digest_of_the_unsubstituted_reason() {
        let policy = |args: &[&str]| {
            let out = Command::new(env!("CARGO_BIN_EXE_braind"))
                .args(["hook", "policy"])
                .args(args)
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(0), "{out:?}");
            assert!(out.stderr.is_empty(), "{out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        let first = policy(&["--reason", "codex"]);
        assert_eq!(first, policy(&["--reason", "codex"]));
        let v: Value = serde_json::from_str(&first).unwrap();
        assert_eq!(v.as_object().unwrap().len(), 1, "{v}");
        let digest = v["reason_sha256"].as_str().unwrap();
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()), "{digest}");
        assert_eq!(digest, braind::hook::codex::reason_sha256());
        // the placeholder stays unsubstituted in the digested text
        assert!(braind::hook::codex::R_CODEX.contains("<marker>"));
        // an unknown reason is the no-op; the bare policy line is unchanged
        assert_eq!(policy(&["--reason", "nope"]), "");
        assert_eq!(policy(&[]), "{\"interactive\":\"N\",\"dedup\":\"C\"}\n");
    }

    #[test]
    fn the_digest_follows_the_reason_text() {
        use sha2::{Digest, Sha256};
        let hex = |s: &str| format!("{:x}", Sha256::digest(s.as_bytes()));
        let r = braind::hook::codex::R_CODEX;
        assert_eq!(braind::hook::codex::reason_sha256(), hex(r));
        assert_ne!(braind::hook::codex::reason_sha256(), hex(&format!("{r} ")));
    }
}

/// `mod claude` covers contract plan/braind-hooks:01M900DEQMNJJ4Q5EVHRYRWWB1
/// (rev 3, R4-1): the Stop sweep under N + C for a `claude` ancestor whose
/// stdout is a terminal. The fake ancestor is `/bin/sh` under the name
/// `claude`; its stdout is a real pseudo-terminal (util-linux `script`), a
/// pipe, a file or /dev/null, and the hook's own stdin/stdout/exit code go
/// through files so the ancestor's stdout stays what the case says.
mod claude {
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::process::{Command, Stdio};

    use serde_json::{json, Value};

    /// The fake `claude` records what its own fd 1 is, so a negative can
    /// never pass for the wrong reason, then runs the hook below an inner
    /// shell (the trailing `true` keeps the outer one from exec-optimizing
    /// away). The redirections live in the INNER shell on purpose: dash
    /// applies a command's redirections in the parent shell for the
    /// command's duration, which would repoint the ancestor's own fd 1.
    const SCRIPT: &str = r#"fd1=$(readlink /proc/$$/fd/1); echo "$fd1" > "$FD1"; /bin/sh -c '"$HOOK_BIN" hook stop --harness claude < "$PAYLOAD" > "$OUT" 2> "$ERR"; echo $? > "$RC"'; true"#;
    /// What `script -c` runs: the fake ancestor with its argv tokens.
    const UNDER_PTY: &str = r#""$FAKE" -c "$SCRIPT" $CLAUDE_ARGV"#;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Stdout {
        Pty,
        Pipe,
        File,
        Null,
    }

    struct Env {
        home: tempfile::TempDir,
        cwd: tempfile::TempDir,
        bin: tempfile::TempDir,
        work: tempfile::TempDir,
    }

    struct Ran {
        stdout: String,
        stderr: String,
        rc: String,
        /// Where the fake ancestor's own fd 1 pointed.
        fd1: String,
    }

    fn marked(dir: &Path, brain: &str) {
        std::fs::create_dir_all(dir.join(".braind")).unwrap();
        std::fs::write(
            dir.join(".braind/brain.toml"),
            format!("brain = \"{brain}\"\n"),
        )
        .unwrap();
    }

    fn env() -> Env {
        let e = Env {
            home: tempfile::tempdir().unwrap(),
            cwd: tempfile::tempdir().unwrap(),
            bin: tempfile::tempdir().unwrap(),
            work: tempfile::tempdir().unwrap(),
        };
        marked(e.cwd.path(), "proj");
        for name in ["claude", "notclaude"] {
            symlink("/bin/sh", e.bin.path().join(name)).unwrap();
        }
        e
    }

    /// Whether a pseudo-terminal can be opened here. A pty case that cannot
    /// run fails, so it is never reported as passed without having run;
    /// `BRAIND_ALLOW_MISSING_TEST_TOOLS=1` accepts the gap and skips it instead.
    fn pty_available() -> bool {
        let ok = Command::new("script")
            .args(["-q", "-e", "-c", "true", "/dev/null"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            let need = "util-linux `script` with a pty";
            assert!(
                std::env::var_os("BRAIND_ALLOW_MISSING_TEST_TOOLS").is_some(),
                "this test needs {need}; set BRAIND_ALLOW_MISSING_TEST_TOOLS=1 to skip it"
            );
            eprintln!("SKIPPED: needs {need}");
        }
        ok
    }

    impl Env {
        fn payload(&self) -> Value {
            json!({
                "hook_event_name": "Stop",
                "session_id": "sess-1",
                "stop_hook_active": false,
                "cwd": self.cwd.path(),
                // never read: present so a parser that peeked would be caught
                "transcript_path": "/nonexistent/transcript.jsonl",
                "permission_mode": "default",
            })
        }

        fn ledger_lines(&self) -> Vec<Value> {
            std::fs::read_to_string(self.home.path().join("hooks/counters.jsonl"))
                .unwrap_or_default()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect()
        }

        /// `ancestor` (a name under `bin`) runs the hook with `argv` tokens
        /// and the given stdout kind; `stdin` is the hook's payload.
        fn run_as(
            &self,
            ancestor: &str,
            argv: &[&str],
            kind: Stdout,
            stdin: &[u8],
            vars: &[(&str, &str)],
        ) -> Ran {
            self.exec(ancestor, argv, kind, stdin, vars, false)
        }

        /// Like `run_as`, but the whole chain is detached (`setsid -f`) so
        /// it is reparented to init and no real `claude` (the one this
        /// suite may itself run under) can sit above the fake ancestor.
        fn run_orphan(&self, ancestor: &str, kind: Stdout, stdin: &[u8]) -> Ran {
            self.exec(ancestor, &[], kind, stdin, &[], true)
        }

        fn exec(
            &self,
            ancestor: &str,
            argv: &[&str],
            kind: Stdout,
            stdin: &[u8],
            vars: &[(&str, &str)],
            orphan: bool,
        ) -> Ran {
            let w = self.work.path();
            std::fs::write(w.join("payload"), stdin).unwrap();
            for f in ["out", "err", "rc", "fd1"] {
                let _ = std::fs::remove_file(w.join(f));
            }
            let fake = self.bin.path().join(ancestor);
            let (program, args): (&str, Vec<&str>) = match kind {
                Stdout::Pty => ("script", vec!["-q", "-e", "-c", UNDER_PTY, "/dev/null"]),
                _ => (fake.to_str().unwrap(), [&["-c", SCRIPT][..], argv].concat()),
            };
            let mut cmd = if orphan {
                let mut c = Command::new("setsid");
                c.arg("-f").arg(program).args(&args);
                c
            } else {
                let mut c = Command::new(program);
                c.args(&args);
                c
            };
            cmd.env("HOOK_BIN", env!("CARGO_BIN_EXE_braind"))
                .env("FAKE", &fake)
                .env("SCRIPT", SCRIPT)
                .env("CLAUDE_ARGV", argv.join(" "))
                .env("PAYLOAD", w.join("payload"))
                .env("OUT", w.join("out"))
                .env("ERR", w.join("err"))
                .env("RC", w.join("rc"))
                .env("FD1", w.join("fd1"))
                .env("BRAIND_HOME", self.home.path())
                .env_remove("BRAIND_STOP_SWEEP")
                .env_remove("BRAIND_STOP_SWEEP_COOLDOWN_SECS")
                .stdin(Stdio::null())
                .stderr(Stdio::null());
            for (k, v) in vars {
                cmd.env(k, v);
            }
            match kind {
                Stdout::Pty | Stdout::Null => cmd.stdout(Stdio::null()),
                Stdout::Pipe => cmd.stdout(Stdio::piped()),
                Stdout::File => cmd.stdout(std::fs::File::create(w.join("claude-stdout")).unwrap()),
            };
            let status = cmd.spawn().unwrap().wait_with_output().unwrap().status;
            assert!(status.success(), "{status:?}");
            if orphan {
                for _ in 0..200 {
                    if std::fs::read_to_string(w.join("rc")).is_ok_and(|s| !s.is_empty()) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
            let read = |f: &str| std::fs::read_to_string(w.join(f)).unwrap_or_default();
            let ran = Ran {
                stdout: read("out"),
                stderr: read("err"),
                rc: read("rc").trim().to_string(),
                fd1: read("fd1").trim().to_string(),
            };
            assert_eq!(ran.rc, "0", "the hook must exit 0: {:?}", ran.stderr);
            assert!(ran.stderr.is_empty(), "stderr not silent: {:?}", ran.stderr);
            // the case's stdout kind is what the ancestor really had
            match kind {
                Stdout::Pty => assert!(ran.fd1.starts_with("/dev/pts/"), "{}", ran.fd1),
                Stdout::Pipe => assert!(ran.fd1.starts_with("pipe:"), "{}", ran.fd1),
                Stdout::File => assert!(ran.fd1.ends_with("claude-stdout"), "{}", ran.fd1),
                Stdout::Null => assert_eq!(ran.fd1, "/dev/null"),
            }
            ran
        }

        /// The interactive case: the ancestor's stdout is a pty.
        fn run(&self, argv: &[&str], payload: &Value, vars: &[(&str, &str)]) -> Ran {
            self.run_as(
                "claude",
                argv,
                Stdout::Pty,
                payload.to_string().as_bytes(),
                vars,
            )
        }
    }

    fn assert_silent(r: &Ran) {
        assert_eq!(r.stdout, "", "{:?}", r.stdout);
    }

    /// The decoded block answer: exactly `{decision, reason}`, one line.
    fn blocked(r: &Ran) -> String {
        assert!(
            r.stdout.ends_with('\n') && r.stdout.matches('\n').count() == 1,
            "{:?}",
            r.stdout
        );
        let v: Value = serde_json::from_str(&r.stdout).unwrap();
        assert_eq!(v.as_object().unwrap().len(), 2, "{v}");
        assert_eq!(v["decision"], "block");
        v["reason"].as_str().unwrap().to_string()
    }

    // 1
    #[test]
    fn an_interactive_stop_on_a_pty_blocks_and_ledgers_one_claude_sweep() {
        if !pty_available() {
            return;
        }
        for argv in [&[][..], &["--model", "opus"], &["--continue"], &["fix"]] {
            let e = env();
            let reason = blocked(&e.run(argv, &e.payload(), &[]));
            let lines = e.ledger_lines();
            assert_eq!(lines.len(), 1, "{argv:?}: {lines:?}");
            assert_eq!(lines[0]["event"], "StopSweep");
            assert_eq!(lines[0]["harness"], "claude");
            assert_eq!(lines[0]["session_id"], "sess-1");
            assert!(lines[0]["turn_id"].is_null());
            assert_eq!(lines[0]["brain"], "proj");
            // the marker brain is named only in the fallback clause
            assert_eq!(reason.matches("proj").count(), 1, "{reason}");
            let (head, fallback) = reason.split_once("no write target").unwrap();
            assert!(
                !head.contains("proj") && fallback.contains("proj"),
                "{reason}"
            );
        }
    }

    // 2: R4-1 negatives
    #[test]
    fn a_pipe_a_file_or_dev_null_for_the_ancestors_stdout_is_silent() {
        let e = env();
        let stdin = e.payload().to_string();
        for kind in [Stdout::Pipe, Stdout::File, Stdout::Null] {
            assert_silent(&e.run_as("claude", &[], kind, stdin.as_bytes(), &[]));
            // an explicit switch-on does not substitute for a terminal
            assert_silent(&e.run_as(
                "claude",
                &[],
                kind,
                stdin.as_bytes(),
                &[("BRAIND_STOP_SWEEP", "1")],
            ));
        }
        assert!(e.ledger_lines().is_empty(), "{:?}", e.ledger_lines());
    }

    // 3
    #[test]
    fn guard_fields_and_malformed_payloads_stay_silent() {
        if !pty_available() {
            return;
        }
        let e = env();
        let good = e.payload().to_string();
        let mut cases: Vec<Vec<u8>> = vec![
            b"not json".to_vec(),
            b"\xff\xfe".to_vec(),
            b"".to_vec(),
            b"[]".to_vec(),
            format!("{good}{good}").into_bytes(),
            // a duplicate of a consumed field refuses; never "last wins"
            good.replacen(
                "\"stop_hook_active\":false",
                "\"stop_hook_active\":true,\"stop_hook_active\":false",
                1,
            )
            .into_bytes(),
        ];
        for (field, value) in [
            ("stop_hook_active", json!(true)),
            ("stop_hook_active", json!("false")),
            ("stop_hook_active", json!(null)),
            ("hook_event_name", json!("SubagentStop")),
            ("hook_event_name", json!("stop")),
            ("session_id", json!("")),
            ("session_id", json!(" \t ")),
            ("session_id", json!(7)),
            ("cwd", json!("")),
            ("cwd", json!(7)),
            ("background_tasks", json!([{"id": "b1"}])),
            ("background_tasks", json!("none")),
            ("background_tasks", json!(null)),
        ] {
            let mut p = e.payload();
            p[field] = value;
            cases.push(p.to_string().into_bytes());
        }
        for field in ["hook_event_name", "session_id", "stop_hook_active", "cwd"] {
            let mut p = e.payload();
            p.as_object_mut().unwrap().remove(field);
            cases.push(p.to_string().into_bytes());
        }
        for stdin in cases {
            assert_silent(&e.run_as("claude", &[], Stdout::Pty, &stdin, &[]));
        }
        assert!(e.ledger_lines().is_empty(), "{:?}", e.ledger_lines());
    }

    #[test]
    fn a_positional_array_is_silent_and_an_empty_background_list_or_leading_space_is_fine() {
        if !pty_available() {
            return;
        }
        let e = env();
        let array = json!(["Stop", "sess-1", false, e.cwd.path()]).to_string();
        for stdin in [array.clone(), format!("  \n\t{array}")] {
            assert_silent(&e.run_as("claude", &[], Stdout::Pty, stdin.as_bytes(), &[]));
        }
        assert!(e.ledger_lines().is_empty());
        // controls: an object blocks, with an empty background list too
        let mut p = e.payload();
        p["background_tasks"] = json!([]);
        blocked(&e.run(&[], &p, &[]));
        let e = env();
        blocked(&e.run_as(
            "claude",
            &[],
            Stdout::Pty,
            format!("\n  {}", e.payload()).as_bytes(),
            &[],
        ));
    }

    // 4
    #[test]
    fn every_headless_flag_form_is_silent_even_on_a_pty_with_zero_ledger_lines() {
        if !pty_available() {
            return;
        }
        let e = env();
        for argv in [
            &["-p"][..],
            &["-p", "hi"],
            &["--print"],
            &["--print", "hi"],
            &["--output-format", "json"],
            &["--output-format=stream-json"],
            &["--input-format", "stream-json"],
            &["--input-format=stream-json"],
            &["--json-schema", "{}"],
            &["--json-schema={}"],
            // a headless flag among interactive ones still suppresses
            &["--model", "opus", "-p"],
        ] {
            assert_silent(&e.run(argv, &e.payload(), &[]));
        }
        assert!(e.ledger_lines().is_empty(), "{:?}", e.ledger_lines());
        // an explicit switch-on does not lift the headless gate
        assert_silent(&e.run(&["-p"], &e.payload(), &[("BRAIND_STOP_SWEEP", "1")]));
        assert!(e.ledger_lines().is_empty());
    }

    // 5
    #[test]
    fn no_marker_no_claude_ancestor_switch_off_or_unwritable_home_is_silent() {
        if !pty_available() {
            return;
        }
        let e = env();
        std::fs::remove_dir_all(e.cwd.path().join(".braind")).unwrap();
        assert_silent(&e.run(&[], &e.payload(), &[]));

        // No `claude` ancestor, on a terminal. The chain is detached so a
        // real `claude` above this suite cannot satisfy the walk; the
        // control, same detached chain with the basename `claude`, blocks.
        let c = env();
        let stdin = c.payload().to_string();
        blocked(&c.run_orphan("claude", Stdout::Pty, stdin.as_bytes()));
        let n = env();
        let stdin = n.payload().to_string();
        assert_silent(&n.run_orphan("notclaude", Stdout::Pty, stdin.as_bytes()));
        assert!(n.ledger_lines().is_empty());

        let e = env();
        for off in ["0", "false", "no", "off"] {
            assert_silent(&e.run(&[], &e.payload(), &[("BRAIND_STOP_SWEEP", off)]));
        }
        assert!(e.ledger_lines().is_empty());

        // BRAIND_HOME is a file: the ledger append fails, so no block
        let file = e.work.path().join("not-a-dir");
        std::fs::write(&file, "x").unwrap();
        assert_silent(&e.run(
            &[],
            &e.payload(),
            &[("BRAIND_HOME", file.to_str().unwrap())],
        ));
    }

    // 6
    #[test]
    fn a_second_stop_in_the_window_is_silent_and_window_zero_blocks() {
        if !pty_available() {
            return;
        }
        let e = env();
        blocked(&e.run(&[], &e.payload(), &[]));
        assert_silent(&e.run(&[], &e.payload(), &[]));
        assert_eq!(e.ledger_lines().len(), 1);
        let mut other = e.payload();
        other["session_id"] = json!("sess-2");
        blocked(&e.run(&[], &other, &[]));
        blocked(&e.run(
            &[],
            &e.payload(),
            &[("BRAIND_STOP_SWEEP_COOLDOWN_SECS", "0")],
        ));
        assert_eq!(e.ledger_lines().len(), 3);
    }

    // 7
    #[test]
    fn the_reason_pins_both_claude_tool_spellings_and_fits_the_budget() {
        if !pty_available() {
            return;
        }
        let e = env();
        let reason = blocked(&e.run(&[], &e.payload(), &[]));
        assert!(
            reason.contains(
                "the brains MCP server's `learn` tool (mcp__brains__learn or mcp__plugin_braind_brains__learn) {title,body,kind,evidence}"
            ),
            "{reason}"
        );
        // learn has no `brain` key; the one brain argument is the fallback retry
        assert!(
            !reason.contains("{title,body,kind,evidence,brain"),
            "{reason}"
        );
        assert!(reason.contains("omit brain"), "{reason}");
        assert!(reason.contains("`relearn`"), "{reason}");
        assert!(reason.contains("{ref,changes:{body},reason}"), "{reason}");
        assert!(reason.contains("user's instructions override"), "{reason}");
        assert!(!reason.contains("call_mcp_tool"), "{reason}");

        let long = "a".repeat(64);
        let e = env();
        marked(e.cwd.path(), &long);
        let reason = blocked(&e.run(&[], &e.payload(), &[]));
        assert!(reason.contains(&long));
        let tokens = brain_core::chunk::est_tokens(&reason);
        assert!(tokens <= 200, "{tokens} est_tokens: {reason}");
    }
}
