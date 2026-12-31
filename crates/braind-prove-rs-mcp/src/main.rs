//! `braind-prove-rs` — standalone daemon-free stdio MCP server for Rust
//! spec-driven verification (`status`, `inspect_ir`, `triage`, `check_spec`,
//! `replay`, `freshness`, `check`).
//!
//! Zero `lancedb`, `rusqlite`, `candle`, `axum`, or `tonic` dependencies.
//! Raw `.llbc`, `.mir`, and `.ll` stay strictly out-of-band in `$TMPDIR`.
//! All executing repository calls fail closed outside `prove-rs.toml`'s
//! `trusted_repo_roots` and run through `exec_boundary` with cleared env.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use brain_decide::{
    resolve_coord_dir, validate_profile_list, CoordConfig, DecideConfig, DecisionRegistry,
};
use brain_verify::{
    check_receipt_freshness_on_disk, discover_kani_harnesses_checked, execute_trusted_repo_tool,
    receipt_with_proof_evidence, resolve_contained_cargo_package, resolve_user_tool,
    toolchain_status, triage_v2, validate_package_name, validate_rust_symbol,
    validate_trusted_repo_root, AgentBooleanSpec, LocalReplay, ProofGoalSpec, ProveRsConfig,
    ReplayOptions, RustIrOptions, RustIrReport, TriageInputV2, VerificationReceipt,
    MAX_TOOL_OUTPUT_BYTES,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const PROTOCOL_VERSION: &str = "2025-03-26";

const MCP_SERVER_INSTRUCTIONS: &str = "\
braind-prove-rs is a standalone, daemon-free Rust spec-driven verification MCP server. \
It extracts compiler artifacts (Charon LLBC, -O0 MIR, -O2 LLVM-IR, Clippy) out-of-band so raw \
IR stays out of agent context, evaluates atomic positive-polarity VERIFY_RUBRIC_V2 booleans, \
runs Kani harnesses, and replays Lean 4.36/Aeneas proofs + negative-control mutants.\n\n\
Recommended loop: (1) `status` probes lean/lake/charon/aeneas/kani and shows trusted_repo_roots \
+ coordination settings from `$BRAIND_HOME/prove-rs.toml` and `coord.toml`; \
(2) `inspect_ir` summarizes a Rust symbol's coverage (`supported_confirmed`/`blocked`/`unknown`), \
loop/fan-in facts, surviving vs known check sites, and bounded pretty LLBC; \
(3) `triage` evaluates a `ProofGoalSpec` + IR (extracting IR if omitted) with 1 or 2 \
`zero_output_tokens == true` decision profiles — advisory only, never a proof; inspect \
`calibration_notice`, `assessments[qid]`, `worst_contract_status`, and mandatory vs advisory \
`obligations`; \
(4) `check_spec` runs bounded `cargo kani` harnesses and reports `vacuous` for a harness with no \
reachable check, `no_harnesses` when there is none to run; \
(5) use the `lean4` (`lean-beam-mcp`) MCP server directly for interactive tactic stepping; \
(6) `replay` acquires a host-user replay slot (`<coord_dir>/replay-<slot>.lock`), runs \
`verify.toml` + mutants in a disposable scratch dir, and returns `receipt.proof_evidence_refs` to cite \
in `brains.learn`/`brains.relearn` (`evidence: [{type: \"proof\", ref: \"<manifest>#<Theorem>@<sha>\"}]`). \
The list is empty, with `receipt.proof_evidence_withheld` giving the reason, unless the verdict is \
`proved` and every declared negative control ran and passed; \
(7) Both `replay` and `check` return {profile, receipt}. Read profile.refactor_hint when present \
and consider splitting costly proof families. Keep imports narrow and check profile.deferred_module_builds \
for earlier siblings avoided by exact theorem rejections. Pass only receipt to `freshness`.\n\
(8) Prefer `check` for repeated local checks. It reuses complete \
audited local evidence on a match and replays on a miss. Use replay with memoize=false for independent evidence.\n\n\
Security & caveats: executing tools fail closed unless `repo_root` is under \
`prove-rs.toml` `trusted_repo_roots` (empty by default). Child env strips API keys and \
`BRAIND_TOKEN` (`env_clear()`), but does not sandbox build scripts or proc-macros. Live triage \
requires a `zero_output_tokens == true` provider (`gemini` via `~/.braind/gemini_api_key`/`GEMINI_API_KEY` \
or `openai` `/v1/decisions` via `~/.braind/openai_api_key`/`OPENAI_API_KEY`); local `openai_compat` \
is rejected at preflight (use `braind-decide` for `openai_compat`); `profile: \"fixture\"` is offline test data only.";

#[derive(Debug, Default, Deserialize)]
struct DecideOnlyConfigFile {
    #[serde(default)]
    decide: DecideConfig,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StatusArgs {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InspectIrArgs {
    /// Repository root (must lie under `prove-rs.toml` `trusted_repo_roots`).
    repo_root: String,
    /// Rust symbol path (e.g. `my_crate::module::func`).
    symbol: String,
    /// Optional Cargo package name (`-p`).
    #[serde(default)]
    package: Option<String>,
    /// Optional Cargo features to enable.
    #[serde(default)]
    features: Vec<String>,
    /// Run targeted Clippy hazard checks (default: true).
    #[serde(default = "default_true")]
    run_clippy: bool,
    /// Run Pass C (`-O0` MIR and `-O2` LLVM-IR check provenance; default: true).
    #[serde(default = "default_true")]
    run_pass_c: bool,
    /// List Kani harnesses if available (default: false).
    #[serde(default)]
    run_kani_list: bool,
    /// Optional per-step timeout override in seconds.
    #[serde(default)]
    timeout_secs: Option<u64>,
    /// Optional lib/bin target hint for Cargo.
    #[serde(default)]
    crate_lib_or_bin: Option<String>,
    /// Optional source file hint relative to `repo_root`.
    #[serde(default)]
    source_file_hint: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TriageArgs {
    /// Concise `ProofGoalSpec` describing intent, domain, ensures, panic policy, and guarantees.
    spec: ProofGoalSpec,
    /// Pre-extracted `RustIrReport` (if omitted, `repo_root` and `symbol` are required and `inspect_ir` runs first).
    #[serde(default)]
    ir: Option<RustIrReport>,
    /// Repository root (required when `ir` is omitted; must be in `trusted_repo_roots`).
    #[serde(default)]
    repo_root: Option<String>,
    /// Rust symbol path (required when `ir` is omitted).
    #[serde(default)]
    symbol: Option<String>,
    #[serde(default)]
    package: Option<String>,
    #[serde(default)]
    features: Vec<String>,
    #[serde(default = "default_true")]
    run_clippy: bool,
    #[serde(default = "default_true")]
    run_pass_c: bool,
    #[serde(default)]
    run_kani_list: bool,
    #[serde(default)]
    timeout_secs: Option<u64>,
    #[serde(default)]
    crate_lib_or_bin: Option<String>,
    #[serde(default)]
    source_file_hint: Option<String>,
    /// Optional fresh `VerificationReceipt` bound to this `spec_sha256` and `symbol` to prove precondition coverage.
    #[serde(default)]
    proof_receipt: Option<VerificationReceipt>,
    /// Whether caller context was supplied for halting payoff gating.
    #[serde(default)]
    caller_context_present: bool,
    /// Optional brief caller context text.
    #[serde(default)]
    caller_context: Option<String>,
    /// True if the target participates in a mutually recursive contract.
    #[serde(default)]
    mut_rec_contract: bool,
    /// Optional extra atomic Boolean questions (up to 32).
    #[serde(default)]
    agent_questions: BTreeMap<String, AgentBooleanSpec>,
    /// Single decision provider profile (exclusive with `profiles`).
    #[serde(default)]
    profile: Option<String>,
    /// Up to 2 decision provider profiles for pooled comparison (exclusive with `profile`).
    #[serde(default)]
    profiles: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CheckSpecArgs {
    /// Repository root (must lie under `prove-rs.toml` `trusted_repo_roots`).
    repo_root: String,
    /// Optional Cargo package name (`-p`).
    #[serde(default)]
    package: Option<String>,
    /// Optional Kani harness symbol to verify (`--harness`).
    #[serde(default)]
    harness: Option<String>,
    /// Optional `--default-unwind` bound for Kani.
    #[serde(default)]
    unwind: Option<u32>,
    /// Optional timeout override in seconds.
    #[serde(default)]
    timeout_secs: Option<u64>,
    /// When true, lists harnesses (`cargo kani --list`) without running CBMC proofs.
    #[serde(default)]
    list_only: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReplayArgs {
    /// Repository root (must lie under `prove-rs.toml` `trusted_repo_roots`).
    repo_root: String,
    /// Manifest path (`.toml`, relative to `repo_root` or contained absolute path).
    manifest_path: String,
    /// Run declared negative-control mutants (default: true).
    #[serde(default = "default_true")]
    run_negatives: bool,
    /// Use replay-local generated Lean partitions. Set false with memoize=false for a whole-module comparison.
    #[serde(default = "default_true")]
    partition_generated: bool,
    /// Reuse isolated, unchanged handwritten prerequisites within this replay. Set false to rebuild all visited proofs.
    #[serde(default = "default_true")]
    reuse_proofs: bool,
    /// Host slots for independent proof modules and mutants, including the primary (default all idle).
    #[serde(default)]
    jobs: Option<std::num::NonZeroUsize>,
    /// Reuse matching local negative-control diagnostics (default true).
    #[serde(default = "default_true")]
    memoize: bool,
    /// Invalidate matching entries and recheck every negative control.
    #[serde(default)]
    refresh: bool,
    /// Optional per-step timeout override (bounded by `prove-rs.toml` `replay_timeout_secs`).
    #[serde(default)]
    timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FreshnessArgs {
    /// Exact Rust target in this receipt for a review of downstream claims.
    #[serde(default)]
    symbol: Option<String>,
    /// Repository root (must lie under `prove-rs.toml` `trusted_repo_roots`).
    repo_root: String,
    /// Previously returned `VerificationReceipt` (`brain-verify/proof-receipt@2`).
    receipt: VerificationReceipt,
}

fn default_true() -> bool {
    true
}

fn default_home() -> PathBuf {
    if let Some(h) = std::env::var_os("BRAIND_HOME").filter(|s| !s.is_empty()) {
        return PathBuf::from(h);
    }
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".braind"))
        .unwrap_or_else(|| PathBuf::from(".braind"))
}

fn load_decide_config(home: &Path) -> Result<DecideConfig, String> {
    let path = home.join("config.toml");
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let parsed: DecideOnlyConfigFile =
                toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(parsed.decide)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(DecideConfig::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn validate_manifest_arg(manifest: &str, repo_root: &Path) -> Result<(), String> {
    let mp = Path::new(manifest);
    let file_name = mp
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("manifest {manifest:?} must be a valid UTF-8 .toml filename"))?;
    if file_name.len() <= ".toml".len() || !file_name.ends_with(".toml") {
        return Err(format!(
            "manifest {manifest:?} must end in .toml with a non-empty stem"
        ));
    }
    let check_rel = |rel: &str| {
        brain_core::standards::format_proof_ref(rel, "Probe", "000000")
            .map(|_| ())
            .map_err(|e| {
                format!("manifest relative path {rel:?} violates proof-reference grammar: {e}")
            })
    };
    if !mp.is_absolute() {
        return check_rel(manifest);
    }
    let rel_opt = match (std::fs::canonicalize(repo_root), std::fs::canonicalize(mp)) {
        (Ok(root), Ok(abs_m)) => abs_m.strip_prefix(&root).ok().map(Path::to_path_buf),
        (Ok(root), Err(_)) => mp
            .strip_prefix(repo_root)
            .or_else(|_| mp.strip_prefix(&root))
            .ok()
            .map(Path::to_path_buf),
        (Err(_), _) => mp.strip_prefix(repo_root).ok().map(Path::to_path_buf),
    };
    if let Some(rel) = rel_opt {
        let rel_str = rel
            .to_str()
            .ok_or_else(|| format!("manifest {manifest:?} must be valid UTF-8"))?;
        return check_rel(rel_str);
    }
    Ok(())
}

fn schema_for<T: JsonSchema>() -> Value {
    let gen = schemars::generate::SchemaSettings::draft07().into_generator();
    let schema = gen.into_root_schema_for::<T>();
    serde_json::to_value(schema).unwrap_or_else(|_| json!({ "type": "object" }))
}

fn tools_list() -> Value {
    json!([
        {
            "name": "status",
            "description": "Probe lean/lake/charon/aeneas/kani toolchains and inspect prove-rs.toml trusted_repo_roots plus host-user coord.toml replay pool limits.",
            "inputSchema": schema_for::<StatusArgs>(),
        },
        {
            "name": "inspect_ir",
            "description": "Out-of-band Rust IR inspection (Pass A clippy/docs/IO, Pass B Charon LLBC + Aeneas dry-run, Pass C -O0 MIR vs -O2 LLVM-IR check provenance). Raw artifacts stay in $TMPDIR and are deleted on return. Refuses untrusted repo_root pre-exec.",
            "inputSchema": schema_for::<InspectIrArgs>(),
        },
        {
            "name": "triage",
            "description": "Evaluate VERIFY_RUBRIC_V2 atomic positive-polarity booleans over a ProofGoalSpec and RustIrReport (extracting IR first when `ir` is omitted). Supports 1 or 2 `zero_output_tokens == true` profiles. Caveats: uncalibrated probabilistic estimates (advisory only, never a proof); inspect `assessments`, `worst_contract_status`, and mandatory vs advisory `obligations`.",
            "inputSchema": schema_for::<TriageArgs>(),
        },
        {
            "name": "check_spec",
            "description": "Run bounded `cargo kani` harnesses in a trusted repo (refuses untrusted repos pre-exec). `status` is `passed`, `failed`, `vacuous` (a harness has no reachable check), `no_harnesses`, `unrecognized_output`, `timed_out` or `kani_not_installed`; with `list_only` it is `listed` or `no_harnesses`. An assumption that removes only some paths is not detected.",
            "inputSchema": schema_for::<CheckSpecArgs>(),
        },
        {
            "name": "replay",
            "description": "Replay manifest@2 and controls in disposable scratch under a shared slot. Returns {profile, receipt}. Review profile.refactor_hint when present. Save the inner proof-receipt@2 and cite receipt.proof_evidence_refs, which is empty with receipt.proof_evidence_withheld unless the claims are proved and every control ran and passed. Refuses untrusted repos pre-exec.",
            "inputSchema": schema_for::<ReplayArgs>(),
        },
        {
            "name": "freshness",
            "description": "Validate a `brain-verify/proof-receipt@2` against live repository files under a trusted repo root.",
            "inputSchema": schema_for::<FreshnessArgs>(),
        },
        {
            "name": "check",
            "description": "Check audited local evidence against inputs and tools. Replay all proofs and controls on a miss. Returns {profile, receipt}. Review profile.refactor_hint even on a hit. Requires run_negatives=true. Set refresh=true to replace prior results.",
            "inputSchema": schema_for::<ReplayArgs>(),
        }
    ])
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tool_result(id: Value, body: Value, is_error: bool) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": body.to_string() }],
            "isError": is_error,
        }
    })
}

async fn handle_status(
    prove_cfg: &ProveRsConfig,
    prove_cfg_path: &Path,
    coord_dir: &Path,
    args: Value,
) -> Result<Value, String> {
    let _: StatusArgs =
        serde_json::from_value(args).map_err(|e| format!("invalid arguments: {e}"))?;
    let data_dir = prove_cfg.data_dir.clone();
    let tc = tokio::task::spawn_blocking(move || toolchain_status(data_dir.as_deref()))
        .await
        .map_err(|e| format!("status task failed: {e}"))?;
    let kani_bin = resolve_user_tool("cargo-kani");
    let kani_present = kani_bin.is_file();
    let coord_cfg = CoordConfig::load(coord_dir).map_err(|e| e.to_string())?;
    Ok(json!({
        "toolchain": tc,
        "kani": {
            "present": kani_present,
            "path": if kani_present { Some(kani_bin.display().to_string()) } else { None },
        },
        "prove_rs_config_path": prove_cfg_path.display().to_string(),
        "trusted_repo_roots": prove_cfg.trusted_repo_roots,
        "coord_dir": coord_dir.display().to_string(),
        "max_concurrent_replays": coord_cfg.max_concurrent_replays,
        "override_max_concurrent_replays": prove_cfg.max_concurrent_replays,
    }))
}

async fn handle_inspect_ir(prove_cfg: &ProveRsConfig, args: Value) -> Result<Value, String> {
    let a: InspectIrArgs =
        serde_json::from_value(args).map_err(|e| format!("invalid arguments: {e}"))?;
    let cfg = prove_cfg.clone();
    let repo_root = PathBuf::from(a.repo_root);
    let symbol = a.symbol;
    let opts = RustIrOptions {
        package: a.package,
        features: a.features,
        run_clippy: a.run_clippy,
        run_pass_c: a.run_pass_c,
        run_kani_list: a.run_kani_list,
        timeout_secs: a.timeout_secs,
        crate_lib_or_bin: a.crate_lib_or_bin,
        source_file_hint: a.source_file_hint.map(PathBuf::from),
    };
    let report = tokio::task::spawn_blocking(move || {
        brain_verify::inspect_rust_ir(&repo_root, &symbol, &opts, &cfg)
    })
    .await
    .map_err(|e| format!("inspect_ir task failed: {e}"))?
    .map_err(|e| e.to_string())?;
    serde_json::to_value(&report).map_err(|e| e.to_string())
}

async fn handle_triage(
    registry: &DecisionRegistry,
    prove_cfg: &ProveRsConfig,
    args: Value,
) -> Result<Value, String> {
    let a: TriageArgs =
        serde_json::from_value(args).map_err(|e| format!("invalid arguments: {e}"))?;
    if a.profile.is_some() && a.profiles.is_some() {
        return Err("triage accepts either 'profile' or 'profiles', not both".into());
    }
    let ir = match a.ir {
        Some(existing) => existing,
        None => {
            let repo_root = a
                .repo_root
                .as_deref()
                .ok_or("triage requires `repo_root` and `symbol` when `ir` is omitted")?;
            let symbol = a
                .symbol
                .ok_or("triage requires `repo_root` and `symbol` when `ir` is omitted")?;
            let cfg = prove_cfg.clone();
            let rr = PathBuf::from(repo_root);
            let opts = RustIrOptions {
                package: a.package,
                features: a.features,
                run_clippy: a.run_clippy,
                run_pass_c: a.run_pass_c,
                run_kani_list: a.run_kani_list,
                timeout_secs: a.timeout_secs,
                crate_lib_or_bin: a.crate_lib_or_bin,
                source_file_hint: a.source_file_hint.map(PathBuf::from),
            };
            tokio::task::spawn_blocking(move || {
                brain_verify::inspect_rust_ir(&rr, &symbol, &opts, &cfg)
            })
            .await
            .map_err(|e| format!("inspect_ir task failed: {e}"))?
            .map_err(|e| e.to_string())?
        }
    };

    let input = TriageInputV2 {
        spec: a.spec,
        ir,
        proof_receipt: a.proof_receipt,
        repo_root: a.repo_root.map(PathBuf::from),
        caller_context_present: a.caller_context_present,
        caller_context: a.caller_context,
        mut_rec_contract: a.mut_rec_contract,
        agent_questions: a.agent_questions,
    };
    let bundle = input.into_bundle(prove_cfg).map_err(|e| e.to_string())?;

    let selected = if let Some(profiles) = a.profiles {
        validate_profile_list(&profiles).map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(profiles.len());
        for p in &profiles {
            out.push(registry.get(Some(p.as_str())).map_err(|e| e.to_string())?);
        }
        out
    } else {
        vec![registry
            .get(a.profile.as_deref())
            .map_err(|e| e.to_string())?]
    };
    let receipt = triage_v2(selected, &bundle)
        .await
        .map_err(|e| e.to_string())?;
    serde_json::to_value(&receipt).map_err(|e| e.to_string())
}

/// What a `cargo kani` run established, read from its printed report.
#[derive(Default)]
struct KaniReport {
    /// Harnesses in the run summaries, or `None` when none was printed.
    harnesses_total: Option<u64>,
    /// Harnesses that printed a verdict.
    verdicts: u64,
    /// Harnesses none of whose checks is reachable under their assumptions.
    vacuous: Vec<String>,
}

/// Whether a summary line such as `0 of 2 failed (1 unreachable)` or
/// `1 of 1 cover properties satisfied` counts a reachable check.
fn counts_a_reachable_check(summary: &str) -> bool {
    let words: Vec<&str> = summary.split_whitespace().collect();
    let total: u64 = words.get(2).and_then(|n| n.parse().ok()).unwrap_or(0);
    let unreachable: u64 = summary
        .split_once('(')
        .filter(|(_, rest)| rest.ends_with("unreachable)"))
        .and_then(|(_, rest)| rest.split_whitespace().next()?.parse().ok())
        .unwrap_or(0);
    total > unreachable
}

fn read_kani_report(stdout: &str) -> KaniReport {
    let mut report = KaniReport::default();
    let mut harness: Option<(&str, bool)> = None;
    for line in stdout.lines() {
        if let Some(rest) = line.strip_prefix("Checking harness ") {
            harness = Some((rest.trim_end_matches("..."), false));
        } else if let Some(summary) = line.strip_prefix(" ** ") {
            if let Some((_, reached)) = &mut harness {
                *reached |= counts_a_reachable_check(summary);
            }
        } else if line.starts_with("VERIFICATION:-") {
            if let Some((name, reached)) = harness.take() {
                report.verdicts += 1;
                if !reached {
                    report.vacuous.push(name.to_string());
                }
            }
        } else if line.starts_with("No proof harnesses ") {
            report.harnesses_total.get_or_insert(0);
        } else if let Some(total) = line
            .strip_prefix("Complete - ")
            .and_then(|rest| rest.strip_suffix(" total."))
            .and_then(|rest| rest.rsplit(' ').next())
            .and_then(|n| n.parse::<u64>().ok())
        {
            *report.harnesses_total.get_or_insert(0) += total;
        }
    }
    report
}

/// `passed` requires a report that accounts for at least one harness, each
/// with a reachable check. A report that cannot be read is never `passed`.
fn kani_status(
    timed_out: bool,
    exit_code: i32,
    truncated: bool,
    report: &KaniReport,
) -> &'static str {
    if timed_out {
        return "timed_out";
    }
    if exit_code != 0 {
        return "failed";
    }
    match report.harnesses_total {
        Some(total) if !truncated && total == report.verdicts => {
            if total == 0 {
                "no_harnesses"
            } else if report.vacuous.is_empty() {
                "passed"
            } else {
                "vacuous"
            }
        }
        _ => "unrecognized_output",
    }
}

async fn handle_check_spec(prove_cfg: &ProveRsConfig, args: Value) -> Result<Value, String> {
    let a: CheckSpecArgs =
        serde_json::from_value(args).map_err(|e| format!("invalid arguments: {e}"))?;
    let cfg = prove_cfg.clone();
    let repo_root = PathBuf::from(&a.repo_root);
    let canon_root = validate_trusted_repo_root(&repo_root, &cfg).map_err(|e| e.to_string())?;
    if let Some(pkg) = &a.package {
        validate_package_name(pkg).map_err(|e| e.to_string())?;
    }
    if let Some(h) = &a.harness {
        validate_rust_symbol(h).map_err(|e| e.to_string())?;
    }
    let cargo_kani = resolve_user_tool("cargo-kani");
    if !cargo_kani.is_file() {
        return Ok(json!({
            "status": "kani_not_installed",
            "note": "cargo-kani is not installed; install Kani (`cargo install --locked kani-verifier && cargo kani setup`) to run bounded CBMC/vacuity checks.",
        }));
    }
    let timeout_secs = a.timeout_secs.unwrap_or(cfg.default_ir_timeout_secs).max(1);
    let canon_root_res = canon_root.clone();
    let cfg_res = cfg.clone();
    let pkg_opt = a.package.clone();
    let resolved = tokio::task::spawn_blocking(move || {
        resolve_contained_cargo_package(
            &canon_root_res,
            &cfg_res,
            pkg_opt.as_deref(),
            None,
            &[],
            timeout_secs,
        )
    })
    .await
    .map_err(|e| format!("check_spec resolve task failed: {e}"))?
    .map_err(|e| e.to_string())?;

    if a.list_only {
        let pkg_dir = resolved.pkg_dir.clone();
        let list_res = tokio::task::spawn_blocking(move || {
            discover_kani_harnesses_checked(&canon_root, &cfg, &pkg_dir, &[], timeout_secs)
        })
        .await
        .map_err(|e| format!("check_spec list task failed: {e}"))?;
        return match list_res {
            Ok(harnesses) => Ok(json!({
                "status": if harnesses.is_empty() { "no_harnesses" } else { "listed" },
                "package": resolved.pkg_name,
                "harnesses": harnesses,
                "note": "Discovered via cargo kani list --format pretty using an isolated scratch CARGO_TARGET_DIR.",
            })),
            Err(e) => Ok(json!({
                "status": "failed",
                "package": resolved.pkg_name,
                "error": e.to_string(),
            })),
        };
    }

    let scratch = tempfile::Builder::new()
        .prefix("braind-kani-")
        .tempdir()
        .map_err(|e| format!("cannot create scratch dir for Kani: {e}"))?;
    let target_dir_str = scratch.path().join("target").display().to_string();
    let mut cmd_args = vec!["kani".to_string()];
    if let Some(h) = &a.harness {
        cmd_args.push("--harness".into());
        cmd_args.push(h.clone());
    }
    if let Some(u) = a.unwind {
        cmd_args.push("--default-unwind".into());
        cmd_args.push(u.to_string());
    }
    let cargo_bin = resolve_user_tool("cargo");
    let pkg_dir = resolved.pkg_dir.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        let _keep_scratch = scratch;
        execute_trusted_repo_tool(
            &canon_root,
            &cfg,
            &cargo_bin,
            &cmd_args,
            &pkg_dir,
            &[("CARGO_TARGET_DIR", &target_dir_str)],
            timeout_secs,
            MAX_TOOL_OUTPUT_BYTES,
            "check_spec",
        )
    })
    .await
    .map_err(|e| format!("check_spec task failed: {e}"))?
    .map_err(|e| e.to_string())?;

    let report = read_kani_report(&outcome.stdout);
    let status = kani_status(
        outcome.timed_out,
        outcome.exit_code,
        outcome.stdout_truncated,
        &report,
    );
    Ok(json!({
        "status": status,
        "harnesses_total": report.harnesses_total,
        "vacuous_harnesses": report.vacuous,
        "exit_code": outcome.exit_code,
        "timed_out": outcome.timed_out,
        "stdout": outcome.stdout,
        "stderr": outcome.stderr,
        "note": "A harness is vacuous when none of its checks is reachable. An assumption that removes only some paths is not detected.",
    }))
}

async fn handle_replay(
    prove_cfg: &ProveRsConfig,
    prove_cfg_path: &Path,
    coord_dir: &Path,
    args: Value,
    check: bool,
) -> Result<Value, String> {
    let a: ReplayArgs =
        serde_json::from_value(args).map_err(|e| format!("invalid arguments: {e}"))?;
    if a.refresh && !a.memoize {
        return Err("refresh requires memoize".into());
    }
    let cfg = prove_cfg.clone();
    let prove_cfg_path_buf = prove_cfg_path.to_path_buf();
    let repo_root = PathBuf::from(&a.repo_root);
    let canon_root = validate_trusted_repo_root(&repo_root, &cfg).map_err(|e| e.to_string())?;
    validate_manifest_arg(&a.manifest_path, &canon_root)?;
    let timeout_secs = cfg
        .resolve_replay_timeout_secs(a.timeout_secs)
        .map_err(|e| e.to_string())?;
    let coord_dir_buf = coord_dir.to_path_buf();
    let manifest_path = PathBuf::from(&a.manifest_path);
    let opts = ReplayOptions {
        run_negatives: a.run_negatives,
        partition_generated: a.partition_generated,
        reuse_proofs: a.reuse_proofs,
        timeout_secs,
        memory_mib: cfg.memory_mib,
        data_dir: cfg.data_dir.clone(),
    };
    let (receipt, profile) = tokio::task::spawn_blocking(move || {
        LocalReplay {
            config: &cfg,
            config_path: &prove_cfg_path_buf,
            coord: &coord_dir_buf,
            jobs: a.jobs,
            memoize: a.memoize,
            refresh: a.refresh,
        }
        .run(&manifest_path, &canon_root, &opts, check)
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("replay task failed: {e}"))??;
    let out = receipt_with_proof_evidence(&receipt, brain_core::standards::format_proof_ref)?;
    Ok(json!({"profile": profile, "receipt": out}))
}

async fn handle_freshness(prove_cfg: &ProveRsConfig, args: Value) -> Result<Value, String> {
    let a: FreshnessArgs =
        serde_json::from_value(args).map_err(|e| format!("invalid arguments: {e}"))?;
    let cfg = prove_cfg.clone();
    let repo_root = PathBuf::from(a.repo_root);
    let canon_root = validate_trusted_repo_root(&repo_root, &cfg).map_err(|e| e.to_string())?;
    let receipt = a.receipt;
    tokio::task::spawn_blocking(move || {
        check_receipt_freshness_on_disk(&receipt, &canon_root)?.with_impact(
            &receipt,
            &canon_root,
            a.symbol.as_deref(),
        )
    })
    .await
    .map_err(|e| format!("freshness task failed: {e}"))?
    .map_err(|e| e.to_string())
}

#[tokio::main]
async fn main() {
    let home = default_home();
    let (prove_cfg, prove_cfg_path) = match ProveRsConfig::load(&home) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("braind-prove-rs: config error: {e}");
            std::process::exit(1);
        }
    };
    let decide_cfg = match load_decide_config(&home) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("braind-prove-rs: decide config error: {e}");
            std::process::exit(1);
        }
    };
    let coord_dir = match resolve_coord_dir(prove_cfg.coord_dir.as_deref()) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("braind-prove-rs: coord error: {e}");
            std::process::exit(1);
        }
    };
    let registry = match DecisionRegistry::from_config(&decide_cfg, Some(&home)) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("braind-prove-rs: registry error: {e}");
            std::process::exit(1);
        }
    };

    let stdin = BufReader::new(tokio::io::stdin());
    let mut lines = stdin.lines();
    let mut stdout = tokio::io::stdout();

    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = rpc_error(Value::Null, -32700, &format!("parse error: {e}"));
                let _ = write_json_line(&mut stdout, &err).await;
                continue;
            }
        };
        let Some(id) = req.get("id").cloned() else {
            // JSON-RPC notifications receive no response.
            continue;
        };
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let resp = match method {
            "initialize" => {
                let ver = req
                    .pointer("/params/protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(PROTOCOL_VERSION);
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": ver,
                        "capabilities": { "tools": {} },
                        "serverInfo": {
                            "name": "braind-prove-rs",
                            "version": env!("CARGO_PKG_VERSION"),
                        },
                        "instructions": MCP_SERVER_INSTRUCTIONS,
                    }
                })
            }
            "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
            "tools/list" => {
                json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools_list() } })
            }
            "tools/call" => {
                let name = req
                    .pointer("/params/name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let args = req
                    .pointer("/params/arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let res = match name {
                    "status" => handle_status(&prove_cfg, &prove_cfg_path, &coord_dir, args).await,
                    "inspect_ir" => handle_inspect_ir(&prove_cfg, args).await,
                    "triage" => handle_triage(&registry, &prove_cfg, args).await,
                    "check_spec" => handle_check_spec(&prove_cfg, args).await,
                    "replay" | "check" => {
                        handle_replay(
                            &prove_cfg,
                            &prove_cfg_path,
                            &coord_dir,
                            args,
                            name == "check",
                        )
                        .await
                    }
                    "freshness" => handle_freshness(&prove_cfg, args).await,
                    other => Err(format!("unknown tool {other:?}")),
                };
                match res {
                    Ok(body) => tool_result(id, body, false),
                    Err(e) => tool_result(id, json!({ "error": e }), true),
                }
            }
            other => rpc_error(id, -32601, &format!("unknown method {other:?}")),
        };
        if write_json_line(&mut stdout, &resp).await.is_err() {
            break;
        }
    }
}

async fn write_json_line(stdout: &mut tokio::io::Stdout, value: &Value) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    line.push(b'\n');
    stdout.write_all(&line).await?;
    stdout.flush().await
}

#[cfg(test)]
mod tests {
    use super::{kani_status, read_kani_report};

    const PASSING: &str = "\
Checking harness proofs::holds...
SUMMARY:
 ** 0 of 1 failed
VERIFICATION:- SUCCESSFUL

Manual Harness Summary:
Complete - 1 successfully verified harnesses, 0 failures, 1 total.
";

    #[test]
    fn a_terse_report_is_judged_by_its_check_counts() {
        let read = |summary: &str| {
            let stdout = format!(
                "Checking harness p::h...\n\nVERIFICATION RESULT:\n{summary}\n\n\
                 VERIFICATION:- SUCCESSFUL\nComplete - 1 successfully verified harnesses, \
                 0 failures, 1 total.\n"
            );
            kani_status(false, 0, false, &read_kani_report(&stdout))
        };
        assert_eq!(read(" ** 0 of 1 failed"), "passed");
        assert_eq!(read(" ** 0 of 2 failed (1 unreachable)"), "passed");
        assert_eq!(read(" ** 0 of 1 failed (1 unreachable)"), "vacuous");
        assert_eq!(read(" ** 0 of 0 failed"), "vacuous");
        assert_eq!(
            read(" ** 0 of 0 failed\n\n ** 1 of 1 cover properties satisfied"),
            "passed"
        );
        assert_eq!(
            read(" ** 0 of 0 failed\n\n ** 0 of 1 cover properties satisfied (1 unreachable)"),
            "vacuous"
        );
    }

    #[test]
    fn a_report_that_cannot_be_read_is_never_passed() {
        let read =
            |stdout: &str, truncated| kani_status(false, 0, truncated, &read_kani_report(stdout));
        assert_eq!(read(PASSING, false), "passed");
        assert_eq!(read(PASSING, true), "unrecognized_output");
        assert_eq!(read("", false), "unrecognized_output");
        // A summary counting more harnesses than printed a verdict.
        let short = PASSING.replace("1 total.", "2 total.");
        assert_eq!(read(&short, false), "unrecognized_output");
    }
}
