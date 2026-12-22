//! `verify` — verification toolchain inspection, rubric triage, disposable
//! Charon/Aeneas/Lean manifest replay, and receipt freshness checks
//! (`brain-verify`).
//!
//! `status`, `replay`, and `freshness` inspect local paths/toolchains and
//! refuse loudly when `[grpc] allow_remote = true`. `triage` and `replay`
//! optionally catalogue their receipts into a brain's `verifications`
//! collection (auto-declaring it with a generated view descriptor when absent).

use std::path::{Path, PathBuf};

use brain_store::{CollectionSchema, FieldKind, FieldSpec};
use brain_verify::{ReplayOptions, VerificationBundle, VerificationReceipt};

use super::*;

pub(super) const VERIFICATIONS_COLLECTION: &str = "verifications";
const VERIFICATIONS_DESCRIPTION: &str =
    "Catalogued verification triage and formal proof replay receipts.";
const KEY_MAX_BYTES: usize = 200;
const PROOF_SHA_PREFIX_LEN: usize = 12;

pub(super) fn tools() -> Vec<Tool> {
    vec![tool!(
        "verify",
        "Lean 4 / Aeneas verification ops: `status` -> `triage` -> `replay` -> `freshness`. `triage` runs probabilistic `VERIFY_RUBRIC_V1` routing (advisory only, never a proof; missing evidence or low confidence escalates, while divergent non-escalating routes select the stronger route in `consensus_action` — inspect `unanimous_action` and optional `pair_consensus` for disagreement and review manually; live calls need an API key or local `openai_compat` model, `\"fixture\"` is offline test data only). `replay` executes `verify.toml` + negative-control mutants in a disposable scratch dir (commit `verify.toml`, `lean-toolchain`, handwritten `.lean`, `index.json`, and mutants; never `.llbc`/Aeneas `.lean`/`.olean`) and returns `proof_evidence_refs` for `learn`/`relearn` (`type: \"proof\"`). `freshness` checks proof receipts only (not triage receipts). Proofs cover only stated Lean theorems/extracted kernels under standard axioms — check `index.json`, opaque calls, I/O, and quantization separately. `status`, `replay`, and `freshness` are local-only and refuse when `[grpc] allow_remote = true`.",
        VerifyArgs,
        verify
    )]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum VerifyOp {
    /// Inspect local pinned Lean 4 / Lake / Charon / Aeneas toolchain status (local-only).
    Status,
    /// Classify a VerificationBundle with VERIFY_RUBRIC_V1 and the triage kernel (advisory routing only, never a proof; escalates on missing evidence/low confidence, picks stronger route on divergent non-escalating routes — check `unanimous_action` / `pair_consensus`).
    Triage,
    /// Replay a verify.toml manifest and negative-control mutants inside a disposable scratch directory (local-only); returns `proof_evidence_refs` for `learn`/`relearn` (`type: "proof"`).
    Replay,
    /// Verify a proof VerificationReceipt (never a triage receipt) against live files under repo_root (local-only).
    Freshness,
}

impl VerifyOp {
    fn as_str(self) -> &'static str {
        match self {
            VerifyOp::Status => "status",
            VerifyOp::Triage => "triage",
            VerifyOp::Replay => "replay",
            VerifyOp::Freshness => "freshness",
        }
    }
}

/// Shared strict operation classifier for `verify`: enforces the published
/// JSON Schema contract (JSON object with string-valued `op`) across
/// pre-receipt policy checks, mutation detection, and handler dispatch.
fn classify_verify_op(args: &Value) -> std::result::Result<VerifyOp, String> {
    let obj = args
        .as_object()
        .ok_or_else(|| "invalid arguments: verify expects a JSON object".to_string())?;
    let op = match obj.get("op") {
        Some(Value::String(s)) => s.as_str(),
        Some(_) => {
            return Err(
                "invalid arguments: verify 'op' must be a string (status | triage | replay | freshness)"
                    .into(),
            );
        }
        None => {
            return Err("invalid arguments: verify requires string field 'op'".into());
        }
    };
    match op {
        "status" => Ok(VerifyOp::Status),
        "triage" => Ok(VerifyOp::Triage),
        "replay" => Ok(VerifyOp::Replay),
        "freshness" => Ok(VerifyOp::Freshness),
        other => Err(format!(
            "invalid arguments: unknown verify 'op' {other:?} (expected status | triage | replay | freshness)"
        )),
    }
}

pub(super) fn is_mutating(args: &Value) -> bool {
    matches!(
        classify_verify_op(args),
        Ok(VerifyOp::Triage | VerifyOp::Replay)
    ) && args
        .as_object()
        .and_then(|obj| obj.get("brain"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct VerifyArgs {
    /// Operation: `status` -> `triage` -> `replay` -> `freshness`.
    op: VerifyOp,
    /// triage: typed `VerificationBundle` to classify with `VERIFY_RUBRIC_V1` (advisory routing only, never a proof).
    #[serde(default)]
    bundle: Option<VerificationBundle>,
    /// triage: single decision provider profile (default: `[decide] default`; exclusive with `profiles`). Live profiles need an API key or local `openai_compat` model; `"fixture"` is offline test data only.
    #[serde(default)]
    profile: Option<String>,
    /// triage: multiple decision provider profiles evaluated concurrently (e.g. `["gemini", "openai"]`; exclusive with `profile`). Escalations dominate `consensus_action`; divergent non-escalating routes pick the stronger route, so inspect `unanimous_action` and optional `pair_consensus` for disagreement.
    #[serde(default)]
    profiles: Option<Vec<String>>,
    /// replay / freshness: repository root directory (local-only; refused when `[grpc] allow_remote = true`).
    #[serde(default)]
    repo_root: Option<String>,
    /// replay: `verify.toml` path (relative to `repo_root` or contained absolute path). Commit `verify.toml`, `lean-toolchain`, handwritten `.lean`, `index.json`, and negative controls; never `.llbc`, Aeneas `.lean`, or `.olean`.
    #[serde(default)]
    manifest: Option<String>,
    /// replay: run negative-control mutants to confirm proofs actually reject defective mutations (default `true`).
    #[serde(default)]
    run_negatives: Option<bool>,
    /// replay: per-step wall-clock timeout in seconds (`1..=[verify] replay_timeout_secs`).
    #[serde(default)]
    timeout_secs: Option<u64>,
    /// freshness: inline proof `VerificationReceipt` from `replay` (exclusive with `brain` + `key`; triage receipts are rejected).
    #[serde(default)]
    receipt: Option<VerificationReceipt>,
    /// triage / replay: opt-in brain to catalogue receipt in `verifications`; freshness: lookup brain for a catalogued proof receipt.
    #[serde(default)]
    brain: Option<String>,
    /// triage / replay: optional document key override; freshness: catalogued proof receipt key (triage receipts refuse).
    #[serde(default)]
    key: Option<String>,
}

fn verifications_schema() -> CollectionSchema {
    CollectionSchema {
        fields: vec![
            FieldSpec {
                name: "kind".into(),
                kind: FieldKind::String,
                required: true,
                indexed: true,
                project: true,
            },
            FieldSpec {
                name: "subject_or_manifest".into(),
                kind: FieldKind::String,
                required: true,
                indexed: false,
                project: true,
            },
            FieldSpec {
                name: "verdict_or_action".into(),
                kind: FieldKind::String,
                required: true,
                indexed: true,
                project: true,
            },
            FieldSpec {
                name: "obligation_or_request_digest".into(),
                kind: FieldKind::String,
                required: true,
                indexed: true,
                project: false,
            },
            FieldSpec {
                name: "receipt_sha256".into(),
                kind: FieldKind::String,
                required: false,
                indexed: true,
                project: false,
            },
            FieldSpec {
                name: "receipt_json".into(),
                kind: FieldKind::Text,
                required: true,
                indexed: false,
                project: false,
            },
        ],
    }
}

/// Format and validate `<manifest_path>#<theorem>@<receipt_sha256[..12]>`
/// evidence refs via `brain_core::standards::format_proof_ref`.
pub fn proof_evidence_refs(receipt: &VerificationReceipt) -> std::result::Result<Vec<String>, String> {
    let sha_len = receipt.receipt_sha256.len().min(PROOF_SHA_PREFIX_LEN);
    let sha_prefix = &receipt.receipt_sha256[..sha_len];
    receipt
        .claims
        .iter()
        .map(|c| brain_core::standards::format_proof_ref(&receipt.manifest_path, &c.theorem, sha_prefix))
        .collect()
}

fn validate_rel_manifest_grammar(rel: &str) -> std::result::Result<(), String> {
    brain_core::standards::format_proof_ref(rel, "Probe", "000000")
        .map(|_| ())
        .map_err(|e| {
            format!("manifest relative path {rel:?} violates reserved proof-reference grammar: {e}")
        })
}

/// Reject manifest arguments upfront whose repo-relative receipt spelling
/// cannot produce valid `EvidenceType::Proof` references (must end in `.toml`
/// with a non-empty stem, and the relative path inside `repo_root` must obey
/// the shared `brain_core::standards::format_proof_ref` manifest grammar).
pub fn validate_manifest_arg(manifest: &str, repo_root: &Path) -> std::result::Result<(), String> {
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
    if !mp.is_absolute() {
        return validate_rel_manifest_grammar(manifest);
    }
    let rel_opt = match (std::fs::canonicalize(repo_root), std::fs::canonicalize(mp)) {
        (Ok(root), Ok(abs_m)) => match abs_m.strip_prefix(&root) {
            Ok(rel) => Some(rel.to_path_buf()),
            Err(_) => return Ok(()), // let engine emit PathViolation containment error
        },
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
        return validate_rel_manifest_grammar(rel_str);
    }
    Ok(())
}

/// Strictly decode `VerifyArgs`, enforcing the published JSON Schema shape
/// (JSON object with string-valued `op`) rather than accepting serde sequence
/// or integer-enum representations.
fn decode_verify_args(args: Value) -> Result<VerifyArgs> {
    classify_verify_op(&args).map_err(refuse)?;
    parse_args(args)
}

/// Enforce the local-only policy for `verify` before durable gRPC receipt
/// lookup so configuration changes between local and remote mode cannot
/// replay stale successes or stale refusals.
pub(super) fn check_remote_policy(state: &AppState, args: &Value) -> Option<String> {
    if !state.config.grpc.allow_remote {
        return None;
    }
    match classify_verify_op(args) {
        Ok(op @ (VerifyOp::Status | VerifyOp::Replay | VerifyOp::Freshness)) => Some(format!(
            "verify {} is local-only and refused when [grpc] allow_remote = true",
            op.as_str()
        )),
        Ok(VerifyOp::Triage) | Err(_) => None,
    }
}

fn sanitize_key_component(raw: &str) -> String {
    raw.replace('/', "__")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect()
}

fn default_triage_key(bundle_digest: &str) -> String {
    let len = bundle_digest.len().min(PROOF_SHA_PREFIX_LEN);
    format!("triage-{}", &bundle_digest[..len])
}

fn default_triage_compare_key(bundle_digest: &str, profile_order: &[String]) -> String {
    use sha2::{Digest as _, Sha256};
    let mut h = Sha256::new();
    for p in profile_order {
        h.update((p.len() as u64).to_le_bytes());
        h.update(p.as_bytes());
    }
    let digest = h.finalize();
    let mut p_sha8 = String::with_capacity(8);
    for byte in &digest[..4] {
        use std::fmt::Write as _;
        let _ = write!(&mut p_sha8, "{byte:02x}");
    }
    let len = bundle_digest.len().min(PROOF_SHA_PREFIX_LEN);
    format!("triage-compare-{}-{p_sha8}", &bundle_digest[..len])
}

fn default_replay_key(manifest_path: &str, receipt_sha256: &str) -> String {
    let sha_len = receipt_sha256.len().min(PROOF_SHA_PREFIX_LEN);
    let sha_prefix = &receipt_sha256[..sha_len];
    let prefix = "replay-";
    let suffix = format!("-{sha_prefix}");
    let max_mid = KEY_MAX_BYTES.saturating_sub(prefix.len() + suffix.len());
    let mut mid = sanitize_key_component(manifest_path);
    if mid.len() > max_mid {
        mid.truncate(max_mid);
    }
    if mid.is_empty() {
        format!("replay-{sha_prefix}")
    } else {
        format!("{prefix}{mid}{suffix}")
    }
}

fn refuse_if_remote(state: &AppState, op: &str) -> Result<()> {
    match check_remote_policy(state, &json!({ "op": op })) {
        Some(reason) => Err(refuse(reason)),
        None => Ok(()),
    }
}

fn need_non_empty(value: Option<String>, what: &str, op: &str) -> Result<String> {
    match value {
        Some(v) if !v.trim().is_empty() => Ok(v),
        Some(_) => Err(refuse(format!("verify {op} requires non-empty {what}"))),
        None => Err(refuse(format!("verify {op} requires {what}"))),
    }
}

async fn validate_catalogue_target(
    state: &AppState,
    brain_name: &str,
    explicit_key: Option<&str>,
) -> Result<(BrainName, Arc<OpenBrain>)> {
    if brain_name.trim().is_empty() {
        return Err(refuse("verify brain must not be empty"));
    }
    if let Some(key) = explicit_key {
        if !brain_store::collections::valid_key(key) {
            return Err(refuse(format!(
                "invalid verify key {key:?}: must be 1..=200 bytes, no whitespace, none of : # /, no control chars"
            )));
        }
    }
    let name = parse_name(state, brain_name)?;
    let brain = state.brain(&name).await?;
    Ok((name, brain))
}

async fn catalogue_receipt(
    state: &AppState,
    name: &BrainName,
    brain: &Arc<OpenBrain>,
    key: String,
    body: Value,
) -> Result<(String, &'static str)> {
    if !brain_store::collections::valid_key(&key) {
        return Err(refuse(format!(
            "invalid verify key {key:?}: must be 1..=200 bytes, no whitespace, none of : # /, no control chars"
        )));
    }
    let _guard = brain.write_lock().await;
    reconcile_if_dirty(state, brain).await;
    let collections = brain.partition.collections();
    if collections.schema(VERIFICATIONS_COLLECTION)?.is_none() {
        let schema = verifications_schema();
        collections.declare(VERIFICATIONS_COLLECTION, &schema, VERIFICATIONS_DESCRIPTION)?;
        let _desc = super::descriptors::describe_collection(
            state,
            brain,
            VERIFICATIONS_COLLECTION,
            &schema,
            VERIFICATIONS_DESCRIPTION,
        )
        .await;
    }
    let doc = collections.put(VERIFICATIONS_COLLECTION, &key, body)?;
    let (schema, _) = collections
        .schema(VERIFICATIONS_COLLECTION)?
        .ok_or_else(|| refuse(format!("collection {VERIFICATIONS_COLLECTION:?} vanished")))?;
    let text = schema.projection_text(&doc.body);
    let row_ref = format!("{VERIFICATIONS_COLLECTION}:{key}");
    let projection = project_deferred(state, brain, &row_ref, text.as_deref()).await;
    Ok((
        Pointer::row(name.clone(), VERIFICATIONS_COLLECTION, key).to_string(),
        projection,
    ))
}

async fn load_catalogued_receipt(
    state: &AppState,
    brain_name: &str,
    key: &str,
) -> Result<VerificationReceipt> {
    if brain_name.trim().is_empty() || key.trim().is_empty() {
        return Err(refuse(
            "verify freshness requires non-empty brain and key",
        ));
    }
    let name = parse_name(state, brain_name)?;
    let brain = state.brain(&name).await?;
    let collections = brain.partition.collections();
    if collections.schema(VERIFICATIONS_COLLECTION)?.is_none() {
        return Err(StoreError::UnknownCollection(VERIFICATIONS_COLLECTION.to_string()).into());
    }
    let doc = collections
        .get(VERIFICATIONS_COLLECTION, key)?
        .ok_or_else(|| {
            refuse(format!(
                "no document {VERIFICATIONS_COLLECTION}:{key} in {name}"
            ))
        })?;
    if matches!(
        doc.body.get("kind").and_then(Value::as_str),
        Some("triage" | "triage_compare")
    ) {
        return Err(refuse(format!(
            "{VERIFICATIONS_COLLECTION}:{key} in {name} is a triage receipt, not a proof receipt"
        )));
    }
    let raw = doc
        .body
        .get("receipt_json")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            refuse(format!(
                "{VERIFICATIONS_COLLECTION}:{key} in {name} is missing receipt_json"
            ))
        })?;
    serde_json::from_str::<VerificationReceipt>(raw).map_err(|e| {
        refuse(format!(
            "{VERIFICATIONS_COLLECTION}:{key} in {name} has invalid VerificationReceipt JSON: {e}"
        ))
    })
}

pub async fn verify(state: &AppState, _session_id: &str, args: Value) -> Result<Value> {
    let a: VerifyArgs = decode_verify_args(args)?;
    match a.op {
        VerifyOp::Status => {
            refuse_if_remote(state, "status")?;
            let data_dir = state.config.verify.data_dir.clone();
            let status =
                tokio::task::spawn_blocking(move || brain_verify::toolchain_status(data_dir.as_deref()))
                    .await
                    .map_err(|e| refuse(format!("verify status task failed: {e}")))?;
            serde_json::to_value(&status).map_err(|e| refuse(e.to_string()))
        }
        VerifyOp::Triage => {
            if a.profile.is_some() && a.profiles.is_some() {
                return Err(refuse(
                    "verify triage accepts either 'profile' or 'profiles', not both",
                ));
            }
            let bundle = a
                .bundle
                .ok_or_else(|| refuse("verify triage requires bundle"))?;
            let target = match a.brain.as_deref() {
                Some(b) => Some(validate_catalogue_target(state, b, a.key.as_deref()).await?),
                None => None,
            };
            if let Some(profiles) = a.profiles {
                brain_decide::validate_profile_list(&profiles)
                    .map_err(|e| refuse(e.to_string()))?;
                let mut selected = Vec::with_capacity(profiles.len());
                for p in &profiles {
                    selected.push(
                        state
                            .decide
                            .get(Some(p.as_str()))
                            .map_err(|e| refuse(e.to_string()))?,
                    );
                }
                let multi = brain_verify::triage_many(selected, &bundle)
                    .await
                    .map_err(|e| refuse(e.to_string()))?;
                let mut out = serde_json::to_value(&multi).map_err(|e| refuse(e.to_string()))?;
                if let Some((name, brain)) = target {
                    let key = a
                        .key
                        .unwrap_or_else(|| {
                            default_triage_compare_key(&multi.bundle_digest, &multi.profile_order)
                        });
                    let action_str = serde_json::to_value(multi.consensus_action)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_default();
                    let receipt_json =
                        serde_json::to_string(&multi).map_err(|e| refuse(e.to_string()))?;
                    let body = json!({
                        "kind": "triage_compare",
                        "subject_or_manifest": bundle.question,
                        "verdict_or_action": action_str,
                        "obligation_or_request_digest": multi.bundle_digest,
                        "receipt_json": receipt_json,
                    });
                    match catalogue_receipt(state, &name, &brain, key, body).await {
                        Ok((catalogued_ref, projection)) => {
                            out["catalogued"] = json!(true);
                            out["catalogued_ref"] = json!(catalogued_ref);
                            out["projection"] = json!(projection);
                        }
                        Err(e) => {
                            out["catalogued"] = json!(false);
                            out["catalogue_error"] = json!(e.to_string());
                        }
                    }
                }
                return Ok(out);
            }
            let provider = state
                .decide
                .get(a.profile.as_deref())
                .map_err(|e| refuse(e.to_string()))?;
            let receipt = brain_verify::triage(provider.as_ref(), &bundle)
                .await
                .map_err(|e| refuse(e.to_string()))?;
            let mut out = serde_json::to_value(&receipt).map_err(|e| refuse(e.to_string()))?;
            if let Some((name, brain)) = target {
                let key = a
                    .key
                    .unwrap_or_else(|| default_triage_key(&receipt.bundle_digest));
                let action_str = serde_json::to_value(receipt.action)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default();
                let receipt_json =
                    serde_json::to_string(&receipt).map_err(|e| refuse(e.to_string()))?;
                let body = json!({
                    "kind": "triage",
                    "subject_or_manifest": bundle.question,
                    "verdict_or_action": action_str,
                    "obligation_or_request_digest": receipt.bundle_digest,
                    "receipt_json": receipt_json,
                });
                match catalogue_receipt(state, &name, &brain, key, body).await {
                    Ok((catalogued_ref, projection)) => {
                        out["catalogued"] = json!(true);
                        out["catalogued_ref"] = json!(catalogued_ref);
                        out["projection"] = json!(projection);
                    }
                    Err(e) => {
                        out["catalogued"] = json!(false);
                        out["catalogue_error"] = json!(e.to_string());
                    }
                }
            }
            Ok(out)
        }
        VerifyOp::Replay => {
            refuse_if_remote(state, "replay")?;
            let repo_root = need_non_empty(a.repo_root, "repo_root", "replay")?;
            let manifest = need_non_empty(a.manifest, "manifest", "replay")?;
            validate_manifest_arg(&manifest, Path::new(&repo_root)).map_err(refuse)?;
            let timeout_secs = state
                .config
                .verify
                .resolve_timeout_secs(a.timeout_secs)
                .map_err(refuse)?;
            let target = match a.brain.as_deref() {
                Some(b) => Some(validate_catalogue_target(state, b, a.key.as_deref()).await?),
                None => None,
            };
            let manifest_path = PathBuf::from(&manifest);
            let opts = ReplayOptions {
                run_negatives: a.run_negatives.unwrap_or(true),
                timeout_secs,
                memory_mib: state.config.verify.memory_mib,
                data_dir: state.config.verify.data_dir.clone(),
            };
            let permit = state
                .verify_permits
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| refuse("verify concurrency semaphore closed"))?;
            let root_path = PathBuf::from(&repo_root);
            let receipt = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                brain_verify::replay_manifest(&manifest_path, &root_path, &opts)
            })
            .await
            .map_err(|e| refuse(format!("verify replay task failed: {e}")))?
            .map_err(|e| refuse(e.to_string()))?;

            let refs = proof_evidence_refs(&receipt).map_err(refuse)?;
            let mut out = serde_json::to_value(&receipt).map_err(|e| refuse(e.to_string()))?;
            out["proof_evidence_refs"] = json!(refs);
            if let Some((name, brain)) = target {
                let key = a
                    .key
                    .unwrap_or_else(|| default_replay_key(&receipt.manifest_path, &receipt.receipt_sha256));
                let receipt_json =
                    serde_json::to_string(&receipt).map_err(|e| refuse(e.to_string()))?;
                let body = json!({
                    "kind": "proof",
                    "subject_or_manifest": receipt.manifest_path,
                    "verdict_or_action": receipt.verdict,
                    "obligation_or_request_digest": receipt.obligation_digest,
                    "receipt_sha256": receipt.receipt_sha256,
                    "receipt_json": receipt_json,
                });
                match catalogue_receipt(state, &name, &brain, key, body).await {
                    Ok((catalogued_ref, projection)) => {
                        out["catalogued"] = json!(true);
                        out["catalogued_ref"] = json!(catalogued_ref);
                        out["projection"] = json!(projection);
                    }
                    Err(e) => {
                        out["catalogued"] = json!(false);
                        out["catalogue_error"] = json!(e.to_string());
                    }
                }
            }
            Ok(out)
        }
        VerifyOp::Freshness => {
            refuse_if_remote(state, "freshness")?;
            let repo_root = need_non_empty(a.repo_root, "repo_root", "freshness")?;
            let receipt = match (a.receipt, a.brain, a.key) {
                (Some(r), None, None) => r,
                (None, Some(b), Some(k)) => load_catalogued_receipt(state, &b, &k).await?,
                (Some(_), Some(_), _) | (Some(_), _, Some(_)) => {
                    return Err(refuse(
                        "verify freshness accepts either inline receipt or (brain, key), not both",
                    ));
                }
                _ => {
                    return Err(refuse(
                        "verify freshness requires either receipt or both brain and key",
                    ));
                }
            };
            let root_path = PathBuf::from(&repo_root);
            let report = tokio::task::spawn_blocking(move || {
                brain_verify::check_receipt_freshness_on_disk(&receipt, &root_path)
            })
            .await
            .map_err(|e| refuse(format!("verify freshness task failed: {e}")))?
            .map_err(|e| refuse(e.to_string()))?;
            serde_json::to_value(&report).map_err(|e| refuse(e.to_string()))
        }
    }
}
