//! `braind hook stop --harness <h>` adapters through the real binary. The
//! agy module covers contract plan/braind-hooks:01M8ZTG08BCBZJ11FPTKTRDWCG
//! (rev 4: option N; agy wire, argv normalization, reason R) under the
//! owner pair N + C (01M8ZZAW24ZV574KTGGK7Y2SZ8): the hook runs under a
//! fake `agy` ancestor, every case asserts stdout byte-exact, exit 0 and a
//! silent stderr, and nothing here reads a transcript or a prompt.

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
