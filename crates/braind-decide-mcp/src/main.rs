//! `braind-decide` — standalone daemon-free stdio MCP server wrapping
//! `brain-decide`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use brain_decide::{
    DecideConfig, DecisionQuestion, DecisionRegistry, DecisionRequest, InputBlock, RenderFormat,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const PROTOCOL_VERSION: &str = "2025-03-26";

const MCP_SERVER_INSTRUCTIONS: &str = "\
braind-decide is a standalone, daemon-free closed-set decision-model coprocessor. \
It evaluates boolean, choice, and rubric questions over typed InputBlocks in a single \
stateless pass via Gemini Decision 2 (`gemini`), OpenAI Decisions (`openai` / `gpt-6-luna`), \
local `openai_compat` endpoints, or deterministic offline `fixture`. \
Caveats: outputs are probabilistic estimates (never formal proofs); prefer atomic boolean \
questions for verification/triage; inspect `comparisons[qid]` for model disagreement; \
live calls require `~/.braind/gemini_api_key`/`GEMINI_API_KEY`, `~/.braind/openai_api_key`/`OPENAI_API_KEY`, \
or a local `openai_compat` model; upstream account spend and rate limits govern live API usage \
directly (no local throttle is enabled by default).";

#[derive(Debug, Default, Deserialize)]
struct DecideOnlyConfigFile {
    #[serde(default)]
    decide: DecideConfig,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DecideArgs {
    /// Single decision provider profile name (default: `[decide] default`; exclusive with `profiles`). Live profiles require an API key or local `openai_compat` model; `"fixture"` is offline test data only.
    #[serde(default)]
    profile: Option<String>,
    /// Multiple decision provider profiles evaluated concurrently on the same input/questions (e.g. `["gemini", "openai"]`; exclusive with `profile`). All profiles preflight before dispatch; inspect `comparisons[qid]` for divergence.
    #[serde(default)]
    profiles: Option<Vec<String>>,
    /// Typed input blocks forming the shared context evaluated once across all questions (OpenAI `gpt-6-luna` allows text/json/image up to 16,384 parts and rejects `document`).
    blocks: Vec<InputBlock>,
    /// Closed-set questions keyed by caller-chosen IDs (1..=1000; OpenAI `gpt-6-luna` allows 1..=400 and 2..=10 rubric levels). Answers are probabilistic estimates; never treat them as formal proofs.
    questions: BTreeMap<String, DecisionQuestion>,
    /// Optional serialization format override for structured blocks (`structured_xml` or `canonical_json`).
    #[serde(default)]
    render_format: Option<RenderFormat>,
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

fn tool_schema() -> Value {
    let gen = schemars::generate::SchemaSettings::draft07().into_generator();
    let schema = gen.into_root_schema_for::<DecideArgs>();
    serde_json::to_value(schema).unwrap_or_else(|_| json!({"type": "object"}))
}

fn tools_list() -> Value {
    json!([{
        "name": "decide",
        "description": "Evaluate closed-set boolean/choice/rubric questions over typed input blocks (stateless, daemon-free). Single `profile` returns `answers[qid]`; `profiles` (e.g. [\"gemini\", \"openai\"]) runs concurrently and returns `results[profile].answers[qid]`, `comparisons[qid]`, and `summary` (`summary.shared_backends` lists profiles that are one model and endpoint, so their agreement is not independent). Caveats: outputs are probabilistic estimates (not proofs); escalate/inspect on low confidence or model divergence; live calls need an API key (`~/.braind/gemini_api_key`/`GEMINI_API_KEY` or `~/.braind/openai_api_key`/`OPENAI_API_KEY`) or local `openai_compat` model (no local throttle by default; upstream account limits govern spend); `profile: \"fixture\"` is deterministic offline test data only.",
        "inputSchema": tool_schema(),
    }])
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

async fn handle_decide(registry: &DecisionRegistry, args: Value) -> Result<Value, String> {
    let a: DecideArgs =
        serde_json::from_value(args).map_err(|e| format!("invalid arguments: {e}"))?;
    if a.profile.is_some() && a.profiles.is_some() {
        return Err("decide accepts either 'profile' or 'profiles', not both".into());
    }
    let req = DecisionRequest {
        blocks: a.blocks,
        questions: a.questions,
        render_format: a.render_format,
    };
    if let Some(profiles) = a.profiles {
        let multi = registry
            .decide_many(&profiles, &req)
            .await
            .map_err(|e| e.to_string())?;
        return serde_json::to_value(&multi).map_err(|e| e.to_string());
    }
    let provider = registry
        .get(a.profile.as_deref())
        .map_err(|e| e.to_string())?;
    let resp = provider.decide(&req).await.map_err(|e| e.to_string())?;
    serde_json::to_value(&resp).map_err(|e| e.to_string())
}

#[tokio::main]
async fn main() {
    let home = default_home();
    let cfg = match load_decide_config(&home) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("braind-decide: config error: {e}");
            std::process::exit(1);
        }
    };
    let registry = match DecisionRegistry::from_config(&cfg, Some(&home)) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("braind-decide: registry error: {e}");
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
                            "name": "braind-decide",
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
                if name != "decide" {
                    tool_result(id, json!({ "error": format!("unknown tool {name:?}") }), true)
                } else {
                    match handle_decide(&registry, args).await {
                        Ok(body) => tool_result(id, body, false),
                        Err(e) => tool_result(id, json!({ "error": e }), true),
                    }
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
