//! `braind corpus import` (DESIGN-v1 §11 P6) in-process: seed files land
//! strict, a long file becomes the blueprint's two layers (source +
//! grounded summary), a rerun skips, `update` revises.

use std::path::Path;
use std::sync::Arc;

use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::config::Config;
use braind::corpus::{collect, import, parse_seed, ImportOptions, InProcess};
use braind::state::AppState;
use serde_json::{json, Value};

fn state(home: &Path) -> Arc<AppState> {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    let e = Arc::new(HashEmbedder::new(64));
    AppState::open(BraindHome::new(home), config, e.clone(), e).unwrap()
}

fn write(dir: &Path, name: &str, text: &str) {
    std::fs::write(dir.join(name), text).unwrap();
}

const SKILL: &str = "---\ntitle: Attach a brain\nkind: skill\ntopics: [\"skills/braind\"]\nevidence: [{\"type\": \"command\", \"ref\": \"braind:attach {brains: [<name>]}\"}]\n---\n\nCall attach with the brain's name; pass create to make it.\n";

#[tokio::test]
async fn seeds_import_strict_with_a_summary_layer_for_long_files() {
    let seeds = tempfile::tempdir().unwrap();
    write(seeds.path(), "attach.md", SKILL);
    let long_body =
        "## Mandate\n\nOwn the design. ".to_string() + &"Constraints and focus. ".repeat(160);
    write(
        seeds.path(),
        "architect.md",
        &format!(
            "---\ntitle: Architect\nkind: persona\nsummary: \"The architect turns a problem into a design and a plan, and owns the contracts.\"\n---\n\n{long_body}\n"
        ),
    );
    write(seeds.path(), "README.md", "not a seed");
    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    let files = collect(&[seeds.path().to_path_buf()]).unwrap();
    assert_eq!(files.len(), 2, "README is not a seed");
    let parsed: Vec<_> = files
        .iter()
        .map(|f| parse_seed(f, seeds.path()).unwrap())
        .collect();
    let mut caller = InProcess {
        state: &s,
        session: "seed".into(),
    };
    let opts = ImportOptions {
        brain: "skills/braind".into(),
        create: true,
        description: Some("how to use braind".into()),
        update: false,
    };
    let reports = import(&mut caller, &parsed, &opts).await.unwrap();
    let outcomes: Vec<(&str, &str)> = reports
        .iter()
        .map(|r| (r.file.as_str(), r.outcome))
        .collect();
    assert_eq!(
        outcomes,
        [("architect.md", "layered"), ("attach.md", "learned")]
    );

    // The summary is the persona record, grounded in its whole source.
    let architect = &reports[0];
    let (src, summary) = (&architect.refs[0], &architect.refs[1]);
    let rec = braind::tools::dispatch(
        &s,
        "seed",
        "think",
        json!({ "ref": summary, "view": "evidence" }),
    )
    .await
    .unwrap();
    assert_eq!(rec["kind"], "persona");
    assert_eq!(rec["needs_evidence"], false);
    let ev: Vec<&Value> = rec["evidence"].as_array().unwrap().iter().collect();
    assert!(ev[0]["ref"]
        .as_str()
        .unwrap()
        .starts_with(&format!("tester/testhost/{src}#0-")));
    let src_rec =
        braind::tools::dispatch(&s, "seed", "think", json!({ "ref": src, "view": "record" }))
            .await
            .unwrap();
    assert_eq!(src_rec["kind"], "source");
    assert!(src_rec["evidence"][0]["ref"]
        .as_str()
        .unwrap()
        .starts_with("architect.md@"));
    // Seeds are seed tier.
    assert_eq!(src_rec["tier"], "seed");

    // A rerun skips what exists; an edited file revises under `update`.
    let again = import(&mut caller, &parsed, &opts).await.unwrap();
    assert!(again.iter().all(|r| r.outcome == "exists"), "{again:?}");
    write(
        seeds.path(),
        "attach.md",
        &SKILL.replace("pass create to make it", "pass create: true to make it"),
    );
    let edited = parse_seed(&seeds.path().join("attach.md"), seeds.path()).unwrap();
    let updated = import(
        &mut caller,
        std::slice::from_ref(&edited),
        &ImportOptions {
            update: true,
            ..opts.clone()
        },
    )
    .await
    .unwrap();
    assert_eq!(updated[0].outcome, "updated");
    let chain = braind::tools::dispatch(
        &s,
        "seed",
        "think",
        json!({ "ref": updated[0].refs[0], "view": "chain" }),
    )
    .await
    .unwrap();
    assert_eq!(chain["current_rev"], 2);
}

#[tokio::test]
async fn long_files_need_a_summary_and_seeds_are_strict() {
    let seeds = tempfile::tempdir().unwrap();
    write(
        seeds.path(),
        "long.md",
        &format!(
            "---\ntitle: Long\nkind: persona\n---\n\n{}\n",
            "word ".repeat(1000)
        ),
    );
    write(
        seeds.path(),
        "bare-skill.md",
        "---\ntitle: Bare\nkind: skill\n---\n\nno runnable command\n",
    );
    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    let mut caller = InProcess {
        state: &s,
        session: "seed".into(),
    };
    let opts = ImportOptions {
        brain: "p".into(),
        create: true,
        ..Default::default()
    };
    let long = parse_seed(&seeds.path().join("long.md"), seeds.path()).unwrap();
    let err = import(&mut caller, &[long], &opts).await.unwrap_err();
    assert!(err.contains("long.md") && err.contains("summary"), "{err}");
    // Strict: a skill owes a runnable command (§8.4) — the file evidence
    // alone does not satisfy its contract.
    let bare = parse_seed(&seeds.path().join("bare-skill.md"), seeds.path()).unwrap();
    let err = import(&mut caller, &[bare], &opts).await.unwrap_err();
    assert!(err.contains("evidence contract unmet"), "{err}");
}

/// The shipped seeds import strict, and the system describes itself
/// (§8.1 self-test): asking how to create a brain returns the procedure.
#[tokio::test]
async fn the_shipped_braind_seeds_import_and_answer_the_self_test() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let files = collect(&[root.join("seeds/braind")]).unwrap();
    assert_eq!(files.len(), 11, "one procedure per user-facing skill");
    let seeds: Vec<_> = files
        .iter()
        .map(|f| parse_seed(f, &root).unwrap())
        .collect();
    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    let mut caller = InProcess {
        state: &s,
        session: "seed".into(),
    };
    let reports = import(
        &mut caller,
        &seeds,
        &ImportOptions {
            brain: "skills/braind".into(),
            create: true,
            description: Some("how to use braind".into()),
            update: false,
        },
    )
    .await
    .unwrap();
    assert!(
        reports.iter().all(|r| r.outcome == "learned"),
        "{reports:?}"
    );
    for (question, title) in [
        ("how do I create a brain", "Procedure — create a brain"),
        ("how do I forget a false record", "Procedure — forget"),
        ("how do I scheme a plan bundle", "Procedure — scheme a plan"),
    ] {
        let page = braind::tools::dispatch(
            &s,
            "seed",
            "think",
            json!({ "query": question, "brains": ["skills/braind"] }),
        )
        .await
        .unwrap();
        // The answer within the top three, as the routing suite grades:
        // the hash geometry matches words, not intent.
        let top: Vec<&str> = page["results"]
            .as_array()
            .unwrap()
            .iter()
            .take(3)
            .map(|e| e["title"].as_str().unwrap())
            .collect();
        assert!(top.contains(&title), "{question}: {top:?}");
    }
}

/// The shipped personas import strict through the blueprint: each one a
/// `persona` record (the summary for a long file, grounded on its source).
#[tokio::test]
async fn the_shipped_personas_import_through_the_blueprint() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let files = collect(&[root.join("personas")]).unwrap();
    assert_eq!(files.len(), 9);
    let seeds: Vec<_> = files
        .iter()
        .map(|f| parse_seed(f, &root).unwrap_or_else(|e| panic!("{e}")))
        .collect();
    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    let mut caller = InProcess {
        state: &s,
        session: "seed".into(),
    };
    let reports = import(
        &mut caller,
        &seeds,
        &ImportOptions {
            brain: "personas".into(),
            create: true,
            description: Some("agent roles".into()),
            update: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(reports.len(), 9);
    for r in &reports {
        assert!(matches!(r.outcome, "learned" | "layered"), "{r:?}");
        let persona = r.refs.last().unwrap();
        let rec = braind::tools::dispatch(
            &s,
            "seed",
            "think",
            json!({ "ref": persona, "view": "record" }),
        )
        .await
        .unwrap();
        assert_eq!(rec["kind"], "persona", "{r:?}");
    }
    // An agent finds its role by title.
    let page = braind::tools::dispatch(
        &s,
        "seed",
        "think",
        json!({ "query": "Architect", "brains": ["personas"], "filter": { "kind": "persona" } }),
    )
    .await
    .unwrap();
    assert_eq!(page["results"][0]["title"], "Architect", "{page}");
}

/// `--update` revises exactly the record the duplicate refusal names, and
/// carries every declared field — confidence included.
#[tokio::test]
async fn update_resolves_the_holder_exactly_and_carries_confidence() {
    let seeds = tempfile::tempdir().unwrap();
    let file = |confidence: &str| {
        format!(
            "---\ntitle: Pinned fact\nkind: fact\ntier: learned\nconfidence: {confidence}\n---\n\nThe exporter frames with a length prefix.\n"
        )
    };
    write(seeds.path(), "f.md", &file("0.6"));
    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    let mut caller = InProcess {
        state: &s,
        session: "seed".into(),
    };
    let opts = ImportOptions {
        brain: "facts".into(),
        create: true,
        ..Default::default()
    };
    let seed = |dir: &Path| parse_seed(&dir.join("f.md"), dir).unwrap();
    let first = import(&mut caller, &[seed(seeds.path())], &opts)
        .await
        .unwrap();
    // The refusal names the holder, so even a skip reports its pointer.
    let again = import(&mut caller, &[seed(seeds.path())], &opts)
        .await
        .unwrap();
    assert_eq!(again[0].outcome, "exists");
    assert_eq!(again[0].refs, first[0].refs);
    write(seeds.path(), "f.md", &file("0.9"));
    let updated = import(
        &mut caller,
        &[seed(seeds.path())],
        &ImportOptions {
            update: true,
            ..opts.clone()
        },
    )
    .await
    .unwrap();
    assert_eq!(updated[0].outcome, "updated");
    let rec = braind::tools::dispatch(
        &s,
        "seed",
        "think",
        json!({ "ref": updated[0].refs[0], "view": "record" }),
    )
    .await
    .unwrap();
    assert!(
        (rec["confidence"].as_f64().unwrap() - 0.9).abs() < 1e-6,
        "{rec}"
    );
}

/// `kind` and `tier` cannot change on revision, so `--update` refuses a
/// seed that edits either one and leaves the record as it was.
#[tokio::test]
async fn update_refuses_a_changed_kind_or_tier() {
    let seeds = tempfile::tempdir().unwrap();
    let file = |kind: &str, tier: &str, body: &str| {
        format!("---\ntitle: Framing\nkind: {kind}\ntier: {tier}\n---\n\n{body}\n")
    };
    write(
        seeds.path(),
        "f.md",
        &file("fact", "learned", "Frames carry a length prefix."),
    );
    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    let mut caller = InProcess {
        state: &s,
        session: "seed".into(),
    };
    let opts = ImportOptions {
        brain: "facts".into(),
        create: true,
        update: true,
        ..Default::default()
    };
    let seed = |dir: &Path| parse_seed(&dir.join("f.md"), dir).unwrap();
    let first = import(&mut caller, &[seed(seeds.path())], &opts)
        .await
        .unwrap();
    for (kind, tier, needle) in [
        ("decision", "learned", "kind is immutable"),
        ("fact", "seed", "tier is immutable"),
    ] {
        write(
            seeds.path(),
            "f.md",
            &file(kind, tier, "Frames carry a checksum."),
        );
        let err = import(&mut caller, &[seed(seeds.path())], &opts)
            .await
            .expect_err("a changed kind or tier must refuse");
        assert!(err.contains("f.md") && err.contains(needle), "{err}");
    }
    let rec = braind::tools::dispatch(
        &s,
        "seed",
        "think",
        json!({ "ref": first[0].refs[0], "view": "record" }),
    )
    .await
    .unwrap();
    assert_eq!(rec["rev"], 1, "{rec}");
    assert_eq!(rec["kind"], "fact");
    assert_eq!(rec["tier"], "learned");
    assert_eq!(rec["body"], "Frames carry a length prefix.");
}

#[cfg(feature = "grpc")]
mod grpc_t5j {
    use super::*;
    use std::path::PathBuf;

    use braind::corpus::{CorpusTransport, GrpcCaller, ResolvedTransport};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::process::Command;

    fn is_ulid_char(c: char) -> bool {
        matches!(c, '0'..='9' | 'A'..='H' | 'J' | 'K' | 'M' | 'N' | 'P'..='T' | 'V'..='Z')
    }

    fn normalize_ulids(text: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::with_capacity(text.len());
        let mut i = 0;
        while i < chars.len() {
            if is_ulid_char(chars[i]) {
                let mut j = i;
                while j < chars.len() && is_ulid_char(chars[j]) {
                    j += 1;
                }
                if j - i == 26 {
                    out.push_str("<ULID>");
                } else {
                    out.extend(&chars[i..j]);
                }
                i = j;
                continue;
            }
            out.push(chars[i]);
            i += 1;
        }
        out
    }

    fn normalize_json_ulids(v: &Value) -> Value {
        serde_json::from_str(&normalize_ulids(&v.to_string())).unwrap()
    }

    /// Raw TCP/HTTP `POST /mcp` probe that MUST FAIL against a `/mcp`-disabled
    /// scratch daemon, proving the endpoint is genuinely unreachable.
    async fn assert_raw_mcp_probe_fails(port: u16) -> String {
        let addr = format!("127.0.0.1:{port}");
        match tokio::net::TcpStream::connect(&addr).await {
            Err(e) => format!("POST http://{addr}/mcp refused as expected: {e}"),
            Ok(mut stream) => {
                let req = format!(
                    "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                );
                let _ = stream.write_all(req.as_bytes()).await;
                let mut buf = Vec::new();
                let _ = stream.read_to_end(&mut buf).await;
                panic!(
                    "expected /mcp at {addr} to be disabled/unreachable, but connected and got: {}",
                    String::from_utf8_lossy(&buf)
                );
            }
        }
    }

    /// Reserve an ephemeral loopback port and immediately close it so `/mcp`
    /// has a guaranteed-unused port that refuses connections.
    async fn closed_loopback_port() -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        port
    }

    struct GrpcOnlyDaemon {
        state: Arc<AppState>,
        closed_mcp_port: u16,
        grpc_port: u16,
        config: Config,
        handle: tokio::task::JoinHandle<()>,
    }

    impl Drop for GrpcOnlyDaemon {
        fn drop(&mut self) {
            self.handle.abort();
        }
    }

    async fn spawn_grpc_only_daemon(home: &Path) -> GrpcOnlyDaemon {
        let closed_mcp_port = closed_loopback_port().await;
        let grpc_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let grpc_port = grpc_listener.local_addr().unwrap().port();

        // Notice: NO token file is created, and NO HTTP /mcp listener is started.
        std::fs::write(
            home.join("config.toml"),
            format!(
                "[origin]\nuser = \"tester\"\nhost = \"testhost\"\n\n\
                 [daemon]\nbind = \"127.0.0.1\"\nport = {closed_mcp_port}\n\n\
                 [grpc]\nenabled = true\nbind = \"127.0.0.1\"\nport = {grpc_port}\n"
            ),
        )
        .unwrap();
        let config = Config::load(home).unwrap();
        let e = Arc::new(HashEmbedder::new(64));
        let state = AppState::open(BraindHome::new(home), config.clone(), e.clone(), e).unwrap();
        let s = state.clone();
        let handle = tokio::spawn(async move {
            let _ = braind::grpc::serve_with(s, grpc_listener, 256 * 1024).await;
        });
        // Prove /mcp is unreachable before any caller runs.
        assert_raw_mcp_probe_fails(closed_mcp_port).await;
        GrpcOnlyDaemon {
            state,
            closed_mcp_port,
            grpc_port,
            config,
            handle,
        }
    }

    struct HttpDaemon {
        state: Arc<AppState>,
        handle: tokio::task::JoinHandle<()>,
    }

    impl Drop for HttpDaemon {
        fn drop(&mut self) {
            self.handle.abort();
        }
    }

    async fn spawn_http_only_daemon(home: &Path, token: &str) -> HttpDaemon {
        let mcp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mcp_port = mcp_listener.local_addr().unwrap().port();
        std::fs::write(home.join("token"), format!("{token}\n")).unwrap();
        std::fs::write(
            home.join("config.toml"),
            format!(
                "[origin]\nuser = \"tester\"\nhost = \"testhost\"\n\n\
                 [daemon]\nbind = \"127.0.0.1\"\nport = {mcp_port}\n\n\
                 [grpc]\nenabled = false\n"
            ),
        )
        .unwrap();
        let config = Config::load(home).unwrap();
        let e = Arc::new(HashEmbedder::new(64));
        let state = AppState::open(BraindHome::new(home), config, e.clone(), e).unwrap();
        let router = braind::mcp::router(state.clone(), token.to_string());
        let handle = tokio::spawn(async move {
            let _ = axum::serve(mcp_listener, router).await;
        });
        HttpDaemon { state, handle }
    }

    async fn spawn_dual_daemon(
        home: &Path,
        token: &str,
    ) -> (
        Arc<AppState>,
        tokio::task::JoinHandle<()>,
        tokio::task::JoinHandle<()>,
    ) {
        let mcp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mcp_port = mcp_listener.local_addr().unwrap().port();
        let grpc_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let grpc_port = grpc_listener.local_addr().unwrap().port();
        std::fs::write(home.join("token"), format!("{token}\n")).unwrap();
        std::fs::write(
            home.join("config.toml"),
            format!(
                "[origin]\nuser = \"tester\"\nhost = \"testhost\"\n\n\
                 [daemon]\nbind = \"127.0.0.1\"\nport = {mcp_port}\n\n\
                 [grpc]\nenabled = true\nbind = \"127.0.0.1\"\nport = {grpc_port}\n"
            ),
        )
        .unwrap();
        let config = Config::load(home).unwrap();
        let e = Arc::new(HashEmbedder::new(64));
        let state = AppState::open(BraindHome::new(home), config, e.clone(), e).unwrap();
        let router = braind::mcp::router(state.clone(), token.to_string());
        let h_http = tokio::spawn(async move {
            let _ = axum::serve(mcp_listener, router).await;
        });
        let s = state.clone();
        let h_grpc = tokio::spawn(async move {
            let _ = braind::grpc::serve_with(s, grpc_listener, 256 * 1024).await;
        });
        (state, h_http, h_grpc)
    }

    async fn run_braind_cli(home: &Path, cwd: &Path, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_braind"))
            .args(args)
            .current_dir(cwd)
            .env("BRAIND_HOME", home)
            .env_remove("BRAIND_CORPUS_TRANSPORT")
            .env_remove("BRAIND_GRPC_URL")
            .output()
            .await
            .expect("spawn braind CLI")
    }

    /// A remote named on the command line, in the environment or in the
    /// config is where an import goes, even though `[grpc] enabled =
    /// false` (a listener setting) keeps the local daemon on HTTP. It
    /// never lands in the local daemon instead.
    #[tokio::test]
    async fn cli_import_never_drops_a_remote_in_favour_of_the_local_daemon() {
        let home = tempfile::tempdir().unwrap();
        let daemon = spawn_http_only_daemon(home.path(), "remote-import-token").await;
        let seeds = tempfile::tempdir().unwrap();
        write(seeds.path(), "attach.md", SKILL);
        let remote = format!("http://127.0.0.1:{}", closed_loopback_port().await);
        let local_config = std::fs::read_to_string(home.path().join("config.toml")).unwrap();

        for verb in ["corpus", "markdown"] {
            let base = [
                verb,
                "import",
                "attach.md",
                "--brain",
                "skills/x",
                "--create",
            ];
            let cli = [&base[..], &["--remote", &remote]].concat();
            let out = run_braind_cli(home.path(), seeds.path(), &cli).await;
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success(),
                "{verb} --remote wrote locally: {out:?}"
            );
            assert!(
                stderr.contains(&remote),
                "{verb} dials the remote: {stderr}"
            );

            let http = [&cli[..], &["--transport", "http"]].concat();
            let out = run_braind_cli(home.path(), seeds.path(), &http).await;
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{verb} --transport http: {out:?}");
            assert!(
                stderr.contains("--remote"),
                "{verb} names the conflict: {stderr}"
            );

            let out = Command::new(env!("CARGO_BIN_EXE_braind"))
                .args(base)
                .current_dir(seeds.path())
                .env("BRAIND_HOME", home.path())
                .env_remove("BRAIND_CORPUS_TRANSPORT")
                .env("BRAIND_GRPC_URL", &remote)
                .output()
                .await
                .unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{verb} BRAIND_GRPC_URL: {out:?}");
            assert!(
                stderr.contains(&remote),
                "{verb} dials the env remote: {stderr}"
            );

            std::fs::write(
                home.path().join("config.toml"),
                format!("{local_config}remote = \"{remote}\"\n"),
            )
            .unwrap();
            let out = run_braind_cli(home.path(), seeds.path(), &base).await;
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{verb} [grpc] remote: {out:?}");
            assert!(
                stderr.contains(&remote),
                "{verb} dials the config remote: {stderr}"
            );
            std::fs::write(home.path().join("config.toml"), &local_config).unwrap();
        }
        let name = brain_core::BrainName::parse("skills/x").unwrap();
        assert!(
            daemon.state.brain(&name).await.is_err(),
            "nothing may be created on the local daemon"
        );
    }

    #[test]
    fn corpus_transport_resolution_respects_config_feature_and_override() {
        let auto_cfg = Config::default();
        assert_eq!(
            CorpusTransport::Auto.resolve(&auto_cfg, true, None, None),
            Ok(ResolvedTransport::Grpc)
        );
        assert_eq!(
            CorpusTransport::Auto.resolve(&auto_cfg, false, None, None),
            Ok(ResolvedTransport::Http)
        );
        assert_eq!(
            CorpusTransport::Http.resolve(&auto_cfg, true, None, None),
            Ok(ResolvedTransport::Http)
        );
        assert_eq!(
            CorpusTransport::Grpc.resolve(&auto_cfg, true, None, None),
            Ok(ResolvedTransport::Grpc)
        );
        assert!(CorpusTransport::Grpc
            .resolve(&auto_cfg, false, None, None)
            .is_err());

        let mut disabled = Config::default();
        disabled.grpc.enabled = Some(false);
        assert_eq!(
            CorpusTransport::Auto.resolve(&disabled, true, None, None),
            Ok(ResolvedTransport::Http)
        );
        assert_eq!(
            CorpusTransport::Grpc.resolve(&disabled, true, None, None),
            Ok(ResolvedTransport::Grpc)
        );
    }

    /// Direct `GrpcCaller` proof against a `/mcp`-disabled daemon: covers short
    /// seed, layered long persona, strict refusal, duplicate skip (`exists`),
    /// and `--update` revision (rev 2 + confidence).
    #[tokio::test]
    async fn grpc_caller_imports_strict_layers_skips_and_updates_without_mcp() {
        let home = tempfile::tempdir().unwrap();
        let daemon = spawn_grpc_only_daemon(home.path()).await;
        let seeds = tempfile::tempdir().unwrap();
        write(seeds.path(), "attach.md", SKILL);
        let long_body =
            "## Mandate\n\nOwn the design. ".to_string() + &"Constraints and focus. ".repeat(160);
        write(
            seeds.path(),
            "architect.md",
            &format!(
                "---\ntitle: Architect\nkind: persona\nsummary: \"The architect turns a problem into a design and a plan, and owns the contracts.\"\n---\n\n{long_body}\n"
            ),
        );
        write(seeds.path(), "README.md", "not a seed");

        let files = collect(&[seeds.path().to_path_buf()]).unwrap();
        let parsed: Vec<_> = files
            .iter()
            .map(|f| parse_seed(f, seeds.path()).unwrap())
            .collect();

        let mut caller = GrpcCaller::for_config(home.path(), &daemon.config).unwrap();
        let opts = ImportOptions {
            brain: "skills/braind".into(),
            create: true,
            description: Some("how to use braind".into()),
            update: false,
        };
        let reports = import(&mut caller, &parsed, &opts).await.unwrap();
        let outcomes: Vec<(&str, &str)> = reports
            .iter()
            .map(|r| (r.file.as_str(), r.outcome))
            .collect();
        assert_eq!(
            outcomes,
            [("architect.md", "layered"), ("attach.md", "learned")]
        );

        // Strict refusal over gRPC propagates exact error text.
        write(
            seeds.path(),
            "bare-skill.md",
            "---\ntitle: Bare\nkind: skill\n---\n\nno runnable command\n",
        );
        let bare = parse_seed(&seeds.path().join("bare-skill.md"), seeds.path()).unwrap();
        let err = import(&mut caller, &[bare], &opts).await.unwrap_err();
        assert!(err.contains("evidence contract unmet"), "{err}");

        // Rerun skips as exists; edit + update revises to rev 2.
        let again = import(&mut caller, &parsed, &opts).await.unwrap();
        assert!(again.iter().all(|r| r.outcome == "exists"), "{again:?}");

        write(
            seeds.path(),
            "attach.md",
            &SKILL.replace("pass create to make it", "pass create: true to make it"),
        );
        let edited = parse_seed(&seeds.path().join("attach.md"), seeds.path()).unwrap();
        let updated = import(
            &mut caller,
            std::slice::from_ref(&edited),
            &ImportOptions {
                update: true,
                ..opts.clone()
            },
        )
        .await
        .unwrap();
        assert_eq!(updated[0].outcome, "updated");
        let chain = braind::tools::dispatch(
            &daemon.state,
            "verify",
            "think",
            json!({ "ref": updated[0].refs[0], "view": "chain" }),
        )
        .await
        .unwrap();
        assert_eq!(chain["current_rev"], 2);
        // Re-confirm /mcp never came up.
        assert_raw_mcp_probe_fails(daemon.closed_mcp_port).await;
    }

    /// End-to-end CLI proof: `braind corpus import` + rerun + `--update` against
    /// a `/mcp`-disabled daemon produces IDENTICAL reports and stored records
    /// compared to legacy HTTP `/mcp` import, while `--transport http` stays
    /// selectable through soak.
    #[tokio::test]
    async fn cli_corpus_import_and_update_without_mcp_match_http_identically() {
        let seeds = tempfile::tempdir().unwrap();
        write(seeds.path(), "attach.md", SKILL);
        let long_body =
            "## Mandate\n\nOwn the design. ".to_string() + &"Constraints and focus. ".repeat(160);
        write(
            seeds.path(),
            "architect.md",
            &format!(
                "---\ntitle: Architect\nkind: persona\nsummary: \"The architect turns a problem into a design and a plan.\"\n---\n\n{long_body}\n"
            ),
        );
        write(
            seeds.path(),
            "fact.md",
            "---\ntitle: Transport parity fact\nkind: fact\ntier: learned\nconfidence: 0.6\n---\n\nInitial body.\n",
        );

        let home_grpc = tempfile::tempdir().unwrap();
        let home_http = tempfile::tempdir().unwrap();
        let grpc_daemon = spawn_grpc_only_daemon(home_grpc.path()).await;
        let http_daemon = spawn_http_only_daemon(home_http.path(), "http-parity-token").await;

        let seed_arg = seeds.path().to_str().unwrap();
        let import_args = [
            "corpus",
            "import",
            seed_arg,
            "--brain",
            "t5j/parity",
            "--create",
            "--description",
            "t5j parity check",
        ];

        // 1. Initial import: gRPC (no /mcp, no token!) vs HTTP.
        let out_grpc = run_braind_cli(home_grpc.path(), seeds.path(), &import_args).await;
        assert!(
            out_grpc.status.success(),
            "grpc import failed: {}",
            String::from_utf8_lossy(&out_grpc.stderr)
        );
        let out_http = run_braind_cli(home_http.path(), seeds.path(), &import_args).await;
        assert!(
            out_http.status.success(),
            "http import failed: {}",
            String::from_utf8_lossy(&out_http.stderr)
        );
        let rep_grpc: Value = serde_json::from_slice(&out_grpc.stdout).unwrap();
        let rep_http: Value = serde_json::from_slice(&out_http.stdout).unwrap();
        assert_eq!(
            normalize_json_ulids(&rep_grpc),
            normalize_json_ulids(&rep_http),
            "initial import reports must match identically"
        );

        // 2. Rerun without --update -> exists on both.
        let rerun_grpc = run_braind_cli(home_grpc.path(), seeds.path(), &import_args).await;
        assert!(rerun_grpc.status.success());
        let rerun_http = run_braind_cli(home_http.path(), seeds.path(), &import_args).await;
        assert!(rerun_http.status.success());
        let rerun_rep_grpc: Value = serde_json::from_slice(&rerun_grpc.stdout).unwrap();
        let rerun_rep_http: Value = serde_json::from_slice(&rerun_http.stdout).unwrap();
        assert_eq!(
            normalize_json_ulids(&rerun_rep_grpc),
            normalize_json_ulids(&rerun_rep_http),
            "rerun exists reports must match identically"
        );

        // 3. Edit fact.md and run --update on both -> identical updated records.
        write(
            seeds.path(),
            "fact.md",
            "---\ntitle: Transport parity fact\nkind: fact\ntier: learned\nconfidence: 0.9\n---\n\nUpdated body.\n",
        );
        let update_args = [
            "corpus",
            "import",
            seed_arg,
            "--brain",
            "t5j/parity",
            "--update",
        ];
        let upd_grpc = run_braind_cli(home_grpc.path(), seeds.path(), &update_args).await;
        assert!(
            upd_grpc.status.success(),
            "grpc --update failed: {}",
            String::from_utf8_lossy(&upd_grpc.stderr)
        );
        let upd_http = run_braind_cli(home_http.path(), seeds.path(), &update_args).await;
        assert!(
            upd_http.status.success(),
            "http --update failed: {}",
            String::from_utf8_lossy(&upd_http.stderr)
        );
        let upd_rep_grpc: Value = serde_json::from_slice(&upd_grpc.stdout).unwrap();
        let upd_rep_http: Value = serde_json::from_slice(&upd_http.stdout).unwrap();
        assert_eq!(
            normalize_json_ulids(&upd_rep_grpc),
            normalize_json_ulids(&upd_rep_http),
            "--update reports must match identically"
        );

        // 4. Compare EVERY stored record across both daemons (record, evidence, chain).
        let grpc_items = upd_rep_grpc.as_array().unwrap();
        let http_items = upd_rep_http.as_array().unwrap();
        assert_eq!(grpc_items.len(), http_items.len());
        for (g_item, h_item) in grpc_items.iter().zip(http_items.iter()) {
            let g_refs = g_item["refs"].as_array().unwrap();
            let h_refs = h_item["refs"].as_array().unwrap();
            assert_eq!(g_refs.len(), h_refs.len());
            for (g_ref, h_ref) in g_refs.iter().zip(h_refs.iter()) {
                for view in ["record", "evidence", "chain"] {
                    let g_val = braind::tools::dispatch(
                        &grpc_daemon.state,
                        "verify",
                        "think",
                        json!({ "ref": g_ref, "view": view }),
                    )
                    .await
                    .unwrap();
                    let h_val = braind::tools::dispatch(
                        &http_daemon.state,
                        "verify",
                        "think",
                        json!({ "ref": h_ref, "view": view }),
                    )
                    .await
                    .unwrap();
                    // Strip timestamps and ULIDs only; every domain field must match identically.
                    let strip_volatile = |mut v: Value| {
                        if let Some(obj) = v.as_object_mut() {
                            obj.remove("created_at");
                            obj.remove("updated_at");
                        }
                        if let Some(revs) = v.get_mut("revisions").and_then(|r| r.as_array_mut()) {
                            for rev in revs {
                                if let Some(obj) = rev.as_object_mut() {
                                    obj.remove("at");
                                    obj.remove("created_at");
                                }
                            }
                        }
                        // M9 chain intervals are wall-clock derived:
                        // normalize the instants (null stays null, key
                        // presence still asserted by the comparison).
                        if let Some(vers) = v.get_mut("versions").and_then(|r| r.as_array_mut()) {
                            for ver in vers {
                                if let Some(obj) = ver.as_object_mut() {
                                    if obj.get("valid_from").is_some_and(|x| !x.is_null()) {
                                        obj.insert("valid_from".into(), Value::String("ts".into()));
                                    }
                                    if obj.get("valid_to").is_some_and(|x| !x.is_null()) {
                                        obj.insert("valid_to".into(), Value::String("ts".into()));
                                    }
                                }
                            }
                        }
                        normalize_json_ulids(&v)
                    };
                    assert_eq!(
                        strip_volatile(g_val),
                        strip_volatile(h_val),
                        "stored {view} mismatch between gRPC and HTTP for {g_item}"
                    );
                }
            }
        }

        // 5. Explicit --transport http MUST FAIL against the /mcp-disabled daemon.
        let http_forced_on_disabled = run_braind_cli(
            home_grpc.path(),
            seeds.path(),
            &[
                "corpus",
                "import",
                seed_arg,
                "--brain",
                "t5j/parity",
                "--transport",
                "http",
            ],
        )
        .await;
        assert!(
            !http_forced_on_disabled.status.success(),
            "--transport http must fail against /mcp-disabled daemon"
        );

        // 6. Explicit --transport http MUST SUCCEED on a dual-serving daemon (soak continuity).
        let home_dual = tempfile::tempdir().unwrap();
        let (_dual_state, h_http, h_grpc) =
            spawn_dual_daemon(home_dual.path(), "dual-soak-token").await;
        let dual_http = run_braind_cli(
            home_dual.path(),
            seeds.path(),
            &[
                "corpus",
                "import",
                seed_arg,
                "--brain",
                "t5j/soak-http",
                "--create",
                "--transport",
                "http",
            ],
        )
        .await;
        h_http.abort();
        h_grpc.abort();
        assert!(
            dual_http.status.success(),
            "--transport http on dual-serving daemon failed: {}",
            String::from_utf8_lossy(&dual_http.stderr)
        );
        let probe = assert_raw_mcp_probe_fails(grpc_daemon.closed_mcp_port).await;
        eprintln!("[T5j proof: corpus parity] {probe}");
    }

    /// Runs the EXACT three `install.sh --seed` corpus import invocations from
    /// repo root against a `/mcp`-disabled gRPC-only scratch daemon (no token).
    #[tokio::test]
    async fn install_seed_three_imports_succeed_against_mcp_disabled_daemon() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let home = tempfile::tempdir().unwrap();
        let daemon = spawn_grpc_only_daemon(home.path()).await;

        let invocations = [
            (
                "seeds/braind",
                "skills/braind",
                "how to use braind: the procedures behind the eleven skills",
                11usize,
            ),
            (
                "seeds/review",
                "skills/review",
                "how to request and handle independent reviews by other models (codex, claude, gemini, muse)",
                2usize,
            ),
            (
                "personas",
                "personas",
                "agent roles: mandate, constraints and focus for each persona",
                9usize,
            ),
        ];

        for (dir, brain, desc, expected_len) in invocations {
            let out = run_braind_cli(
                home.path(),
                &root,
                &[
                    "corpus",
                    "import",
                    dir,
                    "--brain",
                    brain,
                    "--create",
                    "--description",
                    desc,
                ],
            )
            .await;
            assert!(
                out.status.success(),
                "install --seed import ({dir} -> {brain}) failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let reports: Value = serde_json::from_slice(&out.stdout).unwrap();
            let arr = reports.as_array().unwrap();
            assert_eq!(arr.len(), expected_len, "{dir} -> {brain}: {reports}");
            for item in arr {
                let outcome = item["outcome"].as_str().unwrap();
                assert!(
                    matches!(outcome, "learned" | "layered"),
                    "unexpected initial outcome for {dir}: {item}"
                );
            }

            // Rerun skips as exists.
            let rerun = run_braind_cli(
                home.path(),
                &root,
                &["corpus", "import", dir, "--brain", brain],
            )
            .await;
            assert!(rerun.status.success());
            let rerun_reports: Value = serde_json::from_slice(&rerun.stdout).unwrap();
            assert!(rerun_reports
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["outcome"] == "exists"));
        }

        // Verify `--update` round-trip on seeds/review against /mcp-disabled daemon.
        let upd = run_braind_cli(
            home.path(),
            &root,
            &[
                "corpus",
                "import",
                "seeds/review",
                "--brain",
                "skills/review",
                "--update",
            ],
        )
        .await;
        assert!(
            upd.status.success(),
            "corpus --update failed: {}",
            String::from_utf8_lossy(&upd.stderr)
        );
        let upd_reports: Value = serde_json::from_slice(&upd.stdout).unwrap();
        assert!(upd_reports
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["outcome"] == "updated"));

        let probe = assert_raw_mcp_probe_fails(daemon.closed_mcp_port).await;
        eprintln!("[T5j proof: install --seed x3 + --update] {probe}");
    }

    /// Proves `clients/claude-code/scripts/trial-session.sh` and
    /// `clients/claude-code/scripts/smoke.sh` (live round trip) succeed against
    /// a `/mcp`-disabled gRPC-only scratch daemon (no token, zero model spend),
    /// and that the emitted `--mcp-config` stdio shim command passes `g5-smoke.sh`.
    #[tokio::test]
    async fn claude_trial_launcher_and_smoke_succeed_against_mcp_disabled_daemon() {
        use std::os::unix::fs::PermissionsExt;

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let home = tempfile::tempdir().unwrap();
        let daemon = spawn_grpc_only_daemon(home.path()).await;
        let _ = daemon.grpc_port;

        // Stub `claude` binary on PATH that records its exact argv + env to JSON.
        let stub_dir = tempfile::tempdir().unwrap();
        let capture_file = stub_dir.path().join("captured.json");
        let stub_claude = stub_dir.path().join("claude");
        std::fs::write(
            &stub_claude,
            format!(
                "#!/usr/bin/env python3\nimport json, os, sys\nwith open({:?}, 'w') as f:\n    json.dump({{'argv': sys.argv[1:], 'BRAIND_HOME': os.environ.get('BRAIND_HOME'), 'BRAIND_URL': os.environ.get('BRAIND_URL')}}, f)\n",
                capture_file
            ),
        )
        .unwrap();
        std::fs::set_permissions(&stub_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

        let path_env = format!(
            "{}:{}",
            stub_dir.path().display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let braind_bin = env!("CARGO_BIN_EXE_braind");

        // 1. Run trial-session.sh against /mcp-disabled scratch home (no token).
        let out = Command::new("bash")
            .arg(root.join("clients/claude-code/scripts/trial-session.sh"))
            .arg(home.path())
            .arg("--print")
            .env("PATH", &path_env)
            .env("BRAIND_BIN", braind_bin)
            .env_remove("BRAIND_TRIAL_TRANSPORT")
            .output()
            .await
            .expect("run trial-session.sh");
        assert!(
            out.status.success(),
            "trial-session.sh failed against /mcp-disabled daemon:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        let captured: Value =
            serde_json::from_str(&std::fs::read_to_string(&capture_file).unwrap()).unwrap();
        let argv: Vec<String> = captured["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        let mcp_idx = argv.iter().position(|a| a == "--mcp-config").unwrap();
        let mcp_cfg: Value = serde_json::from_str(&argv[mcp_idx + 1]).unwrap();
        let brains_entry = &mcp_cfg["mcpServers"]["brains"];
        assert_eq!(brains_entry["type"], "stdio", "{mcp_cfg}");
        assert_eq!(brains_entry["command"], braind_bin, "{mcp_cfg}");
        assert_eq!(
            brains_entry["args"],
            json!(["shim", "--harness", "claude"]),
            "{mcp_cfg}"
        );
        assert_eq!(
            brains_entry["env"]["BRAIND_HOME"],
            home.path().canonicalize().unwrap().to_str().unwrap(),
            "{mcp_cfg}"
        );
        assert!(brains_entry.get("url").is_none(), "{mcp_cfg}");
        assert!(brains_entry.get("headersHelper").is_none(), "{mcp_cfg}");

        // 2. Drive g5-smoke.sh using the EXACT command + args + env emitted by trial-session.sh!
        let cmd_str = brains_entry["command"].as_str().unwrap();
        let cmd_args: Vec<&str> = brains_entry["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        let env_home = brains_entry["env"]["BRAIND_HOME"].as_str().unwrap();
        let mut g5 = Command::new("bash");
        g5.arg(root.join("scripts/g5-smoke.sh"))
            .arg("--")
            .arg(cmd_str)
            .args(&cmd_args)
            .env("BRAIND_HOME", env_home);
        let g5_out = g5
            .output()
            .await
            .expect("run g5-smoke.sh on emitted shim command");
        let g5_stdout = String::from_utf8_lossy(&g5_out.stdout);
        assert!(
            g5_out.status.success() && g5_stdout.contains("G5 smoke: PASS"),
            "g5-smoke.sh failed on trial-session shim entry:\nstdout:\n{g5_stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&g5_out.stderr)
        );

        // 3. Explicit --transport http still selects legacy HTTP and fails against /mcp-disabled.
        let http_out = Command::new("bash")
            .arg(root.join("clients/claude-code/scripts/trial-session.sh"))
            .arg("--transport")
            .arg("http")
            .arg(home.path())
            .env("PATH", &path_env)
            .env("BRAIND_BIN", braind_bin)
            .output()
            .await
            .expect("run trial-session.sh --transport http");
        assert!(
            !http_out.status.success(),
            "trial-session.sh --transport http must fail against /mcp-disabled daemon"
        );

        // 4. Live `clients/claude-code/scripts/smoke.sh` succeeds against /mcp-disabled daemon!
        let smoke_out = Command::new("bash")
            .arg(root.join("clients/claude-code/scripts/smoke.sh"))
            .env("BRAIND_SMOKE_HOME", home.path())
            .env("BRAIND_BIN", braind_bin)
            .env_remove("BRAIND_SMOKE_TRANSPORT")
            .output()
            .await
            .expect("run clients/claude-code/scripts/smoke.sh");
        let smoke_stdout = String::from_utf8_lossy(&smoke_out.stdout);
        assert!(
            smoke_out.status.success() && smoke_stdout.contains("0 failed"),
            "clients/claude-code/scripts/smoke.sh failed:\nstdout:\n{smoke_stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&smoke_out.stderr)
        );

        // 5. Soak continuity: `--transport http` and `BRAIND_SMOKE_TRANSPORT=http`
        //    still succeed against a live HTTP `/mcp` daemon.
        let home_http = tempfile::tempdir().unwrap();
        let _http_daemon = spawn_http_only_daemon(home_http.path(), "claude-http-soak-token").await;
        let http_capture = stub_dir.path().join("captured_http.json");
        let stub_claude_http = stub_dir.path().join("claude");
        std::fs::write(
            &stub_claude_http,
            format!(
                "#!/usr/bin/env python3\nimport json, os, sys\nwith open({:?}, 'w') as f:\n    json.dump({{'argv': sys.argv[1:], 'BRAIND_HOME': os.environ.get('BRAIND_HOME'), 'BRAIND_URL': os.environ.get('BRAIND_URL')}}, f)\n",
                http_capture
            ),
        )
        .unwrap();
        std::fs::set_permissions(&stub_claude_http, std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let http_trial = Command::new("bash")
            .arg(root.join("clients/claude-code/scripts/trial-session.sh"))
            .arg("--transport")
            .arg("http")
            .arg(home_http.path())
            .env("PATH", &path_env)
            .output()
            .await
            .expect("run trial-session.sh --transport http on HTTP daemon");
        assert!(
            http_trial.status.success(),
            "trial-session.sh --transport http failed on HTTP daemon:\n{}",
            String::from_utf8_lossy(&http_trial.stderr)
        );
        let cap_http: Value =
            serde_json::from_str(&std::fs::read_to_string(&http_capture).unwrap()).unwrap();
        let argv_http: Vec<String> = cap_http["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        let idx = argv_http.iter().position(|a| a == "--mcp-config").unwrap();
        let http_mcp_cfg: Value = serde_json::from_str(&argv_http[idx + 1]).unwrap();
        assert_eq!(http_mcp_cfg["mcpServers"]["brains"]["type"], "http");
        assert!(http_mcp_cfg["mcpServers"]["brains"]["url"]
            .as_str()
            .unwrap()
            .ends_with("/mcp"));

        let smoke_http = Command::new("bash")
            .arg(root.join("clients/claude-code/scripts/smoke.sh"))
            .env("BRAIND_SMOKE_HOME", home_http.path())
            .env("BRAIND_SMOKE_TRANSPORT", "http")
            .output()
            .await
            .expect("run smoke.sh over HTTP");
        let smoke_http_out = String::from_utf8_lossy(&smoke_http.stdout);
        assert!(
            smoke_http.status.success() && smoke_http_out.contains("0 failed"),
            "smoke.sh HTTP soak failed:\nstdout:\n{smoke_http_out}\nstderr:\n{}",
            String::from_utf8_lossy(&smoke_http.stderr)
        );

        let probe = assert_raw_mcp_probe_fails(daemon.closed_mcp_port).await;
        eprintln!("[T5j proof: claude trial-session + smoke.sh] {probe}");
    }
}
