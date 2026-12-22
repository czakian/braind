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

#[tokio::test]
async fn verify_replay_catalogues_proof_refs_and_freshness_detects_drift() {
    let status = brain_verify::toolchain_status(None);
    if !status.lean.present {
        eprintln!("skipping live Lean replay test: lean not present on host");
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
}
