//! `braind corpus import` (DESIGN-v1 §8.2, §11 P6): the git-facing seed
//! format — markdown files with a frontmatter header — imported through
//! the ordinary wire verbs as the first user of the ingestion blueprint.
//!
//! Every file is learned **strict** (§8.4) with its own content hash as
//! file evidence. A file that fits the body cap becomes one record of its
//! kind. A longer one is the blueprint's two layers: the file as a chunked
//! `source` record, and a record of its kind whose body is the
//! frontmatter `summary`, grounded by `record` evidence on the source's
//! whole chunk range — so the summary is what search finds and the source
//! is one follow away.
//!
//! Frontmatter is `key: value` lines between `---` fences; values are
//! plain strings or inline JSON (`["a", "b"]`, `[{"type": "command", …}]`).
//! Keys: title, kind, topics, tags, tier, confidence, summary, evidence.
//! v0's `requires`, `see_also`, `role_type` and `part_of` are ignored;
//! anything else refuses.

use std::path::{Path, PathBuf};

use brain_core::chunk::TokenCounter;
use brain_core::record::Evidence;
use brain_core::standards::BODY_CAP_TOKENS;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::client::McpClient;
use crate::config::Config;
use crate::markdown::{check_fixed_fields, current_from_follow};
use crate::state::AppState;

/// v0 frontmatter keys carried by the existing corpus and ignored.
const IGNORED_KEYS: &[&str] = &["requires", "see_also", "role_type", "part_of"];
/// Hex digits of the content hash in file evidence (`path@hash`).
const HASH_HEX: usize = 12;

/// Requested transport for `braind corpus import` (T5j):
/// - `Auto` (default): gRPC whenever a remote daemon is selected
///   ([`crate::config::GrpcConfig::selected_remote`]). Otherwise follows
///   [`Config::grpc_enabled`] for the local daemon — gRPC in a build with
///   the `grpc` feature unless `[grpc] enabled = false`; HTTP otherwise.
///   Never silently falls back from gRPC to HTTP.
/// - `Grpc`: force gRPC (refuses loudly without the `grpc` feature).
/// - `Http`: force the local daemon's legacy `/mcp` HTTP path (kept
///   selectable through soak); refuses an explicit `--remote`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CorpusTransport {
    #[default]
    Auto,
    Grpc,
    Http,
}

/// The concrete transport resolved for one `corpus import` invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedTransport {
    Grpc,
    Http,
}

impl CorpusTransport {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(CorpusTransport::Auto),
            "grpc" => Ok(CorpusTransport::Grpc),
            "http" => Ok(CorpusTransport::Http),
            other => Err(format!(
                "unknown corpus transport {other:?} (expected auto, grpc, or http)"
            )),
        }
    }

    pub fn resolve(
        self,
        config: &Config,
        grpc_compiled_in: bool,
        cli_remote: Option<&str>,
        env_remote: Option<&str>,
    ) -> Result<ResolvedTransport, String> {
        match self {
            CorpusTransport::Http => {
                if cli_remote.is_some_and(|r| !r.trim().is_empty()) {
                    return Err(
                        "--remote names a gRPC daemon and cannot be combined with the http \
                         transport; drop --remote or --transport http"
                            .into(),
                    );
                }
                Ok(ResolvedTransport::Http)
            }
            CorpusTransport::Grpc => {
                if !grpc_compiled_in {
                    Err("corpus import --transport grpc needs the grpc feature; \
                         rebuild with --features grpc or pass --transport http"
                        .into())
                } else {
                    Ok(ResolvedTransport::Grpc)
                }
            }
            CorpusTransport::Auto => {
                if config
                    .grpc
                    .selected_remote(cli_remote, env_remote)
                    .is_some()
                {
                    CorpusTransport::Grpc.resolve(config, grpc_compiled_in, cli_remote, env_remote)
                } else if config.grpc_enabled(grpc_compiled_in)? {
                    Ok(ResolvedTransport::Grpc)
                } else {
                    Ok(ResolvedTransport::Http)
                }
            }
        }
    }
}

/// Who the importer talks to: the running daemon over gRPC or legacy
/// HTTP MCP, or — in tests and the eval harness — the tool registry
/// in-process.
#[async_trait::async_trait]
pub trait Caller: Send {
    async fn call(&mut self, tool: &str, args: Value) -> Result<Value, String>;
}

#[async_trait::async_trait]
impl Caller for McpClient {
    async fn call(&mut self, tool: &str, args: Value) -> Result<Value, String> {
        McpClient::call(self, tool, args).await
    }
}

#[cfg(feature = "grpc")]
fn transport_cause(e: &(dyn std::error::Error + 'static)) -> String {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(err) = cur {
        if let Some(io) = err.downcast_ref::<std::io::Error>() {
            return io.to_string();
        }
        cur = err.source();
    }
    e.to_string()
}

/// Direct `braind.v1` gRPC caller for `braind corpus import` (T5j):
/// reuses [`crate::grpc::connect`] and [`crate::grpc::collect`], presents
/// the home's bearer token and never touches `/mcp`.
#[cfg(feature = "grpc")]
pub struct GrpcCaller {
    addr: String,
    token: Option<String>,
    session_id: String,
    client: Option<crate::grpc::Client>,
}

#[cfg(feature = "grpc")]
impl GrpcCaller {
    pub fn new(addr: impl Into<String>) -> Self {
        GrpcCaller {
            addr: addr.into(),
            token: None,
            session_id: ulid::Ulid::new().to_string(),
            client: None,
        }
    }

    pub fn with_token(mut self, token: Option<String>) -> Result<Self, String> {
        if let Some(tok) = &token {
            crate::grpc::validate_bearer_token(tok)?;
        }
        self.token = token;
        Ok(self)
    }

    /// The local daemon's `[grpc]` listener (loopback only), with the
    /// bearer token from `<home>/token`.
    pub fn for_config(home: &Path, config: &Config) -> Result<Self, String> {
        let addrs = crate::config::validate_loopback(&config.grpc.bind, config.grpc.port)?;
        Self::new(format!("http://{}", addrs[0])).with_token(crate::read_token(home)?)
    }

    pub fn for_home(
        home: &Path,
        config: &Config,
        cli_remote: Option<&str>,
    ) -> Result<Self, String> {
        let env_remote = std::env::var("BRAIND_GRPC_URL").ok();
        let (target, is_remote) = config
            .grpc
            .resolve_client_target(cli_remote, env_remote.as_deref())?;
        let token = crate::read_token(home)?;
        if is_remote && token.is_none() {
            return Err(format!(
                "remote gRPC target {target} requires a bearer token at {} \
                 (copy the server's ~/.braind/token with mode 0600)",
                home.join("token").display()
            ));
        }
        Self::new(target).with_token(token)
    }

    async fn grpc_client(&mut self) -> Result<crate::grpc::Client, String> {
        if let Some(c) = &self.client {
            return Ok(c.clone());
        }
        let c = crate::grpc::connect(&self.addr).await.map_err(|e| {
            format!(
                "cannot reach the daemon at {} ({}): is braind running?",
                self.addr,
                transport_cause(&e)
            )
        })?;
        self.client = Some(c.clone());
        Ok(c)
    }
}

#[cfg(feature = "grpc")]
#[async_trait::async_trait]
impl Caller for GrpcCaller {
    async fn call(&mut self, tool: &str, args: Value) -> Result<Value, String> {
        use crate::grpc::{collect, Request, VerbRequest};

        let mut client = self.grpc_client().await?;
        let req = crate::grpc::attach_bearer(
            Request::new(VerbRequest {
                session_id: self.session_id.clone(),
                args_json: args.to_string(),
                request_id: String::new(),
            }),
            self.token.as_deref(),
        )
        .map_err(|s| format!("{tool} RPC failed: {s}"))?;
        let resp = match tool {
            "attach" => client.attach(req).await,
            "detach" => client.detach(req).await,
            "discover" => client.discover(req).await,
            "delete" => client.delete(req).await,
            "think" => client.think(req).await,
            "learn" => client.learn(req).await,
            "relearn" => client.relearn(req).await,
            "forget" => client.forget(req).await,
            "plan" => client.plan(req).await,
            "state" => client.state(req).await,
            "query" => client.query(req).await,
            "bus" => client.bus(req).await,
            other => return Err(format!("no verb RPC for tool {other:?}")),
        }
        .map_err(|s| {
            self.client = None;
            if s.code() == tonic::Code::Unavailable {
                format!(
                    "cannot reach the daemon at {} ({}): is braind running?",
                    self.addr,
                    s.message()
                )
            } else {
                format!("{tool} RPC failed: {s}")
            }
        })?;
        let (bytes, terminal) = collect(resp.into_inner()).await.map_err(|s| {
            self.client = None;
            format!("{tool} stream failed: {s}")
        })?;
        let text =
            std::str::from_utf8(&bytes).map_err(|e| format!("{tool}: invalid UTF-8 reply: {e}"))?;
        let body: Value = serde_json::from_str(text).unwrap_or(Value::Null);
        if terminal.is_error {
            return Err(body["error"].as_str().unwrap_or(text).to_string());
        }
        if body.is_null() && text.trim() != "null" {
            return Err(format!("{tool}: malformed JSON reply"));
        }
        Ok(body)
    }
}

/// The tool registry in-process, under one session id.
pub struct InProcess<'a> {
    pub state: &'a AppState,
    pub session: String,
}

#[async_trait::async_trait]
impl Caller for InProcess<'_> {
    async fn call(&mut self, tool: &str, args: Value) -> Result<Value, String> {
        crate::tools::dispatch(self.state, &self.session, tool, args)
            .await
            .map_err(|e| e.to_string())
    }
}

/// One seed file, parsed.
#[derive(Debug, Clone)]
pub struct SeedFile {
    /// The path as the evidence names it (relative to the import root).
    pub rel: String,
    pub title: String,
    pub kind: String,
    pub topics: Vec<String>,
    pub tags: Vec<String>,
    pub tier: String,
    pub confidence: Option<f64>,
    pub summary: Option<String>,
    pub evidence: Vec<Evidence>,
    pub body: String,
    /// Content hash prefix of the whole file.
    pub hash: String,
}

fn value_of(raw: &str) -> Result<Value, String> {
    let t = raw.trim();
    if t.starts_with(['[', '{', '"']) {
        serde_json::from_str(t).map_err(|e| format!("{t:?}: {e}"))
    } else {
        Ok(Value::String(t.to_string()))
    }
}

fn strings(v: &Value, key: &str) -> Result<Vec<String>, String> {
    match v {
        Value::Array(items) => items
            .iter()
            .map(|i| {
                i.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("{key}: expected strings"))
            })
            .collect(),
        Value::String(s) if !s.is_empty() => Ok(vec![s.clone()]),
        _ => Err(format!("{key}: expected a list of strings")),
    }
}

/// Parse one seed file. `root` is what evidence paths are relative to.
pub fn parse_seed(path: &Path, root: &Path) -> Result<SeedFile, String> {
    let src = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let at = |msg: String| format!("{}: {msg}", path.display());
    let mut lines = src.lines();
    if lines.next() != Some("---") {
        return Err(at(
            "no frontmatter (the file must start with a --- fence)".into()
        ));
    }
    let mut header = Vec::new();
    let mut closed = false;
    for line in lines.by_ref() {
        if line == "---" {
            closed = true;
            break;
        }
        header.push(line);
    }
    if !closed {
        return Err(at("unterminated frontmatter".into()));
    }
    let body = lines.collect::<Vec<_>>().join("\n").trim().to_string();
    let mut seed = SeedFile {
        rel: path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .to_string(),
        title: String::new(),
        kind: String::new(),
        topics: vec![],
        tags: vec![],
        tier: "seed".into(),
        confidence: None,
        summary: None,
        evidence: vec![],
        body,
        hash: format!("{:x}", Sha256::digest(src.as_bytes()))[..HASH_HEX].to_string(),
    };
    let mut current: Option<String> = None;
    for line in header {
        // Indented or list lines continue the previous key's block —
        // allowed only under the ignored v0 keys.
        if line.starts_with([' ', '\t', '-']) || line.trim().is_empty() {
            match &current {
                Some(k) if IGNORED_KEYS.contains(&k.as_str()) => continue,
                _ if line.trim().is_empty() => continue,
                _ => return Err(at(format!("nested frontmatter is not supported: {line:?}"))),
            }
        }
        let (key, raw) = line
            .split_once(':')
            .ok_or_else(|| at(format!("not a key: value line: {line:?}")))?;
        let key = key.trim();
        current = Some(key.to_string());
        if IGNORED_KEYS.contains(&key) {
            continue;
        }
        let v = value_of(raw).map_err(|e| at(format!("{key}: {e}")))?;
        let text = || {
            v.as_str()
                .map(str::to_string)
                .ok_or_else(|| at(format!("{key}: expected a string")))
        };
        match key {
            "title" => seed.title = text()?,
            "kind" => seed.kind = text()?,
            "tier" => seed.tier = text()?,
            "summary" => seed.summary = Some(text()?),
            "topics" => seed.topics = strings(&v, key).map_err(at)?,
            "tags" => seed.tags = strings(&v, key).map_err(at)?,
            "confidence" => {
                seed.confidence = Some(
                    text()?
                        .parse()
                        .map_err(|e| at(format!("confidence: {e}")))?,
                )
            }
            "evidence" => {
                seed.evidence =
                    serde_json::from_value(v.clone()).map_err(|e| at(format!("evidence: {e}")))?
            }
            other => {
                return Err(at(format!(
                    "unknown frontmatter key {other:?} (expected title, kind, topics, tags, tier, confidence, summary, evidence)"
                )))
            }
        }
    }
    if seed.title.trim().is_empty() || seed.kind.trim().is_empty() {
        return Err(at("frontmatter needs a title and a kind".into()));
    }
    if seed.body.is_empty() {
        return Err(at("empty body".into()));
    }
    Ok(seed)
}

/// Every `.md` file under `paths` (files or directories, recursively),
/// in path order, `README.md` excluded.
pub fn collect(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    fn walk(p: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
        if p.is_dir() {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(p)
                .map_err(|e| format!("{}: {e}", p.display()))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .collect();
            entries.sort();
            for e in entries {
                walk(&e, out)?;
            }
        } else if p.extension().is_some_and(|x| x == "md")
            && p.file_name().is_some_and(|n| n != "README.md")
        {
            out.push(p.to_path_buf());
        }
        Ok(())
    }
    let mut out = Vec::new();
    for p in paths {
        if !p.exists() {
            return Err(format!("{}: no such file or directory", p.display()));
        }
        walk(p, &mut out)?;
    }
    Ok(out)
}

#[derive(Debug, Clone, Default)]
pub struct ImportOptions {
    pub brain: String,
    /// Create the brain if missing.
    pub create: bool,
    /// With create: the brain's description (what discover ranks by).
    pub description: Option<String>,
    /// Revise records whose title already exists instead of skipping.
    pub update: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ImportReport {
    pub file: String,
    pub title: String,
    /// `learned` (one record), `layered` (source + summary), `exists`
    /// (skipped: a current record has the title), `updated`.
    pub outcome: &'static str,
    pub refs: Vec<String>,
}

fn is_duplicate(err: &str) -> bool {
    err.contains("already exists")
}

/// The record a duplicate-title refusal names: `learn` refuses with
/// `(ref: <pointer>)`, the exact current holder of the title — no search.
/// The pointer is the LAST `(ref: …)`: the quoted title comes before it
/// and may itself contain the marker.
fn holder_of(err: &str) -> Option<String> {
    let start = err.rfind("(ref: ")? + "(ref: ".len();
    let end = err[start..].find(')')? + start;
    Some(err[start..end].to_string())
}

/// What happened to one record of a seed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Created,
    Updated,
    Exists,
}

/// Learn one record, or — when the title is taken — skip it or (update)
/// revise the current one, refusing a changed `kind` or `tier`. Returns
/// the record's pointer (a skipped one's too: the refusal names it) and
/// what happened.
async fn learn_or_revise(
    caller: &mut dyn Caller,
    args: Value,
    update: bool,
    reason: &str,
) -> Result<(String, Outcome), String> {
    let e = match caller.call("learn", args.clone()).await {
        Ok(v) => {
            let r = v["ref"].as_str().ok_or("learn returned no ref")?;
            return Ok((r.to_string(), Outcome::Created));
        }
        Err(e) if is_duplicate(&e) => e,
        Err(e) => return Err(e),
    };
    let r = holder_of(&e).ok_or_else(|| format!("{e} (the refusal names no record)"))?;
    if !update {
        return Ok((r, Outcome::Exists));
    }
    // relearn keeps the stored kind and tier: compare before revising.
    let holder = caller
        .call("think", json!({ "ref": r, "view": "record" }))
        .await?;
    let holder = current_from_follow(&holder, &r)
        .ok_or_else(|| format!("{r}: cannot read the record to revise"))?;
    let kind = args["kind"].as_str().unwrap_or_default();
    check_fixed_fields(kind, args["tier"].as_str(), &holder)?;
    let mut changes = json!({
        "body": args["body"], "topics": args["topics"], "tags": args["tags"],
        "evidence": args["evidence"],
    });
    if let Some(c) = args.get("confidence") {
        changes["confidence"] = c.clone();
    }
    caller
        .call(
            "relearn",
            json!({ "ref": r, "reason": reason, "strict": true, "changes": changes }),
        )
        .await?;
    Ok((r, Outcome::Updated))
}

/// The report word for a seed's outcomes.
fn outcome_word(outcomes: &[Outcome], created: &'static str) -> &'static str {
    if outcomes.contains(&Outcome::Created) {
        created
    } else if outcomes.contains(&Outcome::Updated) {
        "updated"
    } else {
        "exists"
    }
}

/// Whether a seed body fits the data-standards cap under the same
/// corrected accounting `standards::check` enforces at learn time
/// (M1 re-check: `est_tokens` let the 588-est / 608-accounted
/// `synthesize.md` body through here, then `check` refused it).
/// `source` files are exempt, matching `check`.
fn body_fits_cap(kind: &str, body: &str) -> bool {
    kind == "source" || TokenCounter::count_accounted(body) <= BODY_CAP_TOKENS
}

/// Import parsed seed files into `opts.brain` through the wire verbs.
/// Stops at the first refusal, naming the file (earlier files stay: a
/// rerun skips them as `exists`).
pub async fn import(
    caller: &mut dyn Caller,
    seeds: &[SeedFile],
    opts: &ImportOptions,
) -> Result<Vec<ImportReport>, String> {
    if opts.create {
        caller
            .call(
                "attach",
                json!({ "brains": [opts.brain], "create": true,
                        "description": opts.description.clone().unwrap_or_default() }),
            )
            .await?;
    }
    let mut reports = Vec::new();
    for s in seeds {
        let file_evidence = json!({ "type": "file", "ref": format!("{}@{}", s.rel, s.hash) });
        let reason = format!("corpus import {}@{}", s.rel, s.hash);
        let base = |title: &str, kind: &str, body: &str, evidence: Vec<Value>| {
            let mut v = json!({ "brain": opts.brain, "title": title, "kind": kind, "body": body,
                                "topics": s.topics, "tags": s.tags, "tier": s.tier,
                                "evidence": evidence, "strict": true });
            if let Some(c) = s.confidence {
                v["confidence"] = json!(c);
            }
            v
        };
        let declared: Vec<Value> = s
            .evidence
            .iter()
            .map(|e| serde_json::to_value(e).unwrap_or(Value::Null))
            .collect();
        let fail = |e: String| format!("{}: {e}", s.rel);
        let fits = body_fits_cap(&s.kind, &s.body);
        if fits {
            let mut evidence = vec![file_evidence.clone()];
            evidence.extend(declared);
            let (r, outcome) = learn_or_revise(
                caller,
                base(&s.title, &s.kind, &s.body, evidence),
                opts.update,
                &reason,
            )
            .await
            .map_err(fail)?;
            reports.push(ImportReport {
                file: s.rel.clone(),
                title: s.title.clone(),
                outcome: outcome_word(&[outcome], "learned"),
                refs: vec![r],
            });
            continue;
        }
        // The blueprint's two layers: the source, then its summary.
        let summary = s.summary.as_deref().ok_or_else(|| {
            fail(format!(
                "the body is {} tokens (cap {BODY_CAP_TOKENS} for {}): add a frontmatter summary — it becomes the record, the file its source",
                TokenCounter::count_accounted(&s.body),
                s.kind
            ))
        })?;
        let source_title = format!("{} — source", s.title);
        let (src, src_outcome) = learn_or_revise(
            caller,
            base(
                &source_title,
                "source",
                &s.body,
                vec![file_evidence.clone()],
            ),
            opts.update,
            &reason,
        )
        .await
        .map_err(fail)?;
        let outline = caller
            .call(
                "think",
                json!({ "ref": src, "view": "outline", "budget_tokens": 1 }),
            )
            .await
            .map_err(fail)?;
        let chunks = outline["chunks"].as_u64().unwrap_or(1).max(1);
        let mut evidence =
            vec![json!({ "type": "record", "ref": format!("{src}#0-{}", chunks - 1) })];
        evidence.extend(declared);
        let (sum, sum_outcome) = learn_or_revise(
            caller,
            base(&s.title, &s.kind, summary, evidence),
            opts.update,
            &reason,
        )
        .await
        .map_err(fail)?;
        reports.push(ImportReport {
            file: s.rel.clone(),
            title: s.title.clone(),
            outcome: outcome_word(&[src_outcome, sum_outcome], "layered"),
            refs: vec![src, sum],
        });
    }
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        p
    }

    #[test]
    fn the_holder_is_the_last_ref_so_a_title_cannot_spoof_it() {
        let e = r#"a current record titled "x (ref: other/brain#e1) y" already exists in "b" (ref: b#e2) — relearn it instead"#;
        assert_eq!(holder_of(e).as_deref(), Some("b#e2"));
        assert_eq!(holder_of("no pointer here"), None);
    }

    #[test]
    fn body_cap_uses_corrected_accounting_not_est_tokens() {
        // Band regression (M1 re-check, checked-in synthesize.md was
        // est 588 / accounted 608): prose at the est ceiling prices
        // over the cap under corrected accounting.
        let body = "word ".repeat(480); // 2400 chars: est 600
        assert_eq!(brain_core::chunk::est_tokens(&body), 600);
        if brain_core::chunk::AccountingMode::from_env()
            != brain_core::chunk::AccountingMode::LegacyEst
        {
            assert!(TokenCounter::count_accounted(&body) > BODY_CAP_TOKENS);
            assert!(!body_fits_cap("skill", &body));
        } else {
            // Legacy parity: est pricing fits the same body.
            assert!(body_fits_cap("skill", &body));
        }
        assert!(body_fits_cap("source", &body));
        assert!(body_fits_cap("skill", "short body"));
    }

    #[test]
    fn frontmatter_parses_closed_keys_and_inline_json() {
        let d = tempfile::tempdir().unwrap();
        let p = write(
            d.path(),
            "a.md",
            "---\ntitle: Learn — capture\nkind: skill\ntopics: [\"skills/learn\"]\nrequires:\n  mcp_servers: [\"brains\"]\nevidence: [{\"type\": \"command\", \"ref\": \"braind:learn {}\"}]\n---\n\n# body\ntext\n",
        );
        let s = parse_seed(&p, d.path()).unwrap();
        assert_eq!(
            (s.title.as_str(), s.kind.as_str()),
            ("Learn — capture", "skill")
        );
        assert_eq!(s.topics, ["skills/learn"]);
        assert_eq!(s.tier, "seed");
        assert_eq!(s.evidence.len(), 1);
        assert_eq!(s.rel, "a.md");
        assert_eq!(s.hash.len(), HASH_HEX);
        assert!(s.body.starts_with("# body"));
        for (bad, needle) in [
            ("no fence\n", "no frontmatter"),
            ("---\ntitle: x\nkind: fact\n", "unterminated"),
            (
                "---\ntitle: x\nkind: fact\nowner: me\n---\nb\n",
                "unknown frontmatter key",
            ),
            (
                "---\ntitle: x\nkind: fact\nnested:\n  a: 1\n---\nb\n",
                "nested",
            ),
            ("---\nkind: fact\n---\nb\n", "title and a kind"),
            ("---\ntitle: x\nkind: fact\n---\n\n", "empty body"),
        ] {
            let p = write(d.path(), "bad.md", bad);
            let err = parse_seed(&p, d.path()).unwrap_err();
            assert!(err.contains(needle), "{bad:?}: {err}");
        }
    }

    #[test]
    fn corpus_transport_parse_and_resolve_cover_all_modes() {
        assert_eq!(CorpusTransport::parse(""), Ok(CorpusTransport::Auto));
        assert_eq!(CorpusTransport::parse("auto"), Ok(CorpusTransport::Auto));
        assert_eq!(CorpusTransport::parse("GRPC"), Ok(CorpusTransport::Grpc));
        assert_eq!(CorpusTransport::parse(" http "), Ok(CorpusTransport::Http));
        let err = CorpusTransport::parse("ws").unwrap_err();
        assert!(err.contains("unknown corpus transport"), "{err}");

        let mut enabled = Config::default();
        enabled.grpc.enabled = Some(true);
        assert!(CorpusTransport::Auto
            .resolve(&enabled, false, None, None)
            .is_err());
        assert_eq!(
            CorpusTransport::Auto.resolve(&enabled, true, None, None),
            Ok(ResolvedTransport::Grpc)
        );
        // Explicit http still overrides even when [grpc] enabled = true (soak).
        assert_eq!(
            CorpusTransport::Http.resolve(&enabled, true, None, None),
            Ok(ResolvedTransport::Http)
        );
    }
}
