//! `braind hook stop` adapters through the real binary, one module per
//! harness (each item owns its module; keep them separate).
//!
//! `mod muse` — contract plan/braind-hooks:01M8ZTGA8KA8V3SG2Z0MHZ8A2B
//! (muse wire, DEFAULT-ON in marker workspaces per the owner parity
//! decision 01M90067E9GRS57VWEES8HNEV4). Ported from the retained Stop
//! cases of clients/muse/hooks/tests/test_lifecycle_hooks.sh@7e4f223
//! (VALID_STOP, turn_id "t1") with the opt-in cases inverted.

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
    }

    impl Default for Run<'_> {
        fn default() -> Self {
            Run {
                launcher: Some("muse-bin-1.4.25-R1"),
                argv: &[],
                env: &[],
                home: None,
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
