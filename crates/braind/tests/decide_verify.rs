//! M4 integration tests for `decide`, `verify`, `EvidenceType::Proof` in
//! `learn`, `[grpc] allow_remote = true` refusal, opt-in `verifications`
//! cataloguing, and gRPC / shim transport parity.

use std::sync::Arc;

use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::config::Config;
use braind::state::AppState;
use braind::tools::dispatch;
use serde_json::{json, Value};

fn open_state(allow_remote: bool) -> (tempfile::TempDir, Arc<AppState>) {
    let home = tempfile::tempdir().unwrap();
    let embedder = Arc::new(HashEmbedder::new(64));
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    config.grpc.allow_remote = allow_remote;
    config.decide.default = "fixture".into();
    let state = AppState::open(
        BraindHome::new(home.path()),
        config,
        embedder.clone(),
        embedder,
    )
    .unwrap();
    (home, state)
}

fn sample_decide_args() -> Value {
    json!({
        "profile": "fixture",
        "blocks": [{
            "kind": "code",
            "path": "src/lib.rs",
            "language": "rust",
            "source": "pub fn add(a: u64, b: u64) -> Option<u64> { a.checked_add(b) }",
            "traits": { "pure": true }
        }],
        "questions": {
            "is_pure": {
                "type": "boolean",
                "instructions": "Is this function pure?"
            },
            "route": {
                "type": "choice",
                "instructions": "Pick the best route.",
                "options": {
                    "aeneas_lean4": "Direct extraction",
                    "tests_only": "Unit tests"
                }
            }
        }
    })
}

fn sample_bundle() -> Value {
    json!({
        "question": "How should we verify add?",
        "subject_kind": "rust_code",
        "candidate_claim": "checked_add never panics and returns None on overflow",
        "blocks": [{
            "kind": "code",
            "path": "src/lib.rs",
            "language": "rust",
            "source": "pub fn add(a: u64, b: u64) -> Option<u64> { a.checked_add(b) }",
            "traits": { "pure": true }
        }]
    })
}

fn make_tiny_proof_repo() -> (tempfile::TempDir, String) {
    let repo = tempfile::tempdir().unwrap();
    std::fs::write(repo.path().join("lean-toolchain"), "leanprover/lean4:v4.36.0\n").unwrap();
    std::fs::write(
        repo.path().join("kernel.rs"),
        "pub fn double_checked(x: u32) -> Option<u32> { x.checked_mul(2) }\n",
    )
    .unwrap();
    std::fs::write(
        repo.path().join("Spec.lean"),
        "namespace Demo\n\
         theorem double_ok (n : Nat) : n + n = 2 * n := by\n\
         \x20 omega\n\
         end Demo\n",
    )
    .unwrap();
    std::fs::write(
        repo.path().join("Audit.lean"),
        "import ProofIndex\n\
         import Spec\n\
         run_cmd Lean.Elab.Command.liftTermElabM do\n\
         \x20 printProofIndex #[`Demo.double_ok]\n",
    )
    .unwrap();
    let manifest_rel = "verify.toml".to_string();
    std::fs::write(
        repo.path().join(&manifest_rel),
        r#"
schema = "brain-verify/manifest@1"
name = "tiny-demo"
toolchain_file = "lean-toolchain"
copy_sources = ["Spec.lean", "Audit.lean", "expected_index.json"]
proof_index_helper = true

[[lean_modules]]
name = "Spec"
emit_olean = true

[audit]
module = "Audit"
expected_index = "expected_index.json"
"#,
    )
    .unwrap();
    std::fs::write(
        repo.path().join("expected_index.json"),
        r#"{
  "lean": "4.36.0",
  "claims": [
    {
      "theorem": "Demo.double_ok",
      "statement": "∀ (n : Nat), n + n = 2 * n",
      "axioms": ["propext", "Quot.sound"],
      "directSelectedDependencies": []
    }
  ]
}
"#,
    )
    .unwrap();
    (repo, manifest_rel)
}

#[tokio::test]
async fn decide_is_stateless_and_rejects_unknown_fields() {
    let (_home, state) = open_state(false);
    let resp = dispatch(&state, "sess-decide", "decide", sample_decide_args())
        .await
        .unwrap();
    assert_eq!(resp["provider"], "fixture");
    assert_eq!(resp["calibration"], "deterministic_fixture");
    assert!(resp["answers"]["is_pure"].is_object());
    assert!(resp["answers"]["route"].is_object());

    // Unknown key refuses loudly (no flatten trap).
    let mut bad = sample_decide_args();
    bad["extra_key"] = json!(true);
    let err = dispatch(&state, "sess-decide", "decide", bad)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("unknown field"), "{err}");

    // Unknown profile refuses loudly.
    let mut bad_profile = sample_decide_args();
    bad_profile["profile"] = json!("does-not-exist");
    let err = dispatch(&state, "sess-decide", "decide", bad_profile)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("unknown decision provider"), "{err}");
}

#[tokio::test]
async fn verify_status_triage_cataloguing_and_allow_remote_gates() {
    let (_home, state) = open_state(false);
    let status = dispatch(&state, "s1", "verify", json!({ "op": "status" }))
        .await
        .unwrap();
    assert!(status["pin"].is_string());
    assert!(status["lean"].is_object());
    assert!(status["aeneas_lean_backend"].is_boolean());

    // Triage works with zero attached brains and does not mutate when brain is omitted.
    let triaged = dispatch(
        &state,
        "s1",
        "verify",
        json!({ "op": "triage", "profile": "fixture", "bundle": sample_bundle() }),
    )
    .await
    .unwrap();
    assert_eq!(triaged["schema"], "brain-verify/triage-receipt@1");
    assert_eq!(triaged["rubric_version"], "verify-rubric@1");
    assert!(triaged.get("catalogued_ref").is_none());

    // Create a brain, then catalogue a triage receipt into `verifications`.
    dispatch(
        &state,
        "s1",
        "attach",
        json!({ "brains": ["proofs"], "create": true, "write": "proofs" }),
    )
    .await
    .unwrap();
    let cat = dispatch(
        &state,
        "s1",
        "verify",
        json!({
            "op": "triage",
            "profile": "fixture",
            "bundle": sample_bundle(),
            "brain": "proofs",
            "key": "triage-case-1"
        }),
    )
    .await
    .unwrap();
    assert_eq!(cat["catalogued_ref"], "proofs:verifications:triage-case-1");

    let doc = dispatch(
        &state,
        "s1",
        "state",
        json!({
            "brain": "proofs",
            "op": "get",
            "collection": "verifications",
            "key": "triage-case-1"
        }),
    )
    .await
    .unwrap();
    assert_eq!(doc["body"]["kind"], "triage");
    assert_eq!(doc["body"]["subject_or_manifest"], "How should we verify add?");

    // Auto-declared view descriptor exists in `proofs`.
    let think = dispatch(
        &state,
        "s1",
        "think",
        json!({ "brains": ["proofs"], "query": "verifications collection" }),
    )
    .await
    .unwrap();
    assert!(
        think.to_string().contains("verifications"),
        "expected descriptor in think output: {think}"
    );

    // Loading a triage document through `freshness` refuses clearly.
    let err = dispatch(
        &state,
        "s1",
        "verify",
        json!({
            "op": "freshness",
            "repo_root": "/tmp",
            "brain": "proofs",
            "key": "triage-case-1"
        }),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("triage receipt"), "{err}");

    // Freshness rejects ambiguous or incomplete source args.
    let err = dispatch(
        &state,
        "s1",
        "verify",
        json!({ "op": "freshness", "repo_root": "/tmp", "brain": "proofs" }),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("either receipt or both brain and key"), "{err}");

    // Replay timeout validation refuses 0 and > configured max.
    let err = dispatch(
        &state,
        "s1",
        "verify",
        json!({ "op": "replay", "repo_root": "/tmp", "manifest": "verify.toml", "timeout_secs": 0 }),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("timeout_secs"), "{err}");
    let err = dispatch(
        &state,
        "s1",
        "verify",
        json!({ "op": "replay", "repo_root": "/tmp", "manifest": "verify.toml", "timeout_secs": 999 }),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("replay_timeout_secs"), "{err}");

    // allow_remote = true refuses status, replay, and freshness, while allowing decide and triage.
    let (_rhome, remote_state) = open_state(true);
    for (op, extra) in [
        ("status", json!({})),
        (
            "replay",
            json!({ "repo_root": "/tmp", "manifest": "verify.toml" }),
        ),
        (
            "freshness",
            json!({ "repo_root": "/tmp", "brain": "b", "key": "k" }),
        ),
    ] {
        let mut args = extra;
        args["op"] = json!(op);
        let err = dispatch(&remote_state, "sr", "verify", args)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("allow_remote"),
            "op={op} should refuse under allow_remote: {err}"
        );
    }
    assert!(dispatch(&remote_state, "sr", "decide", sample_decide_args())
        .await
        .is_ok());
    assert!(dispatch(
        &remote_state,
        "sr",
        "verify",
        json!({ "op": "triage", "profile": "fixture", "bundle": sample_bundle() }),
    )
    .await
    .is_ok());
}

#[tokio::test]
async fn proof_evidence_in_learn_accepts_valid_and_refuses_malformed() {
    let (_home, state) = open_state(false);
    dispatch(
        &state,
        "s1",
        "attach",
        json!({ "brains": ["kb"], "create": true, "write": "kb" }),
    )
    .await
    .unwrap();

    let ok = dispatch(
        &state,
        "s1",
        "learn",
        json!({
            "brain": "kb",
            "kind": "fact",
            "title": "double theorem proved",
            "body": "For all Nat n, n + n = 2 * n.",
            "strict": true,
            "evidence": [{
                "type": "proof",
                "ref": "verification/verify.toml#Demo.double_ok@abcdef123456"
            }]
        }),
    )
    .await
    .unwrap();
    assert!(
        ok.get("needs_evidence").is_none(),
        "valid proof evidence must satisfy strict contract without flagging: {ok}"
    );
    let rec = dispatch(
        &state,
        "s1",
        "think",
        json!({ "ref": ok["ref"], "view": "record" }),
    )
    .await
    .unwrap();
    assert_eq!(rec["needs_evidence"], false, "{rec}");

    let err = dispatch(
        &state,
        "s1",
        "learn",
        json!({
            "brain": "kb",
            "kind": "fact",
            "title": "bad proof ref",
            "body": "Missing sha.",
            "evidence": [{
                "type": "proof",
                "ref": "verification/verify.toml#Demo.double_ok"
            }]
        }),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("proof evidence"), "{err}");
}

fn live_replay_ready(require_rust_extract: bool) -> bool {
    let status = brain_verify::toolchain_status(None);
    let probe_ok = |p: &brain_verify::ToolProbe| p.present && p.error.is_none() && p.version.is_some();
    let lean_ok = probe_ok(&status.lean)
        && status.lean.version.as_deref().is_some_and(|v| v.contains("4.36.0"));
    let ready = lean_ok
        && probe_ok(&status.lake)
        && status.aeneas_lean_backend
        && (!require_rust_extract || (probe_ok(&status.charon) && probe_ok(&status.aeneas)));
    if !ready && std::env::var_os("BRAIND_REQUIRE_LIVE_VERIFY").is_some() {
        panic!(
            "BRAIND_REQUIRE_LIVE_VERIFY is set but live replay prerequisites are unavailable (require_rust_extract={require_rust_extract}): {status:?}"
        );
    }
    ready
}

#[tokio::test]
async fn verify_replay_catalogues_proof_refs_and_freshness_detects_drift() {
    if !live_replay_ready(false) {
        eprintln!("skipping live Lean replay test: prerequisites unavailable");
        return;
    }

    let (_home, state) = open_state(false);
    dispatch(
        &state,
        "s1",
        "attach",
        json!({ "brains": ["proofs"], "create": true, "write": "proofs" }),
    )
    .await
    .unwrap();

    let (repo, manifest_rel) = make_tiny_proof_repo();
    let repo_root = repo.path().to_string_lossy().to_string();
    let replay = dispatch(
        &state,
        "s1",
        "verify",
        json!({
            "op": "replay",
            "repo_root": repo_root,
            "manifest": manifest_rel,
            "brain": "proofs",
            "key": "tiny-demo-proof"
        }),
    )
    .await
    .unwrap();
    assert_eq!(replay["verdict"], "proved", "{replay}");
    let proof_refs = replay["proof_evidence_refs"].as_array().unwrap();
    assert_eq!(proof_refs.len(), 1, "{replay}");
    let proof_ref = proof_refs[0].as_str().unwrap();
    assert!(proof_ref.starts_with("verify.toml#Demo.double_ok@"), "{proof_ref}");
    assert_eq!(replay["catalogued_ref"], "proofs:verifications:tiny-demo-proof");

    // `proof_evidence_refs` feeds straight into `learn` under `strict: true`.
    let learned = dispatch(
        &state,
        "s1",
        "learn",
        json!({
            "brain": "proofs",
            "kind": "fact",
            "title": "double ok",
            "body": "n + n = 2 * n verified by Lean 4.",
            "strict": true,
            "evidence": [{ "type": "proof", "ref": proof_ref }]
        }),
    )
    .await
    .unwrap();
    assert!(
        learned.get("needs_evidence").is_none(),
        "proof_evidence_refs must satisfy strict learn contract: {learned}"
    );

    // Loading back from `verifications` via `freshness { brain, key }` is fresh.
    let fresh = dispatch(
        &state,
        "s1",
        "verify",
        json!({
            "op": "freshness",
            "repo_root": repo_root,
            "brain": "proofs",
            "key": "tiny-demo-proof"
        }),
    )
    .await
    .unwrap();
    assert_eq!(fresh["fresh"], true, "{fresh}");

    // Mutate a source file; freshness flips to false and names the drifted file.
    std::fs::write(
        repo.path().join("Spec.lean"),
        "namespace Demo\ntheorem double_ok (n : Nat) : n + n = n * 2 := by omega\nend Demo\n",
    )
    .unwrap();
    let stale = dispatch(
        &state,
        "s1",
        "verify",
        json!({
            "op": "freshness",
            "repo_root": repo_root,
            "brain": "proofs",
            "key": "tiny-demo-proof"
        }),
    )
    .await
    .unwrap();
    assert_eq!(stale["fresh"], false, "{stale}");
    assert!(
        stale["drifted_files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "Spec.lean"),
        "{stale}"
    );
}

#[cfg(feature = "grpc")]
mod grpc_and_shim {
    use super::*;
    use braind::grpc::{collect, connect, serve_with, Request, VerbRequest};
    use braind::shim::{shim, ShimClient, ShimLabels};

    async fn spawn_grpc(state: Arc<AppState>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = serve_with(state, listener, 512).await;
        });
        addr
    }

    #[tokio::test]
    async fn grpc_and_shim_dispatch_decide_and_verify() {
        let (_home, state) = open_state(false);
        let addr = spawn_grpc(state).await;

        // Native gRPC Decide + Verify RPCs.
        let mut client = connect(&addr).await.unwrap();
        let resp = client
            .decide(Request::new(VerbRequest {
                session_id: "grpc-s1".into(),
                args_json: sample_decide_args().to_string(),
                request_id: "req-decide-1".into(),
            }))
            .await
            .unwrap();
        let (bytes, term) = collect(resp.into_inner()).await.unwrap();
        assert!(!term.is_error, "{}", String::from_utf8_lossy(&bytes));
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["provider"], "fixture");

        let resp = client
            .verify(Request::new(VerbRequest {
                session_id: "grpc-s1".into(),
                args_json: json!({
                    "op": "triage",
                    "profile": "fixture",
                    "bundle": sample_bundle()
                })
                .to_string(),
                request_id: "req-verify-1".into(),
            }))
            .await
            .unwrap();
        let (bytes, term) = collect(resp.into_inner()).await.unwrap();
        assert!(!term.is_error, "{}", String::from_utf8_lossy(&bytes));
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["schema"], "brain-verify/triage-receipt@1");

        // Stdio shim dispatch for `decide` and `verify`.
        let mut sc = ShimClient::new(addr, ShimLabels::default());
        let msgs = [
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "decide", "arguments": sample_decide_args() }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "verify", "arguments": { "op": "status" } }
            }),
        ];
        let input = msgs
            .iter()
            .map(|m| format!("{m}\n"))
            .collect::<String>();
        let mut out = Vec::new();
        shim(&mut sc, std::io::Cursor::new(input.into_bytes()), &mut out)
            .await
            .unwrap();
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[0]["result"]["isError"], false, "{:?}", lines[0]);
        let decide_out: Value =
            serde_json::from_str(lines[0]["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(decide_out["provider"], "fixture");
        assert_eq!(lines[1]["result"]["isError"], false, "{:?}", lines[1]);
        let status_out: Value =
            serde_json::from_str(lines[1]["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert!(status_out["lean"].is_object());
    }

    fn open_state_at(home_path: &std::path::Path, allow_remote: bool) -> Arc<AppState> {
        let embedder = Arc::new(HashEmbedder::new(64));
        let mut config = Config::default();
        config.origin.user = Some("tester".into());
        config.origin.host = Some("testhost".into());
        config.grpc.allow_remote = allow_remote;
        config.decide.default = "fixture".into();
        AppState::open(
            BraindHome::new(home_path),
            config,
            embedder.clone(),
            embedder,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn grpc_remote_policy_blocks_stale_completed_and_refused_receipts() {
        let home = tempfile::tempdir().unwrap();
        let status_args = json!({ "op": "status" }).to_string();

        // 1. Complete a local verify status receipt under allow_remote = false.
        {
            let state = open_state_at(home.path(), false);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = format!("http://{}", listener.local_addr().unwrap());
            let srv = tokio::spawn(async move {
                let _ = serve_with(state, listener, 512).await;
            });
            let mut client = connect(&addr).await.unwrap();
            let resp = client
                .verify(Request::new(VerbRequest {
                    session_id: "restart-s1".into(),
                    args_json: status_args.clone(),
                    request_id: "req-local-ok".into(),
                }))
                .await
                .unwrap();
            let (_, term) = collect(resp.into_inner()).await.unwrap();
            assert!(!term.is_error);
            srv.abort();
        }

        // 2. Reopen SAME home with allow_remote = true:
        //    - reusing req-local-ok MUST refuse despite completed receipt!
        //    - fresh req-remote-refused MUST refuse without persisting a stale refusal receipt.
        {
            let state = open_state_at(home.path(), true);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = format!("http://{}", listener.local_addr().unwrap());
            let srv = tokio::spawn(async move {
                let _ = serve_with(state, listener, 512).await;
            });
            let mut client = connect(&addr).await.unwrap();
            for rid in ["req-local-ok", "req-remote-refused"] {
                let resp = client
                    .verify(Request::new(VerbRequest {
                        session_id: "restart-s1".into(),
                        args_json: status_args.clone(),
                        request_id: rid.into(),
                    }))
                    .await
                    .unwrap();
                let (bytes, term) = collect(resp.into_inner()).await.unwrap();
                assert!(term.is_error, "{rid} must be refused in remote mode");
                assert!(
                    String::from_utf8_lossy(&bytes).contains("allow_remote"),
                    "{rid}: {}",
                    String::from_utf8_lossy(&bytes)
                );
            }
            srv.abort();
        }

        // 3. Reopen SAME home with allow_remote = false:
        //    req-remote-refused MUST now succeed (no stale refusal persisted).
        {
            let state = open_state_at(home.path(), false);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = format!("http://{}", listener.local_addr().unwrap());
            let srv = tokio::spawn(async move {
                let _ = serve_with(state, listener, 512).await;
            });
            let mut client = connect(&addr).await.unwrap();
            let resp = client
                .verify(Request::new(VerbRequest {
                    session_id: "restart-s1".into(),
                    args_json: status_args,
                    request_id: "req-remote-refused".into(),
                }))
                .await
                .unwrap();
            let (bytes, term) = collect(resp.into_inner()).await.unwrap();
            assert!(!term.is_error, "{}", String::from_utf8_lossy(&bytes));
            srv.abort();
        }
    }

    #[tokio::test]
    async fn grpc_verify_refuses_non_object_and_non_string_op_representations() {
        let bad_cases = [
            json!(["status"]),
            json!(["triage", "fixture", sample_bundle()]),
            json!({ "op": 0 }),
            json!({ "op": { "status": null } }),
        ];
        for allow_remote in [false, true] {
            let (_home, state) = open_state(allow_remote);
            let addr = spawn_grpc(state).await;
            let mut client = connect(&addr).await.unwrap();
            for (idx, bad) in bad_cases.iter().enumerate() {
                let resp = client
                    .verify(Request::new(VerbRequest {
                        session_id: format!("bad-shape-{allow_remote}"),
                        args_json: bad.to_string(),
                        request_id: format!("req-bad-{allow_remote}-{idx}"),
                    }))
                    .await
                    .unwrap();
                let (bytes, term) = collect(resp.into_inner()).await.unwrap();
                assert!(
                    term.is_error,
                    "allow_remote={allow_remote} case {bad} must fail: {}",
                    String::from_utf8_lossy(&bytes)
                );
                let msg = String::from_utf8_lossy(&bytes);
                assert!(
                    msg.contains("invalid arguments"),
                    "allow_remote={allow_remote} case {bad}: {msg}"
                );
            }
        }
    }
}

#[tokio::test]
async fn verify_refuses_non_object_and_non_string_op_representations() {
    let (_home, state) = open_state(false);
    let bad_cases = [
        json!(["status"]),
        json!(["triage", "fixture", sample_bundle()]),
        json!({ "op": 0 }),
        json!({ "op": { "status": null } }),
    ];
    for bad in bad_cases {
        let err = dispatch(&state, "s1", "verify", bad.clone())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("invalid arguments"),
            "unexpected error for {bad}: {err}"
        );
    }
}

#[tokio::test]
async fn verify_manifest_arg_checks_repo_relative_spelling_with_outer_at_dir() {
    let outer = tempfile::tempdir().unwrap();
    let repo = outer.path().join("agent@work").join("repo");
    let inner_bad = repo.join("bad@inner");
    std::fs::create_dir_all(&inner_bad).unwrap();
    let abs_ok = repo.join("verify.toml");
    std::fs::write(&abs_ok, "schema = \"brain-verify/manifest@1\"\n").unwrap();
    let abs_bad_inner = inner_bad.join("verify.toml");
    std::fs::write(&abs_bad_inner, "schema = \"brain-verify/manifest@1\"\n").unwrap();
    let abs_bad_hash = repo.join("bad#name.toml");
    std::fs::write(&abs_bad_hash, "schema = \"brain-verify/manifest@1\"\n").unwrap();

    // Valid relative and contained absolute spellings pass even when an outer
    // directory outside `repo_root` contains '@'.
    assert!(braind::tools::validate_manifest_arg("verify.toml", &repo).is_ok());
    assert!(
        braind::tools::validate_manifest_arg(abs_ok.to_str().unwrap(), &repo).is_ok(),
        "outer '@' outside repo_root must not fail validation"
    );
    // Relative/contained reserved delimiters still fail upfront (existing and missing).
    assert!(
        braind::tools::validate_manifest_arg(abs_bad_inner.to_str().unwrap(), &repo).is_err()
    );
    assert!(
        braind::tools::validate_manifest_arg(abs_bad_hash.to_str().unwrap(), &repo).is_err()
    );
    assert!(
        braind::tools::validate_manifest_arg(
            repo.join("bad#missing.toml").to_str().unwrap(),
            &repo
        )
        .is_err()
    );
    assert!(
        braind::tools::validate_manifest_arg(repo.join("missing.toml").to_str().unwrap(), &repo)
            .is_ok()
    );

    if !live_replay_ready(false) {
        eprintln!("skipping live Lean outer-'@' replay equivalence check: prerequisites unavailable");
        return;
    }

    std::fs::write(repo.join("lean-toolchain"), "leanprover/lean4:v4.36.0\n").unwrap();
    std::fs::write(
        repo.join("Spec.lean"),
        "namespace Demo\ntheorem ok (n : Nat) : n = n := rfl\nend Demo\n",
    )
    .unwrap();
    std::fs::write(repo.join("Audit.lean"), "import Lean\n").unwrap();
    std::fs::write(
        repo.join("index.json"),
        serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [{
                "theorem": "Demo.ok",
                "statement": "∀ (n : Nat), n = n",
                "axioms": [],
                "directSelectedDependencies": []
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        &abs_ok,
        "schema = \"brain-verify/manifest@1\"\nname = \"outer-at\"\ncopy_sources = [\"Spec.lean\", \"Audit.lean\"]\n[[lean_modules]]\nname = \"Spec\"\n[audit]\nmodule = \"Audit\"\nexpected_index = \"index.json\"\n",
    )
    .unwrap();

    let (_home, state) = open_state(false);
    let repo_root = repo.to_string_lossy().to_string();
    let rel_res = dispatch(
        &state,
        "s1",
        "verify",
        json!({ "op": "replay", "repo_root": repo_root, "manifest": "verify.toml" }),
    )
    .await
    .unwrap();
    let abs_res = dispatch(
        &state,
        "s1",
        "verify",
        json!({
            "op": "replay",
            "repo_root": repo_root,
            "manifest": abs_ok.to_str().unwrap()
        }),
    )
    .await
    .unwrap();
    assert_eq!(rel_res["verdict"], "proved", "{rel_res}");
    assert_eq!(abs_res["verdict"], "proved", "{abs_res}");
    assert_eq!(rel_res["manifest_path"], "verify.toml");
    assert_eq!(abs_res["manifest_path"], "verify.toml");
    assert_eq!(rel_res["proof_evidence_refs"], abs_res["proof_evidence_refs"]);

    // CLI absolute replay equivalence with outer '@'.
    let bin = env!("CARGO_BIN_EXE_braind");
    let cli_home = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(bin)
        .current_dir(&repo)
        .env("BRAIND_HOME", cli_home.path())
        .args([
            "verify",
            "replay",
            abs_ok.to_str().unwrap(),
            "--repo-root",
            repo.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["verdict"], "proved");
    assert_eq!(v["manifest_path"], "verify.toml");
}

#[tokio::test]
async fn verify_replay_catalogue_guards_reject_bad_manifest_and_key_upfront() {
    let (_home, state) = open_state(false);
    dispatch(
        &state,
        "s1",
        "attach",
        json!({ "brains": ["cattest"], "create": true, "description": "catalogue guard test" }),
    )
    .await
    .unwrap();

    // Non-.toml or delimiter-containing manifest rejected upfront.
    for bad in ["verify.txt", "bad#name.toml", "bad@name.toml", "C:/verify.toml"] {
        let err = dispatch(
            &state,
            "s1",
            "verify",
            json!({
                "op": "replay",
                "repo_root": "/tmp",
                "manifest": bad
            }),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            err.contains(".toml") || err.contains("reserved"),
            "unexpected error for {bad}: {err}"
        );
    }

    // Invalid explicit catalogue key MUST refuse before replay and leave zero collections.
    let err = dispatch(
        &state,
        "s1",
        "verify",
        json!({
            "op": "replay",
            "repo_root": "/nonexistent-must-not-run",
            "manifest": "verify.toml",
            "brain": "cattest",
            "key": "bad/key"
        }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("invalid verify key"), "{err}");
    let cols = dispatch(
        &state,
        "s1",
        "state",
        json!({ "brain": "cattest", "op": "collections" }),
    )
    .await
    .unwrap();
    assert_eq!(cols["collections"].as_array().unwrap().len(), 0, "{cols}");
}

#[tokio::test]
async fn verify_replay_partial_success_preserves_receipt_on_catalogue_error() {
    if !live_replay_ready(false) {
        eprintln!("skipping live Lean partial-success test: prerequisites unavailable");
        return;
    }

    let (_home, state) = open_state(false);
    dispatch(
        &state,
        "s1",
        "attach",
        json!({ "brains": ["cattest"], "create": true, "description": "catalogue guard test" }),
    )
    .await
    .unwrap();

    // Post-replay upsert failure (pre-declared incompatible `verifications` schema)
    // MUST preserve the full receipt and proof_evidence_refs with catalogued = false.
    dispatch(
        &state,
        "s1",
        "state",
        json!({
            "brain": "cattest",
            "op": "declare",
            "collection": "verifications",
            "description": "incompatible schema",
            "schema": {
                "fields": [{ "name": "unrelated_required", "kind": "string", "required": true }]
            }
        }),
    )
    .await
    .unwrap();

    let repo = tempfile::tempdir().unwrap();
    std::fs::write(repo.path().join("lean-toolchain"), "leanprover/lean4:v4.36.0\n").unwrap();
    std::fs::write(
        repo.path().join("Spec.lean"),
        "namespace Demo\ntheorem double_ok (n : Nat) : n + n = 2 * n := by omega\nend Demo\n",
    )
    .unwrap();
    std::fs::write(repo.path().join("Audit.lean"), "import Lean\n").unwrap();
    std::fs::write(
        repo.path().join("index.json"),
        serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [{
                "theorem": "Demo.double_ok",
                "statement": "∀ (n : Nat), n + n = 2 * n",
                "axioms": ["propext", "Quot.sound"],
                "directSelectedDependencies": []
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        repo.path().join("verify.toml"),
        "schema = \"brain-verify/manifest@1\"\nname = \"partial\"\ncopy_sources = [\"Spec.lean\", \"Audit.lean\"]\n[[lean_modules]]\nname = \"Spec\"\n[audit]\nmodule = \"Audit\"\nexpected_index = \"index.json\"\n",
    )
    .unwrap();

    let res = dispatch(
        &state,
        "s1",
        "verify",
        json!({
            "op": "replay",
            "repo_root": repo.path().display().to_string(),
            "manifest": "verify.toml",
            "brain": "cattest",
            "key": "partial-key"
        }),
    )
    .await
    .unwrap();
    assert_eq!(res["verdict"], "proved", "{res}");
    assert_eq!(res["catalogued"], false, "{res}");
    assert!(res["catalogue_error"].as_str().is_some_and(|s| !s.is_empty()), "{res}");
    assert_eq!(res["proof_evidence_refs"].as_array().unwrap().len(), 1, "{res}");
}

#[test]
fn cli_verify_replay_rejects_bad_manifest_and_timeout_bounds() {
    let bin = env!("CARGO_BIN_EXE_braind");
    let home = tempfile::tempdir().unwrap();
    let proj = tempfile::tempdir().unwrap();

    for (bad_manifest, expect_substr) in [
        ("verify.txt", ".toml"),
        ("bad#name.toml", "reserved"),
    ] {
        let out = std::process::Command::new(bin)
            .current_dir(proj.path())
            .env("BRAIND_HOME", home.path())
            .args(["verify", "replay", bad_manifest, "--repo-root", "."])
            .output()
            .unwrap();
        assert!(!out.status.success(), "expected failure for manifest {bad_manifest}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expect_substr),
            "expected {expect_substr:?} in stderr for {bad_manifest}, got: {stderr}"
        );
    }

    // Timeout validation matches [verify] replay_timeout_secs (default 180).
    for (bad_to, expect_substr) in [
        ("0", "must be >= 1"),
        ("181", "exceeds [verify] replay_timeout_secs"),
    ] {
        let out = std::process::Command::new(bin)
            .current_dir(proj.path())
            .env("BRAIND_HOME", home.path())
            .args([
                "verify",
                "replay",
                "verify.toml",
                "--repo-root",
                ".",
                "--timeout-secs",
                bad_to,
            ])
            .output()
            .unwrap();
        assert!(!out.status.success(), "expected failure for --timeout-secs {bad_to}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expect_substr),
            "expected {expect_substr:?} in stderr for --timeout-secs {bad_to}, got: {stderr}"
        );
    }
}

#[test]
fn cli_verify_replay_relative_root_dot_root_and_timeout_max() {
    if !live_replay_ready(false) {
        eprintln!("skipping live Lean CLI replay test: prerequisites unavailable");
        return;
    }

    let bin = env!("CARGO_BIN_EXE_braind");
    let home = tempfile::tempdir().unwrap();
    let parent = tempfile::tempdir().unwrap();
    let proj = parent.path().join("project");
    std::fs::create_dir_all(proj.join("project")).unwrap();
    std::fs::write(proj.join("lean-toolchain"), "leanprover/lean4:v4.36.0\n").unwrap();
    std::fs::write(
        proj.join("Spec.lean"),
        "namespace Demo\ntheorem ok (n : Nat) : n = n := rfl\nend Demo\n",
    )
    .unwrap();
    std::fs::write(proj.join("Audit.lean"), "import Lean\n").unwrap();
    std::fs::write(
        proj.join("index.json"),
        serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [{
                "theorem": "Demo.ok",
                "statement": "∀ (n : Nat), n = n",
                "axioms": [],
                "directSelectedDependencies": []
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        proj.join("verify.toml"),
        "schema = \"brain-verify/manifest@1\"\nname = \"rel-root\"\ncopy_sources = [\"Spec.lean\", \"Audit.lean\"]\n[[lean_modules]]\nname = \"Spec\"\n[audit]\nmodule = \"Audit\"\nexpected_index = \"index.json\"\n",
    )
    .unwrap();
    // Decoy at project/project/verify.toml that must NEVER be selected.
    std::fs::write(proj.join("project/verify.toml"), "INVALID TOML {{{{").unwrap();

    // Relative repo_root = "project" with manifest = "verify.toml".
    let out = std::process::Command::new(bin)
        .current_dir(parent.path())
        .env("BRAIND_HOME", home.path())
        .args(["verify", "replay", "verify.toml", "--repo-root", "project"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["verdict"], "proved");
    assert_eq!(v["manifest_path"], "verify.toml");

    // Explicit repo_root = "." with manifest = "verify.toml".
    let out = std::process::Command::new(bin)
        .current_dir(&proj)
        .env("BRAIND_HOME", home.path())
        .args(["verify", "replay", "verify.toml", "--repo-root", "."])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    // Timeout upper bound 180 is accepted.
    let out_max = std::process::Command::new(bin)
        .current_dir(&proj)
        .env("BRAIND_HOME", home.path())
        .args([
            "verify",
            "replay",
            "verify.toml",
            "--repo-root",
            ".",
            "--timeout-secs",
            "180",
        ])
        .output()
        .unwrap();
    assert!(out_max.status.success(), "{}", String::from_utf8_lossy(&out_max.stderr));
}

#[tokio::test]
async fn decide_and_verify_triage_support_multi_profile_comparison_and_preflight() {
    let (_home, state) = open_state(false);

    // 1. Mutually exclusive profile and profiles refused on both decide and verify triage.
    let mut decide_both = sample_decide_args();
    decide_both["profiles"] = json!(["fixture"]);
    let err = dispatch(&state, "s1", "decide", decide_both)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("not both"), "{err}");

    let err = dispatch(
        &state,
        "s1",
        "verify",
        json!({
            "op": "triage",
            "profile": "fixture",
            "profiles": ["fixture"],
            "bundle": sample_bundle()
        }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("not both"), "{err}");

    // 2. Hermetic zero-spend preflight check: configured OpenAI Decisions profile
    //    with an explicitly missing temp key file + local mock endpoint refuses
    //    unconditionally without touching live OpenAI or hitting the mock server.
    use std::sync::atomic::{AtomicUsize, Ordering};
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = Arc::clone(&hits);
    let mock_app = axum::Router::new().route(
        "/v1/decisions",
        axum::routing::post(move || {
            let h = Arc::clone(&hits_srv);
            async move {
                h.fetch_add(1, Ordering::SeqCst);
                axum::http::StatusCode::INTERNAL_SERVER_ERROR
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let home_missing = tempfile::tempdir().unwrap();
    let missing_key_path = home_missing.path().join("definitely_missing_openai_key");
    let embedder_m = Arc::new(HashEmbedder::new(64));
    let mut cfg_missing = Config::default();
    cfg_missing.origin.user = Some("tester".into());
    cfg_missing.origin.host = Some("testhost".into());
    cfg_missing.decide.default = "fixture".into();
    cfg_missing.decide.providers.insert(
        "openai_missing".into(),
        brain_decide::ProviderProfileConfig {
            kind: brain_decide::ProviderKind::OpenaiDecisions,
            endpoint: Some(format!("http://{mock_addr}/v1/decisions")),
            api_key_file: Some(missing_key_path),
            api_key_env: None,
            ..brain_decide::ProviderProfileConfig::default()
        },
    );
    let state_missing =
        AppState::open(BraindHome::new(home_missing.path()), cfg_missing, embedder_m.clone(), embedder_m)
            .unwrap();
    let mut oai_req = sample_decide_args();
    oai_req.as_object_mut().unwrap().remove("profile");
    oai_req["profiles"] = json!(["fixture", "openai_missing"]);
    let err = dispatch(&state_missing, "s1", "decide", oai_req)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("definitely_missing_openai_key") || err.contains("openai_api_key"),
        "{err}"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0, "mock OpenAI endpoint must receive zero hits");
    server.abort();

    // 3. Multi-profile decide and verify triage compare cleanly with configured fixture profiles,
    //    and default catalogue keys keep single-model and distinct comparison receipts separate.
    let home = tempfile::tempdir().unwrap();
    let embedder = Arc::new(HashEmbedder::new(64));
    let mut cfg = Config::default();
    cfg.origin.user = Some("tester".into());
    cfg.origin.host = Some("testhost".into());
    cfg.decide.default = "fixture".into();
    for extra in ["fixture_b", "fixture_c"] {
        cfg.decide.providers.insert(
            extra.into(),
            brain_decide::ProviderProfileConfig {
                kind: brain_decide::ProviderKind::Fixture,
                ..brain_decide::ProviderProfileConfig::default()
            },
        );
    }
    let state2 = AppState::open(BraindHome::new(home.path()), cfg, embedder.clone(), embedder).unwrap();
    dispatch(
        &state2,
        "s1",
        "attach",
        json!({ "brains": ["cmp"], "create": true, "write": "cmp" }),
    )
    .await
    .unwrap();

    let mut cmp_req = sample_decide_args();
    cmp_req.as_object_mut().unwrap().remove("profile");
    cmp_req["profiles"] = json!(["fixture", "fixture_b"]);
    let multi = dispatch(&state2, "s1", "decide", cmp_req).await.unwrap();
    assert_eq!(multi["profile_order"], json!(["fixture", "fixture_b"]));
    assert_eq!(multi["summary"]["profiles_compared"], 2);
    assert_eq!(multi["summary"]["unanimous_count"], multi["summary"]["questions_total"]);

    let tri_cmp = dispatch(
        &state2,
        "s1",
        "verify",
        json!({
            "op": "triage",
            "profiles": ["fixture", "fixture_b"],
            "bundle": sample_bundle(),
            "brain": "cmp",
            "key": "cmp-triage-1"
        }),
    )
    .await
    .unwrap();
    assert_eq!(tri_cmp["schema"], "brain-verify/triage-compare@1");
    assert_eq!(tri_cmp["catalogued"], true);
    assert_eq!(tri_cmp["catalogued_ref"], "cmp:verifications:cmp-triage-1");
    assert_eq!(tri_cmp["unanimous_action"], true);

    // freshness must reject catalogued triage_compare receipts just like triage receipts.
    let ferr = dispatch(
        &state2,
        "s1",
        "verify",
        json!({
            "op": "freshness",
            "repo_root": home.path().display().to_string(),
            "brain": "cmp",
            "key": "cmp-triage-1"
        }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(ferr.contains("triage receipt"), "{ferr}");

    // Default catalogue keys must NOT collide between single-model triage and comparisons.
    let def_single = dispatch(
        &state2,
        "s1",
        "verify",
        json!({
            "op": "triage",
            "profile": "fixture",
            "bundle": sample_bundle(),
            "brain": "cmp"
        }),
    )
    .await
    .unwrap();
    let def_cmp_ab = dispatch(
        &state2,
        "s1",
        "verify",
        json!({
            "op": "triage",
            "profiles": ["fixture", "fixture_b"],
            "bundle": sample_bundle(),
            "brain": "cmp"
        }),
    )
    .await
    .unwrap();
    let def_cmp_ac = dispatch(
        &state2,
        "s1",
        "verify",
        json!({
            "op": "triage",
            "profiles": ["fixture", "fixture_c"],
            "bundle": sample_bundle(),
            "brain": "cmp"
        }),
    )
    .await
    .unwrap();

    let ref_single = def_single["catalogued_ref"].as_str().unwrap();
    let ref_ab = def_cmp_ab["catalogued_ref"].as_str().unwrap();
    let ref_ac = def_cmp_ac["catalogued_ref"].as_str().unwrap();
    assert_ne!(ref_single, ref_ab);
    assert_ne!(ref_single, ref_ac);
    assert_ne!(ref_ab, ref_ac);
    assert!(ref_single.contains(":verifications:triage-"), "{ref_single}");
    assert!(ref_ab.contains(":verifications:triage-compare-"), "{ref_ab}");
    assert!(ref_ac.contains(":verifications:triage-compare-"), "{ref_ac}");

    let rows = dispatch(
        &state2,
        "s1",
        "state",
        json!({ "op": "list", "brain": "cmp", "collection": "verifications" }),
    )
    .await
    .unwrap();
    let docs = rows["documents"].as_array().unwrap();
    let kinds: std::collections::BTreeMap<&str, &str> = docs
        .iter()
        .map(|d| (d["key"].as_str().unwrap(), d["body"]["kind"].as_str().unwrap()))
        .collect();
    let key_single = ref_single.rsplit(':').next().unwrap();
    let key_ab = ref_ab.rsplit(':').next().unwrap();
    let key_ac = ref_ac.rsplit(':').next().unwrap();
    assert_eq!(kinds.get(key_single), Some(&"triage"));
    assert_eq!(kinds.get(key_ab), Some(&"triage_compare"));
    assert_eq!(kinds.get(key_ac), Some(&"triage_compare"));
}

#[tokio::test]
async fn mcp_initialize_and_tools_list_advertise_proving_guidance_and_caveats() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (_home, state) = open_state(false);
    let expected = braind::tools::MCP_SERVER_INSTRUCTIONS;
    assert!(expected.contains("probabilistic"), "{expected}");
    assert!(expected.contains("fixture"), "{expected}");
    assert!(expected.contains("VERIFY_RUBRIC_V1"), "{expected}");
    assert!(expected.contains("proof_evidence_refs"), "{expected}");
    assert!(expected.contains("index.json"), "{expected}");
    assert!(expected.contains("allow_remote"), "{expected}");

    // 1. HTTP POST /mcp `initialize` carries `result.instructions`.
    let app = braind::mcp::router(state.clone(), "tok-test".into());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let init_body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2025-03-26" }
    })
    .to_string();
    let raw_req = format!(
        "POST /mcp HTTP/1.1\r\n\
         Host: {addr}\r\n\
         Authorization: Bearer tok-test\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n\
         {init_body}",
        init_body.len()
    );
    let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();
    sock.write_all(raw_req.as_bytes()).await.unwrap();
    let mut raw_resp = String::new();
    sock.read_to_string(&mut raw_resp).await.unwrap();
    srv.abort();
    let (_head, body) = raw_resp
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("malformed HTTP response: {raw_resp:?}"));
    let http_json: Value = serde_json::from_str(body)
        .unwrap_or_else(|e| panic!("invalid JSON body ({e}): {body:?}"));
    assert_eq!(http_json["result"]["instructions"], expected);

    // 2. Stdio `shim` `initialize` carries the exact same `result.instructions`.
    #[cfg(feature = "grpc")]
    {
        let mut sc = braind::shim::ShimClient::new(
            "http://127.0.0.1:1".into(),
            braind::shim::ShimLabels::default(),
        );
        let input = format!("{init_body}\n");
        let mut out = Vec::new();
        braind::shim::shim(&mut sc, std::io::Cursor::new(input.into_bytes()), &mut out)
            .await
            .unwrap();
        let shim_json: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(shim_json["result"]["instructions"], expected);
    }

    // 3. `tools/list` descriptions for `decide` and `verify` carry usage + caveats
    //    and match the actual serialized enums/fields.
    let tools = braind::tools::schemas();
    let arr = tools.as_array().unwrap();
    let decide = arr.iter().find(|t| t["name"] == "decide").unwrap();
    let d_desc = decide["description"].as_str().unwrap();
    for needle in ["probabilistic", "fixture", "GEMINI_API_KEY", "OPENAI_API_KEY", "comparisons"] {
        assert!(d_desc.contains(needle), "decide desc missing {needle}: {d_desc}");
    }
    let rf_desc = decide["inputSchema"]["properties"]["render_format"]["description"]
        .as_str()
        .unwrap();
    for fmt in ["structured_xml", "canonical_json"] {
        assert!(rf_desc.contains(fmt), "render_format desc missing {fmt}: {rf_desc}");
    }
    assert!(
        !rf_desc.contains("yaml") && !rf_desc.contains("toon"),
        "render_format desc advertises unsupported format: {rf_desc}"
    );
    let verify = arr.iter().find(|t| t["name"] == "verify").unwrap();
    let v_desc = verify["description"].as_str().unwrap();
    for needle in [
        "VERIFY_RUBRIC_V1",
        "unanimous_action",
        "pair_consensus",
        "proof_evidence_refs",
        "index.json",
        "allow_remote",
        "fixture",
        "triage receipts",
    ] {
        assert!(v_desc.contains(needle), "verify desc missing {needle}: {v_desc}");
    }
    let learn = arr.iter().find(|t| t["name"] == "learn").unwrap();
    let ref_desc = learn["inputSchema"]["properties"]["evidence"]["items"]["properties"]["ref"]
        ["description"]
        .as_str()
        .unwrap();
    assert!(
        ref_desc.contains("<rel-manifest.toml>#<Theorem>@<sha>"),
        "Evidence.ref description missing proof format: {ref_desc}"
    );
}
