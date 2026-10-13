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
//! v0's `requires`, `see_also` and `role_type` are ignored; anything else
//! refuses.

use std::path::{Path, PathBuf};

use brain_core::chunk::est_tokens;
use brain_core::record::Evidence;
use brain_core::standards::BODY_CAP_TOKENS;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::client::McpClient;
use crate::state::AppState;

/// v0 frontmatter keys carried by the existing corpus and ignored.
const IGNORED_KEYS: &[&str] = &["requires", "see_also", "role_type"];
/// Hex digits of the content hash in file evidence (`path@hash`).
const HASH_HEX: usize = 12;

/// Who the importer talks to: the running daemon over MCP, or — in tests
/// and the eval harness — the tool registry in-process.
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

/// The current record titled `title` in `brain`, found by search (titles
/// are dup-gated, so at most one is current).
async fn find_titled(
    caller: &mut dyn Caller,
    brain: &str,
    title: &str,
    kind: &str,
) -> Result<String, String> {
    let page = caller
        .call(
            "think",
            json!({ "query": title, "brains": [brain], "n": 20, "filter": { "kind": kind } }),
        )
        .await?;
    page["results"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|e| e["title"] == title)
        .and_then(|e| e["record"].as_str().or(e["ref"].as_str()))
        .map(str::to_string)
        .ok_or_else(|| format!("{title:?} exists in {brain} but search did not return it"))
}

/// Learn one record, or — when the title is taken — skip it or (update)
/// revise the current one. Returns (ref, created).
async fn learn_or_revise(
    caller: &mut dyn Caller,
    brain: &str,
    args: Value,
    update: bool,
    reason: &str,
) -> Result<(Option<String>, bool), String> {
    match caller.call("learn", args.clone()).await {
        Ok(v) => Ok((v["ref"].as_str().map(str::to_string), true)),
        Err(e) if is_duplicate(&e) && !update => Ok((None, false)),
        Err(e) if is_duplicate(&e) => {
            let title = args["title"].as_str().unwrap_or_default();
            let kind = args["kind"].as_str().unwrap_or_default();
            let r = find_titled(caller, brain, title, kind).await?;
            caller
                .call(
                    "relearn",
                    json!({ "ref": r, "reason": reason, "strict": true, "changes": {
                        "body": args["body"], "topics": args["topics"], "tags": args["tags"],
                        "evidence": args["evidence"],
                    } }),
                )
                .await?;
            Ok((Some(r), false))
        }
        Err(e) => Err(e),
    }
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
        let fits = s.kind == "source" || est_tokens(&s.body) <= BODY_CAP_TOKENS;
        if fits {
            let mut evidence = vec![file_evidence.clone()];
            evidence.extend(declared);
            let (r, created) = learn_or_revise(
                caller,
                &opts.brain,
                base(&s.title, &s.kind, &s.body, evidence),
                opts.update,
                &reason,
            )
            .await
            .map_err(fail)?;
            reports.push(ImportReport {
                file: s.rel.clone(),
                title: s.title.clone(),
                outcome: match (created, &r) {
                    (true, _) => "learned",
                    (false, Some(_)) => "updated",
                    (false, None) => "exists",
                },
                refs: r.into_iter().collect(),
            });
            continue;
        }
        // The blueprint's two layers: the source, then its summary.
        let summary = s.summary.as_deref().ok_or_else(|| {
            fail(format!(
                "the body is {} tokens (cap {BODY_CAP_TOKENS} for {}): add a frontmatter summary — it becomes the record, the file its source",
                est_tokens(&s.body),
                s.kind
            ))
        })?;
        let source_title = format!("{} — source", s.title);
        let (src, src_created) = learn_or_revise(
            caller,
            &opts.brain,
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
        let src = match src {
            Some(r) => r,
            None => find_titled(caller, &opts.brain, &source_title, "source")
                .await
                .map_err(fail)?,
        };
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
        let (sum, sum_created) = learn_or_revise(
            caller,
            &opts.brain,
            base(&s.title, &s.kind, summary, evidence),
            opts.update,
            &reason,
        )
        .await
        .map_err(fail)?;
        reports.push(ImportReport {
            file: s.rel.clone(),
            title: s.title.clone(),
            outcome: match (src_created || sum_created, &sum) {
                (true, _) => "layered",
                (false, Some(_)) => "updated",
                (false, None) => "exists",
            },
            refs: [Some(src), sum].into_iter().flatten().collect(),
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
}
