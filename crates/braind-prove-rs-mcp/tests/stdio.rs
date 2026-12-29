use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use brain_verify::{
    CheckEvidence, CheckKindCounts, CompileConfig, CoverageState, LlvmSymbolState, LoopFacts, Obs,
    RustIrReport, DEFAULT_AENEAS_PIN,
};
use serde_json::{json, Value};

fn send(stdin: &mut impl Write, reader: &mut impl BufRead, msg: Value) -> Value {
    let mut line = serde_json::to_vec(&msg).unwrap();
    line.push(b'\n');
    stdin.write_all(&line).unwrap();
    stdin.flush().unwrap();
    let mut buf = String::new();
    let n = reader.read_line(&mut buf).unwrap();
    assert!(n > 0, "unexpected EOF waiting for response to {msg}");
    serde_json::from_str(&buf).unwrap()
}

fn send_notification(stdin: &mut impl Write, msg: Value) {
    let mut line = serde_json::to_vec(&msg).unwrap();
    line.push(b'\n');
    stdin.write_all(&line).unwrap();
    stdin.flush().unwrap();
}

fn sample_ir(symbol: &str) -> RustIrReport {
    RustIrReport {
        schema: "brain-verify/rust-ir@1".into(),
        repo_root: "/tmp/sample".into(),
        package: "sample".into(),
        symbol: symbol.into(),
        compile_config: CompileConfig {
            profile: "dev".into(),
            target_triple: None,
            features: vec![],
            overflow_checks: true,
            opt_level_mir: "0".into(),
            opt_level_llvm: "2".into(),
            codegen_units: 1,
            rustc_version: Some("rustc 1.100.1".into()),
            charon_version: None,
            aeneas_version: None,
            aeneas_pin: DEFAULT_AENEAS_PIN.into(),
            monomorphized_instance: None,
            effective_features: vec![],
            effective_features_known: false,
        },
        coverage: CoverageState::SupportedConfirmed,
        coverage_reasons: vec![],
        reachable_opaques: vec![],
        has_unsafe_sig: false,
        has_unsafe_body: false,
        has_dyn_dispatch: false,
        has_interior_mut: false,
        loop_obs: Obs::Complete(LoopFacts {
            has_loops: false,
            is_recursive: false,
            in_mutual_rec_scc: false,
        }),
        fan_in_obs: Obs::Complete(2),
        checks: CheckEvidence {
            known_mir_and_attributed: CheckKindCounts::default(),
            surviving_opt_checks: CheckKindCounts::default(),
            unattributed_caller_panics: 0,
            mir_complete: true,
            opt_elision_complete: true,
            llvm_symbol_state: LlvmSymbolState::Emitted,
            incomplete_reasons: vec![],
        },
        has_safety_doc: false,
        safety_doc_excerpt: None,
        has_panics_doc: false,
        panics_doc_excerpt: None,
        has_io_or_async: false,
        clippy_hazards: vec![],
        pretty_llbc: "fn add(a: u32, b: u32) -> u32".into(),
        pretty_llbc_truncated: false,
        raw_llbc_bytes: 128,
        kani_harnesses: vec![],
        target_source_excerpt: None,
        crate_name: None,
        resolved_symbol: None,
        target_source_file: None,
        target_source_sha256: None,
        target_impl_digest: None,
    }
}

#[test]
fn replay_always_returns_advice_outside_the_receipt() {
    let home = tempfile::tempdir().unwrap();
    let coord = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("prove-rs.toml"),
        format!("trusted_repo_roots = [{:?}]\n", repo.path()),
    )
    .unwrap();
    std::fs::write(
        repo.path().join("lean-toolchain"),
        "leanprover/lean4:v4.36.0\n",
    )
    .unwrap();
    std::fs::write(
        repo.path().join("verify.toml"),
        r#"schema = "brain-verify/manifest@2"
name = "profile"
copy_sources = ["Check.lean"]
[[lean_modules]]
name = "Check"
"#,
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_braind-prove-rs"))
        .env("BRAIND_HOME", home.path())
        .env("BRAIND_COORD_DIR", coord.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    for lines in [999, 1_000] {
        let source = format!(
            "theorem t : True := trivial\n{}",
            "-- padding\n".repeat(lines - 1)
        );
        std::fs::write(repo.path().join("Check.lean"), source).unwrap();
        let response = send(
            &mut stdin,
            &mut reader,
            json!({
                "jsonrpc":"2.0", "id":lines, "method":"tools/call",
                "params":{"name":"replay","arguments":{
                    "repo_root":repo.path(),"manifest_path":"verify.toml","memoize":false
                }}
            }),
        );
        assert_eq!(response["result"]["isError"], false, "{response}");
        let body: Value =
            serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(body["receipt"]["schema"], "brain-verify/proof-receipt@2");
        assert!(body["receipt"].get("refactor_hint").is_none());
        let profile = &body["profile"];
        let module = &profile["modules"]["Check"];
        assert_eq!(module["source_lines"], lines);
        if lines >= 1_000 || module["positive_ms"].as_u64().unwrap() >= 10_000 {
            assert!(profile["refactor_hint"]
                .as_str()
                .unwrap()
                .contains("Check.lean"));
        } else {
            assert!(profile.get("refactor_hint").is_none());
        }
    }
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[test]
fn stdio_lifecycle_untrusted_refusal_and_fixture_triage() {
    let home = tempfile::tempdir().unwrap();
    let coord = tempfile::tempdir().unwrap();
    let untrusted = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("prove-rs.toml"), "trusted_repo_roots = []\n").unwrap();

    let bin = env!("CARGO_BIN_EXE_braind-prove-rs");
    let mut child = Command::new(bin)
        .env("BRAIND_HOME", home.path())
        .env("BRAIND_COORD_DIR", coord.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn braind-prove-rs");

    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    // 1. initialize + notification ignored
    let init = send(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } }
        }),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "braind-prove-rs");
    let instr = init["result"]["instructions"].as_str().unwrap();
    assert!(instr.contains("VERIFY_RUBRIC_V2"));
    assert!(instr.contains("trusted_repo_roots"));
    send_notification(
        &mut stdin,
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    );

    // 2. tools/list advertises the exact tool surface
    let list = send(
        &mut stdin,
        &mut reader,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    );
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "status",
            "inspect_ir",
            "triage",
            "check_spec",
            "replay",
            "freshness",
            "check"
        ]
    );
    let replay = &list["result"]["tools"][4]["inputSchema"]["properties"];
    assert!(replay["jobs"].is_object());
    assert_eq!(replay["memoize"]["type"], "boolean");
    assert_eq!(replay["partition_generated"]["type"], "boolean");
    assert_eq!(replay["partition_generated"]["default"], true);
    assert_eq!(replay["reuse_proofs"]["default"], true);
    assert_eq!(replay["refresh"]["type"], "boolean");
    assert!(replay.get("timings").is_none());
    assert!(instr.contains("profile.refactor_hint"));
    assert!(list["result"]["tools"][5]["inputSchema"]["properties"]["symbol"].is_object());

    // 3. status reports empty trusted_repo_roots and coord_dir
    let st = send(
        &mut stdin,
        &mut reader,
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "status", "arguments": {} } }),
    );
    assert_eq!(st["result"]["isError"], false, "{st}");
    let st_body: Value = serde_json::from_str(st["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(st_body["trusted_repo_roots"], json!([]));

    // 4. All repo-executing tools refuse untrusted repo_root pre-exec
    for (id, name, args) in [
        (
            11,
            "check",
            json!({ "repo_root": untrusted.path(), "manifest_path": "verify.toml" }),
        ),
        (
            4,
            "inspect_ir",
            json!({ "repo_root": untrusted.path(), "symbol": "sample::add" }),
        ),
        (
            5,
            "check_spec",
            json!({ "repo_root": untrusted.path(), "package": "sample" }),
        ),
        (
            6,
            "replay",
            json!({ "repo_root": untrusted.path(), "manifest_path": "verify.toml", "jobs": 2, "memoize": true }),
        ),
        (
            7,
            "freshness",
            json!({
                "repo_root": untrusted.path(),
                "receipt": {
                    "schema": "brain-verify/proof-receipt@2",
                    "manifest_path": "verify.toml",
                    "manifest_sha256": "0",
                    "source_shas": {},
                    "toolchain": {
                        "pinned_toolchain_file": "lean-toolchain",
                        "lean_version": "4.36.0",
                        "aeneas_pin": "b89ab1e"
                    },
                    "extraction_snapshot_sha256": "0",
                    "verified_obligations": [],
                    "obligation_digest": "0",
                    "claims": [],
                    "axioms_union": [],
                    "negatives_declared": 0,
                    "negatives_checked": 0,
                    "negatives_passed": 0,
                    "verdict": "proved",
                    "receipt_sha256": "0"
                }
            }),
        ),
    ] {
        let resp = send(
            &mut stdin,
            &mut reader,
            json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": args } }),
        );
        assert_eq!(resp["result"]["isError"], true, "{name}: {resp}");
        let txt = resp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            txt.contains("trusted_repo_roots"),
            "{name} should fail closed on untrusted root: {txt}"
        );
    }

    // 5. Offline triage using pre-extracted IR + fixture profile succeeds
    let tr = send(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "triage",
                "arguments": {
                    "profile": "fixture",
                    "ir": sample_ir("sample::add"),
                    "spec": {
                        "intent": "Add two u32 values within u32::MAX without panicking.",
                        "domain": { "kind": "restricted", "requires": ["a + b <= u32::MAX"] },
                        "ensures": ["result == a + b"],
                        "panic_policy": { "kind": "no_panic" },
                        "intended_payoffs": [],
                        "guarantees": { "totality_no_panic": true }
                    }
                }
            }
        }),
    );
    assert_eq!(tr["result"]["isError"], false, "{tr}");
    let tr_body: Value = serde_json::from_str(tr["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(tr_body["rubric_version"], "verify-rubric@2");
    assert_eq!(tr_body["schema"], "brain-verify/triage-receipt@2");

    // 6. Caller-asserted precond_coverage field is rejected (deny_unknown_fields)
    let raw_cov = send(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "triage",
                "arguments": {
                    "profile": "fixture",
                    "ir": sample_ir("sample::add"),
                    "precond_coverage": { "div_by_zero": "all_sites_verified" },
                    "spec": {
                        "intent": "Add two u32 values within u32::MAX without panicking.",
                        "domain": { "kind": "restricted", "requires": ["a + b <= u32::MAX"] },
                        "ensures": ["result == a + b"],
                        "panic_policy": { "kind": "no_panic" },
                        "intended_payoffs": [],
                        "guarantees": { "totality_no_panic": true }
                    }
                }
            }
        }),
    );
    assert_eq!(raw_cov["result"]["isError"], true, "{raw_cov}");

    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success(), "braind-prove-rs exited with {status}");
}
