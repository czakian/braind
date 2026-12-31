//! token-audit: the M0 measurement harness (IMPROVEMENT-MILESTONES §4, M0).
//!
//! Measurement only — zero runtime behaviour change. Every number here is
//! measured against the real thing, not `est_tokens`:
//!
//! * `schema` — serialises `braind::tools::schemas()` (the real registry)
//!   and counts tokens per tool and in total with two real tokenizers:
//!   the bge-m3 XLM-R tokenizer (pinned revision, the one candle loads)
//!   and GPT-2 BPE as an independent cross-check. The spread between the
//!   two is reported, never averaged away.
//! * `tokenizer-error` — `est_tokens` (chars/4) vs real tokens over the
//!   frozen sample set in `fixtures/tokenizer-samples.json` (prose /
//!   Rust code / JSON view echo / CJK / URLs): mean, p95 and worst
//!   real/est ratio per class. This table is what M1 designs against.
//! * `envelope-cost` — drives the real daemon over the routing fixture
//!   and decomposes each `think` page's charged cost into excerpt, view
//!   query+result echo, leads, and repeated pointer fields.
//! * `perf` — seeded synthetic corpora at 1k/10k/50k chunks in a tempdir
//!   (generated on demand, never committed): `think` p50/p95/p99,
//!   MaxSim time share, bytes/chunk (dense vs ColBERT), peak RSS.
//!   HashEmbedder (dim=64) for determinism; see M0-EVIDENCE.md for the
//!   recorded candle status.
//!
//! Tokenizer files are fetched with hf-hub (tokenizer.json only, no
//! weights) into the standard HF cache, or taken from
//! `TOKEN_AUDIT_PRIMARY` / `TOKEN_AUDIT_SECONDARY` file paths when set.
//! Counts use `add_special_tokens=false`: content tokens only, no
//! BOS/EOS. Every output records the tokenizer file SHA-256 so a second
//! runner can prove it counted with the identical tokenizer.
//!
//! Usage (from the workspace root):
//!   cargo run -q -p brain-evals --bin token-audit -- schema [--out PATH]
//!   cargo run -q -p brain-evals --bin token-audit -- tokenizer-error [--out PATH]
//!   cargo run -q -p brain-evals --bin token-audit -- envelope-cost [--out PATH]
//!   cargo run -q -p brain-evals --bin token-audit -- perf [--sizes 1000,10000,50000] [--out PATH]
//!   cargo run -q -p brain-evals --bin token-audit -- scale [--sizes 10000,50000] [--out PATH]   (M8: IVF/ANN agreement, compression spike)
//!   cargo run -q -p brain-evals --bin token-audit -- all [--out-dir DIR]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use brain_core::chunk::est_tokens;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokenizers::Tokenizer;

// Pinned exactly as the candle encoders pin them
// (crates/brain-embed/src/candle_embed.rs:29-33).
const BGE_M3_REPO: &str = "BAAI/bge-m3";
const BGE_M3_REVISION: &str = "5617a9f61b028005a4858fdac845db406aefb181";
const SECONDARY_REPO: &str = "openai-community/gpt2";
const SECONDARY_REVISION: &str = "main";
/// The research report's extrapolated schema band (M0 research basis).
const SCHEMA_BAND: (usize, usize) = (6_600, 16_800);

type BoxErr = Box<dyn std::error::Error>;

fn main() -> Result<(), BoxErr> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async_main())
}

async fn async_main() -> Result<(), BoxErr> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("schema");
    let opt = |name: &str| -> Option<String> {
        args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
    };
    let root = find_root();
    match cmd {
        "schema" | "tokenizer-error" | "envelope-cost" => {
            let pair = TokenizerPair::load()?;
            let out = match cmd {
                // M2: --style inline|ref picks the rendering (default:
                // inline, the served default); --milestone labels it.
                "schema" => {
                    let style = match opt("--style").as_deref() {
                        Some("ref") => braind::tools::SchemaStyle::Ref,
                        _ => braind::tools::SchemaStyle::Inline,
                    };
                    let mut v = schema_audit(&braind::tools::schemas_with_style(style), &pair);
                    v["milestone"] = json!(opt("--milestone").unwrap_or_else(|| "M0".into()));
                    v["schema_style"] = json!(match style {
                        braind::tools::SchemaStyle::Ref => "ref",
                        braind::tools::SchemaStyle::Inline => "inline",
                    });
                    v
                }
                "tokenizer-error" => {
                    let samples = load_samples(&root)?;
                    tokenizer_error(&samples, &pair)
                }
                _ => envelope_cost(&root).await?,
            };
            emit(&out, opt("--out").as_deref())?;
        }
        "scale" => {
            let sizes = opt("--sizes")
                .unwrap_or_else(|| "10000,50000".into())
                .split(',')
                .map(|s| s.trim().parse::<usize>())
                .collect::<Result<Vec<_>, _>>()?;
            let out = scale(&sizes).await?;
            emit(&out, opt("--out").as_deref())?;
        }
        "perf" => {
            let candle = args.iter().any(|a| a == "--candle");
            let sizes = opt("--sizes")
                .unwrap_or_else(|| {
                    if candle {
                        "200".into()
                    } else {
                        "1000,10000,50000".into()
                    }
                })
                .split(',')
                .map(|s| s.trim().parse::<usize>())
                .collect::<Result<Vec<_>, _>>()?;
            let out = perf(&sizes, candle).await?;
            emit(&out, opt("--out").as_deref())?;
        }
        "all" => {
            let dir = opt("--out-dir")
                .map(PathBuf::from)
                .unwrap_or_else(|| root.join("evals/results"));
            std::fs::create_dir_all(&dir)?;
            let pair = TokenizerPair::load()?;
            let schema = schema_audit(&braind::tools::schemas(), &pair);
            emit(
                &schema,
                Some(&dir.join("schema-tokens.json").to_string_lossy()),
            )?;
            let samples = load_samples(&root)?;
            let terr = tokenizer_error(&samples, &pair);
            emit(
                &terr,
                Some(&dir.join("tokenizer-error.json").to_string_lossy()),
            )?;
            let env = envelope_cost(&root).await?;
            emit(
                &env,
                Some(&dir.join("envelope-cost.json").to_string_lossy()),
            )?;
            eprintln!("token-audit: wrote baselines to {}", dir.display());
        }
        other => {
            eprintln!("token-audit: unknown subcommand {other:?} (schema|tokenizer-error|envelope-cost|perf|all)");
            std::process::exit(2);
        }
    }
    Ok(())
}

/// Walk up from cwd to the workspace root (contains skills/ and evals/).
fn find_root() -> PathBuf {
    let mut dir = std::env::current_dir().expect("cwd");
    loop {
        if dir.join("skills").is_dir() && dir.join("evals").is_dir() {
            return dir;
        }
        if !dir.pop() {
            break;
        }
    }
    std::env::current_dir().expect("cwd")
}

/// Recursively rebuild a JSON value with object keys in sorted order, so
/// audit output is byte-identical across runs and machines.
fn sorted(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            for k in keys {
                out.insert(k.clone(), sorted(&m[k]));
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

fn emit(v: &Value, out: Option<&str>) -> Result<(), BoxErr> {
    let text = serde_json::to_string_pretty(&sorted(v))? + "\n";
    match out {
        Some(path) => {
            std::fs::write(path, &text)?;
            eprintln!("token-audit: wrote {path}");
        }
        None => print!("{text}"),
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

// ── tokenizers ──────────────────────────────────────────────────────────

struct TokenizerPair {
    primary: Tokenizer,
    secondary: Tokenizer,
    primary_desc: Value,
    secondary_desc: Value,
}

impl TokenizerPair {
    fn load() -> Result<Self, BoxErr> {
        let (primary, primary_desc) = load_tokenizer(
            "TOKEN_AUDIT_PRIMARY",
            BGE_M3_REPO,
            BGE_M3_REVISION,
            "bge-m3 XLM-R (primary)",
        )?;
        let (secondary, secondary_desc) = load_tokenizer(
            "TOKEN_AUDIT_SECONDARY",
            SECONDARY_REPO,
            SECONDARY_REVISION,
            "GPT-2 BPE (cross-check)",
        )?;
        Ok(Self {
            primary,
            secondary,
            primary_desc,
            secondary_desc,
        })
    }

    fn primary_count(&self, text: &str) -> usize {
        count(&self.primary, text)
    }
    fn secondary_count(&self, text: &str) -> usize {
        count(&self.secondary, text)
    }
    fn describe(&self) -> Value {
        json!({
            "primary": self.primary_desc,
            "secondary": self.secondary_desc,
            "add_special_tokens": false,
        })
    }
}

/// Fetch tokenizer.json (only) via hf-hub, or use the env-named file.
fn load_tokenizer(
    env_var: &str,
    repo: &str,
    revision: &str,
    label: &str,
) -> Result<(Tokenizer, Value), BoxErr> {
    let path = match std::env::var(env_var) {
        Ok(p) => PathBuf::from(p),
        Err(_) => {
            let api = hf_hub::api::sync::ApiBuilder::new()
                .build()
                .map_err(|e| format!("token-audit: hf-hub build for {label}: {e}"))?;
            api.repo(hf_hub::Repo::with_revision(
                repo.to_string(),
                hf_hub::RepoType::Model,
                revision.to_string(),
            ))
            .get("tokenizer.json")
            .map_err(|e| {
                format!("token-audit: cannot fetch {repo} tokenizer.json@{revision}: {e}")
            })?
        }
    };
    let bytes = std::fs::read(&path)?;
    let tok = Tokenizer::from_file(&path)
        .map_err(|e| format!("token-audit: load {}: {e}", path.display()))?;
    Ok((
        tok,
        json!({
            "label": label,
            "repo": repo,
            "revision": revision,
            "file": path.display().to_string(),
            "file_sha256": sha256_hex(&bytes),
        }),
    ))
}

/// Content-token count, no special tokens. `encode_batch` is the call
/// the candle path exercises (candle_embed.rs tokenize_batch).
fn count(tok: &Tokenizer, text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    tok.encode_batch(vec![text.to_string()], false)
        .map(|encs| encs.first().map_or(0, |e| e.get_ids().len()))
        .unwrap_or(0)
}

// ── shared stats ────────────────────────────────────────────────────────

/// Nearest-rank percentile of an ascending-sorted slice (p in 0..=100).
fn percentile(sorted_asc: &[f64], p: f64) -> f64 {
    if sorted_asc.is_empty() {
        return f64::NAN;
    }
    let rank = (p / 100.0 * sorted_asc.len() as f64).ceil().max(1.0) as usize;
    sorted_asc[(rank - 1).min(sorted_asc.len() - 1)]
}

fn ratio_stats(ratios: &[f64]) -> Value {
    let mut s = ratios.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let mean = if s.is_empty() {
        f64::NAN
    } else {
        s.iter().sum::<f64>() / s.len() as f64
    };
    json!({
        "n": s.len(),
        "mean_ratio": mean,
        "p95_ratio": percentile(&s, 95.0),
        "worst_ratio": s.last().copied().unwrap_or(f64::NAN),
    })
}

// ── schema audit (M0 item 1) ────────────────────────────────────────────

/// Count one tools/list dump. Pure given the counters, so unit tests can
/// drive it with a fake counter and assert byte-identical output.
fn schema_audit_with(
    schemas: &Value,
    primary: &dyn Fn(&str) -> usize,
    secondary: &dyn Fn(&str) -> usize,
) -> Value {
    let full = serde_json::to_string(schemas).unwrap_or_default();
    let mut tools = Vec::new();
    let mut sum_primary = 0usize;
    let mut sum_secondary = 0usize;
    if let Some(arr) = schemas.as_array() {
        for t in arr {
            let entry = serde_json::to_string(t).unwrap_or_default();
            let desc = t["description"].as_str().unwrap_or("");
            let schema_only = serde_json::to_string(&t["inputSchema"]).unwrap_or_default();
            let (p, s) = (primary(&entry), secondary(&entry));
            sum_primary += p;
            sum_secondary += s;
            tools.push(json!({
                "name": t["name"].as_str().unwrap_or("?"),
                "chars": entry.chars().count(),
                "est_tokens": est_tokens(&entry),
                "primary_tokens": p,
                "secondary_tokens": s,
                "description_primary_tokens": primary(desc),
                "schema_primary_tokens": primary(&schema_only),
            }));
        }
    }
    let total_primary = primary(&full);
    let total_secondary = secondary(&full);
    let spread = if total_secondary > 0 {
        (total_primary as f64 - total_secondary as f64).abs() / total_secondary as f64
    } else {
        f64::NAN
    };
    json!({
        "kind": "schema-tokens",
        "milestone": "M0",
        "tool_count": tools.len(),
        "tools": tools,
        "total": {
            "chars": full.chars().count(),
            "est_tokens": est_tokens(&full),
            "primary_tokens": total_primary,
            "secondary_tokens": total_secondary,
            "sum_of_per_tool_primary_tokens": sum_primary,
            "sum_of_per_tool_secondary_tokens": sum_secondary,
            "tokenizer_spread_vs_secondary": spread,
        },
        "research_band": {
            "low": SCHEMA_BAND.0,
            "high": SCHEMA_BAND.1,
            "primary_within_band": (SCHEMA_BAND.0..=SCHEMA_BAND.1).contains(&total_primary),
        },
    })
}

fn schema_audit(schemas: &Value, pair: &TokenizerPair) -> Value {
    let mut v = schema_audit_with(schemas, &|t| pair.primary_count(t), &|t| {
        pair.secondary_count(t)
    });
    v["tokenizers"] = pair.describe();
    v["counting_rule"] =
        json!("per-tool entry = the exact {name, description, inputSchema} object of tools/list, compact-serialised; total = the whole tools/list array compact-serialised; content tokens only (add_special_tokens=false)");
    v
}

// ── tokenizer-error study (M0 item 2) ───────────────────────────────────

#[derive(Debug, Deserialize)]
struct SampleFile {
    samples: Vec<Sample>,
}

#[derive(Debug, Deserialize)]
struct Sample {
    class: String,
    name: String,
    text: String,
}

fn load_samples(root: &Path) -> Result<Vec<Sample>, BoxErr> {
    let path = root.join("crates/brain-evals/fixtures/tokenizer-samples.json");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("token-audit: read {}: {e}", path.display()))?;
    let file: SampleFile = serde_json::from_str(&text)?;
    Ok(file.samples)
}

/// `est_tokens` vs real tokens per sample and per content class.
/// ratio = real / est: above 1 means chars/4 under-counts (the budget
/// buys less than it thinks); below 1 it over-counts.
fn tokenizer_error(samples: &[Sample], pair: &TokenizerPair) -> Value {
    let mut per_sample = Vec::new();
    let mut by_class: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
    let mut by_class_secondary: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
    for s in samples {
        let est = est_tokens(&s.text).max(1);
        let real = pair.primary_count(&s.text);
        let real2 = pair.secondary_count(&s.text);
        let ratio = real as f64 / est as f64;
        by_class.entry(&s.class).or_default().push(ratio);
        by_class_secondary
            .entry(&s.class)
            .or_default()
            .push(real2 as f64 / est as f64);
        per_sample.push(json!({
            "class": s.class,
            "name": s.name,
            "chars": s.text.chars().count(),
            "est_tokens": est,
            "primary_tokens": real,
            "secondary_tokens": real2,
            "ratio_primary_over_est": ratio,
        }));
    }
    let classes: Vec<Value> = by_class
        .iter()
        .map(|(class, ratios)| {
            json!({
                "class": class,
                "primary": ratio_stats(ratios),
                "secondary": ratio_stats(&by_class_secondary[*class]),
            })
        })
        .collect();
    let all: Vec<f64> = by_class.values().flatten().copied().collect();
    json!({
        "kind": "tokenizer-error",
        "milestone": "M0",
        "tokenizers": pair.describe(),
        "ratio_definition": "real_tokens / est_tokens(chars/4); >1 = est under-counts",
        "classes": classes,
        "overall_primary": ratio_stats(&all),
        "samples": per_sample,
    })
}

// ── per-envelope echo cost (M0 item 3, routing fixture) ─────────────────

/// Decompose one think page's charged cost. Pure over the wire JSON, so
/// it measures exactly what an agent receives. (a) excerpt, (b) view
/// query+result echo, (c) leads use the same `est_tokens` terms
/// `Envelope::compute_cost` charges; (d) repeated `ref`/`brain`/
/// `follow.ref` field values are reported against the same total (they
/// ride inside the flat overhead today, so (d) overlaps it by design —
/// it sizes what M3 can dedupe, it is not an additive fourth charge).
fn decompose_pages(pages: &[Value]) -> Value {
    use brain_core::chunk::TokenCounter;
    let (mut charged, mut excerpt, mut view_echo, mut leads, mut repeated) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    let (mut excerpt_acc, mut view_echo_acc, mut leads_acc, mut repeated_acc) =
        (0usize, 0usize, 0usize, 0usize);
    let (mut view_query_echo, mut view_result_echo, mut view_query_ref) = (0usize, 0usize, 0usize);
    let (mut view_query_acc, mut view_result_acc, mut view_query_ref_acc) =
        (0usize, 0usize, 0usize);
    let mut by_source: BTreeMap<String, usize> = BTreeMap::new();
    let mut envelopes = 0usize;
    for page in pages {
        let Some(results) = page["results"].as_array() else {
            continue;
        };
        for e in results {
            envelopes += 1;
            *by_source
                .entry(e["source"].as_str().unwrap_or("?").to_string())
                .or_default() += 1;
            charged += e["cost"].as_u64().unwrap_or(0) as usize;
            let ex = e["excerpt"].as_str().unwrap_or("");
            excerpt += est_tokens(ex);
            excerpt_acc += TokenCounter::count_accounted(ex);
            if e["source"] == "view" {
                if !e["query"].is_null() {
                    let qs = serde_json::to_string(&e["query"]).unwrap_or_default();
                    let q = est_tokens(&qs);
                    let qa = TokenCounter::count_accounted(&qs);
                    view_echo += q;
                    view_echo_acc += qa;
                    view_query_echo += q;
                    view_query_acc += qa;
                }
                if !e["result"].is_null() {
                    let rs = serde_json::to_string(&e["result"]).unwrap_or_default();
                    let r = est_tokens(&rs);
                    let ra = TokenCounter::count_accounted(&rs);
                    view_echo += r;
                    view_echo_acc += ra;
                    view_result_echo += r;
                    view_result_acc += ra;
                }
                if let Some(qr) = e["query_ref"].as_str() {
                    view_query_ref += est_tokens(qr);
                    view_query_ref_acc += TokenCounter::count_accounted(qr);
                }
            }
            if let Some(ls) = e["leads"].as_array() {
                for l in ls {
                    let tgt = l["target"].as_str().unwrap_or("");
                    let note = l["note"].as_str().unwrap_or("");
                    leads += est_tokens(tgt) + est_tokens(note) + 2;
                    leads_acc += TokenCounter::count_accounted(tgt)
                        + TokenCounter::count_accounted(note)
                        + 2;
                }
            }
            for field in [
                e["ref"].as_str().unwrap_or(""),
                e["brain"].as_str().unwrap_or(""),
                e["follow"]["ref"].as_str().unwrap_or(""),
            ] {
                repeated += est_tokens(field);
                repeated_acc += TokenCounter::count_accounted(field);
            }
        }
    }
    let share = |x: usize| {
        if charged == 0 {
            f64::NAN
        } else {
            x as f64 / charged as f64
        }
    };
    json!({
        "pages": pages.len(),
        "envelopes": envelopes,
        "by_source": by_source,
        "charged_cost_tokens_est": charged,
        "components": {
            "excerpt": {"est_tokens": excerpt, "accounted_tokens": excerpt_acc, "share_of_charged": share(excerpt_acc)},
            "view_query_result_echo": {"est_tokens": view_echo, "accounted_tokens": view_echo_acc, "share_of_charged": share(view_echo_acc)},
            "view_query_echo": {"est_tokens": view_query_echo, "accounted_tokens": view_query_acc, "share_of_charged": share(view_query_acc)},
            "view_result_echo": {"est_tokens": view_result_echo, "accounted_tokens": view_result_acc, "share_of_charged": share(view_result_acc)},
            "view_query_ref": {"est_tokens": view_query_ref, "accounted_tokens": view_query_ref_acc, "share_of_charged": share(view_query_ref_acc)},
            "leads": {"est_tokens": leads, "accounted_tokens": leads_acc, "share_of_charged": share(leads_acc)},
            "repeated_ref_brain_follow_fields": {"est_tokens": repeated, "accounted_tokens": repeated_acc, "share_of_charged": share(repeated_acc)},
        },
    })
}

#[derive(Deserialize)]
struct RouteCorpus {
    knowledge_brain: String,
    plan_brain: String,
    records: Vec<Value>,
    items: Vec<Value>,
    collections: Vec<Value>,
    views: Vec<Value>,
}

/// Drive the real daemon over the routing fixture (the suites.rs
/// pattern: in-process through `tools::dispatch`, HashEmbedder dim=64)
/// and decompose every query page. Test-only instrumentation: the
/// daemon and its answers are untouched.
async fn envelope_cost(root: &Path) -> Result<Value, BoxErr> {
    use brain_embed::hash_embed::HashEmbedder;
    use brain_store::BraindHome;
    use std::sync::Arc;

    let dir = root.join("crates/brain-evals/fixtures/routing");
    let corpus: RouteCorpus =
        serde_json::from_str(&std::fs::read_to_string(dir.join("corpus.json"))?)?;
    let queries: Vec<Value> = std::fs::read_to_string(dir.join("queries.jsonl"))?
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;

    let home = tempfile::tempdir()?;
    let embedder = Arc::new(HashEmbedder::new(64));
    let mut config = braind::config::Config::default();
    config.origin.user = Some("evals".into());
    config.origin.host = Some("local".into());
    let state = braind::state::AppState::open(
        BraindHome::new(home.path()),
        config,
        embedder.clone(),
        embedder,
    )?;
    let call = |tool: &'static str, args: Value| {
        let st = state.clone();
        async move {
            braind::tools::dispatch(&st, "m0-audit", tool, args)
                .await
                .map_err(|e| -> BoxErr {
                    format!("token-audit envelope: {tool} refused: {e}").into()
                })
        }
    };
    let (kb, pb) = (corpus.knowledge_brain.clone(), corpus.plan_brain.clone());
    call(
        "attach",
        json!({ "brains": [kb], "create": true, "write": kb, "description": "project knowledge" }),
    )
    .await?;
    call(
        "attach",
        json!({ "brains": [pb], "create": true, "description": "the plan's exact state" }),
    )
    .await?;
    for r in &corpus.records {
        call(
            "learn",
            json!({ "title": r["title"], "kind": r["kind"], "body": r["body"] }),
        )
        .await?;
    }
    for it in &corpus.items {
        let added = call("plan", json!({ "brain": pb, "op": "add", "item_type": "task", "title": it["title"], "description": it["description"] })).await?;
        if it["status"] != "open" {
            call(
                "plan",
                json!({ "brain": pb, "op": "update", "id": added["id"], "status": it["status"] }),
            )
            .await?;
        }
    }
    for c in &corpus.collections {
        call("state", json!({ "brain": pb, "op": "declare", "collection": c["name"], "schema": c["schema"], "description": c["description"] })).await?;
        if let Some(docs) = c["docs"].as_array() {
            for doc in docs {
                call("state", json!({ "brain": pb, "op": "put", "collection": c["name"], "key": doc["key"], "body": doc["body"] })).await?;
            }
        }
    }
    for v in &corpus.views {
        call("learn", json!({ "brain": pb, "title": v["title"], "kind": "view", "body": v["body"], "query": v["query"] })).await?;
    }
    let mut pages = Vec::new();
    for q in &queries {
        let mut args = json!({ "query": q["query"], "n": 10 });
        if !q["where"].is_null() {
            args["where"] = q["where"].clone();
        }
        pages.push(call("think", args).await?);
    }
    let mut out = decompose_pages(&pages);
    out["kind"] = json!("envelope-cost");
    out["milestone"] = json!("M0");
    out["fixture"] = json!("crates/brain-evals/fixtures/routing");
    out["method"] = json!("real daemon in-process (tools::dispatch, HashEmbedder dim=64); charged cost is Envelope.cost as assembled by think; components use the compute_cost est_tokens terms");
    Ok(out)
}

// ── perf baseline harness (M0 item 4) ───────────────────────────────────

/// xorshift64* — tiny deterministic PRNG for the synthetic corpora.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0.max(1);
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

const VOCAB: &[&str] = &[
    "tokio",
    "channel",
    "sqlite",
    "wal",
    "lance",
    "vector",
    "chunk",
    "embedding",
    "rerank",
    "maxsim",
    "daemon",
    "session",
    "ledger",
    "plan",
    "state",
    "query",
    "search",
    "index",
    "compaction",
    "fragment",
    "schema",
    "envelope",
    "budget",
    "token",
    "cache",
    "latency",
    "throughput",
    "storage",
    "memory",
    "recall",
    "precision",
    "ranking",
    "fusion",
    "sparse",
    "dense",
    "colbert",
    "bge",
    "tokenizer",
    "breadcrumb",
    "heading",
    "paragraph",
    "sentence",
    "overlap",
    "fixture",
    "baseline",
    "percentile",
    "distribution",
    "regression",
    "gate",
];

/// One synthetic chunk text, a pure function of (seed, index) so the
/// corpus is identical on every run and machine.
fn synthetic_text(seed: u64, index: usize, words: usize) -> String {
    let mut rng = Rng(seed ^ (index as u64).wrapping_mul(0x9E3779B97F4A7C15));
    (0..words)
        .map(|_| VOCAB[rng.below(VOCAB.len())])
        .collect::<Vec<_>>()
        .join(" ")
}

fn synthetic_query(seed: u64, index: usize) -> String {
    let mut rng = Rng(seed.wrapping_add(0x51ED) ^ (index as u64).wrapping_mul(0x9E3779B97F4A7C15));
    (0..6)
        .map(|_| VOCAB[rng.below(VOCAB.len())])
        .collect::<Vec<_>>()
        .join(" ")
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(rd) = std::fs::read_dir(path) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                total += dir_size(&p);
            } else if let Ok(m) = e.metadata() {
                total += m.len();
            }
        }
    }
    total
}

/// Peak RSS (VmHWM) on Linux; null elsewhere/unknown.
fn peak_rss_kb() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    text.lines()
        .find(|l| l.starts_with("VmHWM:"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse().ok())
}

fn latency_stats(mut ms: Vec<f64>) -> Value {
    ms.sort_by(|a, b| a.total_cmp(b));
    let mean = if ms.is_empty() {
        f64::NAN
    } else {
        ms.iter().sum::<f64>() / ms.len() as f64
    };
    json!({
        "n": ms.len(),
        "mean_ms": mean,
        "p50_ms": percentile(&ms, 50.0),
        "p95_ms": percentile(&ms, 95.0),
        "p99_ms": percentile(&ms, 99.0),
        "max_ms": ms.last().copied().unwrap_or(f64::NAN),
    })
}

/// Build one seeded corpus of `n` chunks (one record per chunk) in a
/// tempdir and time the real `think` pipeline over it. The corpus is
/// generated on demand and deleted with the tempdir — never committed.
async fn perf_one(
    n: usize,
    seed: u64,
    embedder: &dyn brain_embed::Embedder,
    encoder: &dyn brain_embed::LateInteractionEncoder,
) -> Result<Value, BoxErr> {
    use brain_core::BrainName;
    use brain_embed::codec::colbert_to_f16_bytes;
    use brain_embed::{NaiveMaxSim, Reranker};
    use brain_store::knowledge::{denormalize, now_ts};
    use brain_store::{ChunkRow, HostOrigin, Knowledge, Manifest, Partition, RecordRow};

    let dim = embedder.dim();
    let dir = tempfile::tempdir()?;
    let manifest = Manifest {
        brain: BrainName::parse("b")?,
        description: String::new(),
        origin: HostOrigin::new("m0-audit", "perf")?,
        model: embedder.id().model.clone(),
        model_revision: embedder.id().revision.clone(),
        model_dim: dim,
        pinned: false,
        default_window_days: None,
        created_at: chrono::Utc::now(),
    };
    let partition = Partition::create(&dir.path().join("b"), &manifest)?;
    let knowledge = Knowledge::open_or_create(&partition.lance_dir(), dim).await?;

    let build_start = Instant::now();
    let mut colbert_bytes = 0u64;
    let mut first_mats: Vec<brain_embed::TokenMatrix> = Vec::new();
    let mut i = 0usize;
    while i < n {
        let batch_end = (i + 500).min(n);
        let mut texts = Vec::new();
        let mut bodies = Vec::new();
        for j in i..batch_end {
            let body = synthetic_text(seed, j, 48);
            texts.push(brain_embed::embed_text_current(
                &format!("synthetic {j}"),
                "",
                &body,
            ));
            bodies.push(body);
        }
        let dense = embedder.embed_docs(&texts).await?;
        let mats = encoder.encode_docs(&texts).await?;
        let mut records = Vec::new();
        let mut chunks = Vec::new();
        for (off, ((body, d), m)) in bodies.iter().zip(dense).zip(mats).enumerate() {
            let j = i + off;
            let blob = colbert_to_f16_bytes(&m);
            colbert_bytes += blob.len() as u64;
            if first_mats.len() < 100 {
                first_mats.push(m.clone());
            }
            let record = RecordRow {
                entity_id: format!("e{j}"),
                version_id: format!("v{j}"),
                rev: 1,
                created_at: now_ts(),
                kind: "fact".into(),
                tier: "learned".into(),
                title: format!("synthetic {j}"),
                body: body.clone(),
                topics: vec![],
                tags: vec![],
                confidence: 0.8,
                needs_evidence: false,
                evidence: "[]".into(),
                links: vec![],
                origin: "{}".into(),
                tombstone: false,
                reason: None,
                query: None,
            };
            let mut chunk = ChunkRow {
                version_id: record.version_id.clone(),
                entity_id: record.entity_id.clone(),
                chunk_index: 0,
                breadcrumb: String::new(),
                text: body.clone(),
                dense: Some(d),
                colbert: Some(blob),
                colbert_tokens: m.tokens() as i32,
                created_at: record.created_at.clone(),
                tier: "learned".into(),
                kind: "fact".into(),
                topics: vec![],
                tags: vec![],
                confidence: 0.8,
            };
            denormalize(&record, std::slice::from_mut(&mut chunk));
            records.push(record);
            chunks.push(chunk);
        }
        knowledge.append_records(&records).await?;
        knowledge.append_chunks(&chunks).await?;
        i = batch_end;
    }
    let build_ms = build_start.elapsed().as_secs_f64() * 1000.0;

    let brain = BrainName::parse("b")?;
    let stores = [brain_search::AttachedBrain {
        brain: brain.clone(),
        canonical: brain,
        partition: &partition,
        knowledge: &knowledge,
        window_floor: None,
    }];
    let queries: Vec<String> = (0..20).map(|q| synthetic_query(seed, q)).collect();
    // Warm up (Lance opens, caches), then time each query end to end.
    for q in queries.iter().take(3) {
        brain_search::think(
            &stores,
            embedder,
            encoder,
            &brain_search::AttachedViews(&stores),
            &brain_search::ThinkArgs {
                query: q.clone(),
                n: Some(8),
                ..Default::default()
            },
        )
        .await?;
    }
    let mut think_ms = Vec::new();
    for q in &queries {
        let t = Instant::now();
        brain_search::think(
            &stores,
            embedder,
            encoder,
            &brain_search::AttachedViews(&stores),
            &brain_search::ThinkArgs {
                query: q.clone(),
                n: Some(8),
                ..Default::default()
            },
        )
        .await?;
        think_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    // MaxSim alone over the first 100 stored matrices, same queries.
    let mat_refs: Vec<&brain_embed::TokenMatrix> = first_mats.iter().collect();
    let mut maxsim_ms = Vec::new();
    let mut maxsim_blocked_ms = Vec::new();
    for q in &queries {
        let qm = encoder.encode_query(q).await?;
        let t = Instant::now();
        let _ = NaiveMaxSim.maxsim(&qm, &mat_refs);
        maxsim_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        let t = Instant::now();
        let _ = brain_embed::BlockedMaxSim.maxsim(&qm, &mat_refs);
        maxsim_blocked_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let think_total: f64 = think_ms.iter().sum();
    let active_maxsim_total: f64 = match brain_embed::MaxSimMode::from_env() {
        brain_embed::MaxSimMode::Blocked => maxsim_blocked_ms.iter().sum(),
        brain_embed::MaxSimMode::Naive => maxsim_ms.iter().sum(),
    };
    let maxsim_share = if think_total > 0.0 {
        active_maxsim_total / think_total
    } else {
        f64::NAN
    };
    let disk = dir_size(dir.path());
    Ok(json!({
        "chunks": n,
        "seed": seed,
        "build_ms": build_ms,
        "think_latency": latency_stats(think_ms),
        "maxsim_latency_over_100_candidates": latency_stats(maxsim_ms),
        "maxsim_blocked_latency_over_100_candidates": latency_stats(maxsim_blocked_ms),
        "maxsim_share_of_think": maxsim_share,
        "bytes_per_chunk": {
            "dense_f32_stored": dim * 4,
            "colbert_f16_blob_avg": colbert_bytes as f64 / n.max(1) as f64,
            "lance_dir_bytes_total": disk,
            "lance_dir_bytes_per_chunk": disk as f64 / n.max(1) as f64,
        },
        "peak_rss_kb": peak_rss_kb(),
    }))
}

// ── M8 scale harness: IVF verification + ANN agreement + compression ──

/// Build one corpus (same generator as perf_one) and measure: exact
/// flat search, brute-force oracle, IVF build, ANN agreement/latency,
/// think exact-vs-ANN, and the i8 ColBERT spike drift. Hash embedder.
async fn scale_one(n: usize, seed: u64) -> Result<Value, BoxErr> {
    use brain_core::BrainName;
    use brain_embed::codec::{colbert_from_i8_bytes, colbert_to_f16_bytes, colbert_to_i8_bytes};
    use brain_embed::{BlockedMaxSim, NaiveMaxSim, Reranker};
    use brain_store::knowledge::{denormalize, now_ts, SearchSpec};
    use brain_store::{ChunkRow, HostOrigin, Knowledge, Manifest, Partition, RecordRow};

    let e = brain_embed::hash_embed::HashEmbedder::new(64);
    let embedder: &dyn brain_embed::Embedder = &e;
    let encoder: &dyn brain_embed::LateInteractionEncoder = &e;
    let dim = embedder.dim();
    let dir = tempfile::tempdir()?;
    let manifest = Manifest {
        brain: BrainName::parse("b")?,
        description: String::new(),
        origin: HostOrigin::new("m8-scale", "scale")?,
        model: embedder.id().model.clone(),
        model_revision: embedder.id().revision.clone(),
        model_dim: dim,
        pinned: false,
        default_window_days: None,
        created_at: chrono::Utc::now(),
    };
    let partition = Partition::create(&dir.path().join("b"), &manifest)?;
    let knowledge = Knowledge::open_or_create(&partition.lance_dir(), dim).await?;
    let build_start = Instant::now();
    let mut colbert_f16 = 0u64;
    let mut colbert_i8 = 0u64;
    let mut first_mats: Vec<brain_embed::TokenMatrix> = Vec::new();
    let mut i = 0usize;
    while i < n {
        let batch_end = (i + 500).min(n);
        let mut texts = Vec::new();
        let mut bodies = Vec::new();
        for j in i..batch_end {
            let body = synthetic_text(seed, j, 48);
            texts.push(brain_embed::embed_text_current(
                &format!("synthetic {j}"),
                "",
                &body,
            ));
            bodies.push(body);
        }
        let dense = embedder.embed_docs(&texts).await?;
        let mats = encoder.encode_docs(&texts).await?;
        let mut records = Vec::new();
        let mut chunks = Vec::new();
        for (off, ((body, d), m)) in bodies.iter().zip(dense).zip(mats).enumerate() {
            let j = i + off;
            colbert_f16 += colbert_to_f16_bytes(&m).len() as u64;
            colbert_i8 += colbert_to_i8_bytes(&m).len() as u64;
            if first_mats.len() < 100 {
                first_mats.push(m.clone());
            }
            let record = RecordRow {
                entity_id: format!("e{j}"),
                version_id: format!("v{j}"),
                rev: 1,
                created_at: now_ts(),
                kind: "fact".into(),
                tier: "learned".into(),
                title: format!("synthetic {j}"),
                body: body.clone(),
                topics: vec![],
                tags: vec![],
                confidence: 0.8,
                needs_evidence: false,
                evidence: "[]".into(),
                links: vec![],
                origin: "{}".into(),
                tombstone: false,
                reason: None,
                query: None,
            };
            let mut chunk = ChunkRow {
                version_id: record.version_id.clone(),
                entity_id: record.entity_id.clone(),
                chunk_index: 0,
                breadcrumb: String::new(),
                text: body.clone(),
                dense: Some(d),
                colbert: Some(colbert_to_f16_bytes(&m)),
                colbert_tokens: m.tokens() as i32,
                created_at: record.created_at.clone(),
                tier: "learned".into(),
                kind: "fact".into(),
                topics: vec![],
                tags: vec![],
                confidence: 0.8,
            };
            denormalize(&record, std::slice::from_mut(&mut chunk));
            records.push(record);
            chunks.push(chunk);
        }
        knowledge.append_records(&records).await?;
        knowledge.append_chunks(&chunks).await?;
        i = batch_end;
    }
    let build_ms = build_start.elapsed().as_secs_f64() * 1000.0;
    let queries: Vec<String> = (0..20).map(|q| synthetic_query(seed, q)).collect();
    let mut qvecs = Vec::new();
    for q in &queries {
        qvecs.push(embedder.embed_query(q).await?);
    }
    let spec = SearchSpec {
        k: 100,
        ..Default::default()
    };
    let ids = |hits: &[brain_store::knowledge::ChunkHit]| -> std::collections::HashSet<String> {
        hits.iter().map(|h| h.entity_id.clone()).collect()
    };
    // Exact: flat (no index yet) + brute-force oracle sets.
    let mut exact_ms = Vec::new();
    let mut oracle_sets = Vec::new();
    for qv in &qvecs {
        let t = Instant::now();
        let _hits = knowledge.search_chunks(qv, &spec).await?;
        exact_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        oracle_sets.push(ids(&knowledge.search_chunks_bruteforce(qv, &spec).await?));
    }
    let flat_sets: Vec<_> = {
        let mut s = Vec::new();
        for qv in &qvecs {
            s.push(ids(&knowledge.search_chunks(qv, &spec).await?));
        }
        s
    };
    let flat_vs_oracle: Vec<f64> = flat_sets
        .iter()
        .zip(&oracle_sets)
        .map(|(a, b)| a.intersection(b).count() as f64 / b.len().max(1) as f64)
        .collect();
    // IVF build (step 1: this is the first code that creates one).
    let t = Instant::now();
    let built = knowledge.build_vector_index().await?;
    let index_build_ms = t.elapsed().as_secs_f64() * 1000.0;
    // ANN search at ANN_NPROBES via the explicit mode (no env
    // mutation for stage-1; env below only drives `think`, whose
    // mode seam is the process env by design).
    let mut ann_ms = Vec::new();
    let mut ann_recalls = Vec::new();
    for (qv, oracle) in qvecs.iter().zip(&oracle_sets) {
        let t = Instant::now();
        let hits = knowledge
            .search_chunks_with_mode(qv, &spec, brain_store::knowledge::AnnMode::Ann)
            .await?;
        ann_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        let got = ids(&hits);
        ann_recalls.push(got.intersection(oracle).count() as f64 / oracle.len().max(1) as f64);
    }
    let (indexed_rows, unindexed_rows, partitions) =
        knowledge.vector_index_stats().await?.unwrap_or((0, 0, 0));
    // nprobes sweep: the recall/latency frontier ANN_NPROBES is
    // chosen from (recorded so the constant is a measured choice).
    let mut sweep = Vec::new();
    for probes in [20usize, 50, 100, 200] {
        let mut ms = Vec::new();
        let mut recalls = Vec::new();
        for (qv, oracle) in qvecs.iter().zip(&oracle_sets) {
            let t = Instant::now();
            let hits = knowledge
                .search_chunks_probed(qv, &spec, brain_store::knowledge::AnnMode::Ann, probes)
                .await?;
            ms.push(t.elapsed().as_secs_f64() * 1000.0);
            let got = ids(&hits);
            recalls.push(got.intersection(oracle).count() as f64 / oracle.len().max(1) as f64);
        }
        sweep.push(json!({
            "nprobes": probes,
            "recall_mean": recalls.iter().sum::<f64>() / recalls.len().max(1) as f64,
            "recall_min": recalls.iter().copied().fold(1.0f64, f64::min),
            "latency": latency_stats(ms),
        }));
    }
    struct AnnEnvGuard;
    impl Drop for AnnEnvGuard {
        fn drop(&mut self) {
            std::env::remove_var("BRAIND_ANN");
        }
    }
    std::env::set_var("BRAIND_ANN", "on");
    let ann_guard = AnnEnvGuard;
    // think end-to-end (ANN), then exact (env removed, index present).
    let brain = BrainName::parse("b")?;
    let stores = [brain_search::AttachedBrain {
        brain: brain.clone(),
        canonical: brain,
        partition: &partition,
        knowledge: &knowledge,
        window_floor: None,
    }];
    let think_args = |q: &String| brain_search::ThinkArgs {
        query: q.clone(),
        n: Some(8),
        ..Default::default()
    };
    for q in queries.iter().take(3) {
        brain_search::think(
            &stores,
            embedder,
            encoder,
            &brain_search::AttachedViews(&stores),
            &think_args(q),
        )
        .await?;
    }
    let mut think_ann_ms = Vec::new();
    for q in &queries {
        let t = Instant::now();
        brain_search::think(
            &stores,
            embedder,
            encoder,
            &brain_search::AttachedViews(&stores),
            &think_args(q),
        )
        .await?;
        think_ann_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    drop(ann_guard);
    for q in queries.iter().take(3) {
        brain_search::think(
            &stores,
            embedder,
            encoder,
            &brain_search::AttachedViews(&stores),
            &think_args(q),
        )
        .await?;
    }
    let mut think_exact_ms = Vec::new();
    for q in &queries {
        let t = Instant::now();
        brain_search::think(
            &stores,
            embedder,
            encoder,
            &brain_search::AttachedViews(&stores),
            &think_args(q),
        )
        .await?;
        think_exact_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    // MaxSim kernels + i8 drift over the first 100 stored matrices.
    let mat_refs: Vec<&brain_embed::TokenMatrix> = first_mats.iter().collect();
    let qm = encoder.encode_query(&queries[0]).await?;
    let t = Instant::now();
    let naive_scores = NaiveMaxSim.maxsim(&qm, &mat_refs);
    let naive_ms = t.elapsed().as_secs_f64() * 1000.0;
    let t = Instant::now();
    let blocked_scores = BlockedMaxSim.maxsim(&qm, &mat_refs);
    let blocked_ms = t.elapsed().as_secs_f64() * 1000.0;
    let max_kernel_diff = naive_scores
        .iter()
        .zip(&blocked_scores)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    let i8_mats: Vec<brain_embed::TokenMatrix> = first_mats
        .iter()
        .map(|m| colbert_from_i8_bytes(&colbert_to_i8_bytes(m), m.tokens()).expect("i8 roundtrip"))
        .collect();
    let i8_refs: Vec<&brain_embed::TokenMatrix> = i8_mats.iter().collect();
    // Drift distribution over ALL queries x 100 matrices (vs the f32
    // matrices; f16 storage drift is the codec's existing test domain).
    let mut drifts: Vec<f64> = Vec::new();
    for q in &queries {
        let qq = encoder.encode_query(q).await?;
        let exact_q = NaiveMaxSim.maxsim(&qq, &mat_refs);
        let i8_q = NaiveMaxSim.maxsim(&qq, &i8_refs);
        for (a, b) in exact_q.iter().zip(&i8_q) {
            drifts.push(((a - b).abs() / a.abs().max(1.0)) as f64);
        }
    }
    drifts.sort_by(|a, b| a.total_cmp(b));
    let drift_max = *drifts.last().unwrap_or(&0.0);
    let drift_p95 = drifts[((drifts.len() as f64 * 0.95) as usize).min(drifts.len() - 1)];
    let drift_mean = drifts.iter().sum::<f64>() / drifts.len().max(1) as f64;
    let drift_p50 = drifts[drifts.len() / 2];
    let disk = dir_size(dir.path());
    Ok(json!({
        "chunks": n, "seed": seed, "build_ms": build_ms,
        "index_built": built, "index_build_ms": index_build_ms,
        "ann_nprobes": brain_store::knowledge::ANN_NPROBES,
        "ivf_target_partition_size": brain_store::knowledge::IVF_TARGET_PARTITION_SIZE,
        "ivf_index_segments": partitions,
        "ivf_indexed_rows": indexed_rows,
        "ivf_unindexed_rows": unindexed_rows,
        "ann_nprobes_sweep": sweep,
        "search_exact_flat_latency": latency_stats(exact_ms),
        "ann_latency": latency_stats(ann_ms),
        "ann_recall_at_100_vs_exact_oracle": {
            "mean": ann_recalls.iter().sum::<f64>() / ann_recalls.len().max(1) as f64,
            "min": ann_recalls.iter().copied().fold(1.0f64, f64::min),
            "per_query": ann_recalls,
        },
        "flat_vs_oracle_recall": flat_vs_oracle.iter().sum::<f64>() / flat_vs_oracle.len().max(1) as f64,
        "think_exact_latency": latency_stats(think_exact_ms),
        "think_ann_latency": latency_stats(think_ann_ms),
        "maxsim_over_100": {"naive_ms": naive_ms, "blocked_ms": blocked_ms, "max_abs_score_diff": max_kernel_diff},
        "colbert_compression_spike": {
            "f16_bytes_per_chunk_avg": colbert_f16 as f64 / n.max(1) as f64,
            "i8_bytes_per_chunk_avg": colbert_i8 as f64 / n.max(1) as f64,
            "maxsim_relative_drift_max": drift_max,
            "maxsim_relative_drift_p95": drift_p95,
            "maxsim_relative_drift_p50": drift_p50,
            "maxsim_relative_drift_mean": drift_mean,
            "drift_queries": queries.len(),
            "drift_candidates_per_query": mat_refs.len(),
        },
        "bytes_per_chunk": {"lance_dir_bytes_total": disk, "lance_dir_bytes_per_chunk": disk as f64 / n.max(1) as f64, "dense_f32_stored": dim * 4},
        "peak_rss_kb": peak_rss_kb(),
    }))
}

async fn scale(sizes: &[usize]) -> Result<Value, BoxErr> {
    let mut runs = Vec::new();
    for &n in sizes {
        eprintln!("token-audit scale: building {n}-chunk corpus…");
        runs.push(scale_one(n, 42).await?);
    }
    Ok(json!({
        "kind": "scale-m8", "milestone": "M8",
        "embedder": "HashEmbedder(dim=64) — deterministic floor",
        "corpus": "seeded synthetic (xorshift64*, 48-word chunks), generated on demand in a tempdir, never committed",
        "runs": runs,
        "machine": {"os": std::env::consts::OS, "arch": std::env::consts::ARCH,
            "parallelism": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0)},
    }))
}

async fn perf(sizes: &[usize], candle: bool) -> Result<Value, BoxErr> {
    let milestone_label = std::env::var("TOKEN_AUDIT_MILESTONE").unwrap_or_else(|_| "M0".into());
    let mut runs = Vec::new();
    let (kind, embedder_desc) = if candle {
        #[cfg(feature = "candle-perf")]
        {
            let cache = std::env::var("TOKEN_AUDIT_CANDLE_CACHE").map_or_else(
                |_| {
                    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
                        .join(".cache/braind-m0-candle")
                },
                PathBuf::from,
            );
            eprintln!(
                "token-audit perf: loading candle models (cache {})…",
                cache.display()
            );
            let models = brain_embed::candle_embed::load(&cache, None).await?;
            let desc = format!(
                "candle: {} @ {} (dim {}) + ColBERT {}",
                models.embedder.id().model,
                models.embedder.id().revision,
                models.embedder.dim(),
                models.encoder.id().model,
            );
            for &n in sizes {
                eprintln!("token-audit perf: building {n}-chunk corpus (candle)…");
                runs.push(
                    perf_one(n, 42, models.embedder.as_ref(), models.encoder.as_ref()).await?,
                );
            }
            ("perf-candle", desc)
        }
        #[cfg(not(feature = "candle-perf"))]
        {
            return Err("token-audit: --candle needs a build with --features candle-perf".into());
        }
    } else {
        let e = brain_embed::hash_embed::HashEmbedder::new(64);
        for &n in sizes {
            eprintln!("token-audit perf: building {n}-chunk corpus…");
            runs.push(perf_one(n, 42, &e, &e).await?);
        }
        (
            "perf-baseline",
            "HashEmbedder(dim=64) — deterministic floor; candle run recorded separately (perf --candle)"
                .to_string(),
        )
    };
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    if cfg!(debug_assertions) {
        eprintln!(
            "token-audit perf: WARNING: debug build — latencies are unoptimized and must not be used as a latency ceiling; re-run with --release"
        );
    }
    Ok(json!({
        "kind": kind,
        "milestone": milestone_label,
        "profile": profile,
        "embedder": embedder_desc,
        "corpus": "seeded synthetic (xorshift64*, 48-word chunks from a 48-word vocab), generated on demand in a tempdir, never committed",
        "runs": runs,
        "machine": {
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "parallelism": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0),
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> usize {
        s.split_whitespace().count()
    }

    #[test]
    fn audit_output_is_deterministic_across_two_runs() {
        let schemas = json!([
            {"name": "think", "description": "search the brains", "inputSchema": {"type": "object"}},
            {"name": "learn", "description": "write a record", "inputSchema": {"type": "object"}},
        ]);
        let a = serde_json::to_string_pretty(&sorted(&schema_audit_with(&schemas, &words, &words)))
            .unwrap();
        let b = serde_json::to_string_pretty(&sorted(&schema_audit_with(&schemas, &words, &words)))
            .unwrap();
        assert_eq!(a, b, "audit JSON must be byte-identical across runs");
        let v: Value = serde_json::from_str(&a).unwrap();
        assert_eq!(v["tool_count"], 2);
        assert!(v["total"]["primary_tokens"].as_u64().unwrap() > 0);
    }

    #[test]
    fn counting_on_known_strings() {
        // est_tokens is chars/4 ceiling — the baseline M1 replaces.
        assert_eq!(est_tokens("hello world"), 3);
        assert_eq!(est_tokens(""), 0);
        assert_eq!(words("one two three"), 3);
        // Ratio stats: exact known distribution.
        let v = ratio_stats(&[1.0, 2.0, 3.0, 4.0]);
        assert_eq!(v["n"], 4);
        assert!((v["mean_ratio"].as_f64().unwrap() - 2.5).abs() < 1e-9);
        assert_eq!(v["worst_ratio"], 4.0);
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 50.0), 2.0);
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 95.0), 4.0);
    }

    #[test]
    fn synthetic_corpus_is_seeded_and_stable() {
        assert_eq!(synthetic_text(42, 7, 48), synthetic_text(42, 7, 48));
        assert_ne!(synthetic_text(42, 7, 48), synthetic_text(42, 8, 48));
        assert_eq!(synthetic_text(42, 7, 48).split(' ').count(), 48);
        assert_eq!(synthetic_query(42, 0), synthetic_query(42, 0));
    }

    #[test]
    fn envelope_decomposition_splits_the_components() {
        let page = json!({"results": [
            {"source": "chunk", "ref": "b:E1#0", "brain": "b", "follow": {"ref": "b:E1"},
             "cost": 100, "excerpt": "hello world this is prose",
             "leads": [{"kind": "backlink", "target": "b:E2", "note": "cites it"}]},
            {"source": "view", "ref": "b:V1", "brain": "b", "follow": {"ref": "b:V1"},
             "cost": 100, "excerpt": "a view",
             "query": {"brain": "b", "sql": "SELECT 1", "params": []},
             "result": {"columns": ["x"], "rows": [[1]]}, "leads": []},
        ]});
        let v = decompose_pages(&[page]);
        assert_eq!(v["envelopes"], 2);
        assert_eq!(v["charged_cost_tokens_est"], 200);
        assert!(v["components"]["excerpt"]["est_tokens"].as_u64().unwrap() > 0);
        assert!(
            v["components"]["view_query_result_echo"]["est_tokens"]
                .as_u64()
                .unwrap()
                > 0
        );
        assert!(v["components"]["leads"]["est_tokens"].as_u64().unwrap() > 0);
        assert!(
            v["components"]["repeated_ref_brain_follow_fields"]["est_tokens"]
                .as_u64()
                .unwrap()
                > 0
        );
        let share = v["components"]["excerpt"]["share_of_charged"]
            .as_f64()
            .unwrap();
        assert!((0.0..=1.0).contains(&share));
    }

    #[test]
    fn sorted_keys_are_recursive() {
        let v = sorted(&json!({"b": {"d": 1, "c": 2}, "a": 1}));
        assert_eq!(
            serde_json::to_string(&v).unwrap(),
            "{\"a\":1,\"b\":{\"c\":2,\"d\":1}}"
        );
    }
}
