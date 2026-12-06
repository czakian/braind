//! Convergent braind-recorded hook-config operations (contract
//! plan/braind-hooks:01M8ZWZWS63X749WW7GEJHMKR8 rev 10).

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use brain_store::{CollectionSchema, FieldKind, FieldSpec};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::codex::{
    self, backup_once, io_err, load_manifest, payload_by_sha, plan_stage1_install,
    plan_stage1_uninstall, read, refused_err, remove_stage1_file, render_manifest, save_manifest,
    selected_hook_events, sha, stage_selected, write_atomic, Manifest, Opts, Stage1Act, Stage1Plan,
    BACKUP_SUFFIX, LOCK, MANIFEST,
};
use super::hooks::{self, HookEvent, ManagedSets, OwnedEntry, Planned, PlannedOwned};
use crate::client::McpClient;
use crate::config::Config;

pub const DEFAULT_OPS_BRAIN: &str = "hook-ops";
const COLLECTION: &str = "hook_ops";
const ABSENT: &str = "absent";
const MAX_ROW_BYTES: usize = 65_536;

pub fn hook_ops_schema() -> CollectionSchema {
    use FieldKind::{Boolean as B, String as S, Text as T};
    const FIELDS: &[(&str, FieldKind, bool, bool)] = &[
        ("harness", S, true, true),
        ("target", S, true, true),
        ("argv", T, true, false),
        ("op", S, true, true),
        ("stage", S, false, true),
        ("status", S, true, true),
        ("abandoned", B, true, true),
        ("reverts", S, false, true),
        ("parts", T, true, false),
        ("inverse", T, false, false),
        ("forward", T, false, false),
        ("trust_seen", T, false, false),
        ("summary", T, false, false),
    ];
    CollectionSchema {
        fields: FIELDS
            .iter()
            .map(|&(name, kind, required, indexed)| FieldSpec {
                name: name.into(),
                kind,
                required,
                indexed,
                project: false,
            })
            .collect(),
    }
}

// ── F3: Live-target binding ─────────────────────────────────────────────────

fn canonicalize_best(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| {
        let abs = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|d| d.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        };
        resolve_path(&abs, 0)
    })
}

fn resolve_path(path: &Path, depth: u8) -> PathBuf {
    let mut cur = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => cur.push(p.as_os_str()),
            Component::RootDir => cur.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                cur.pop();
            }
            Component::Normal(seg) => {
                cur.push(seg);
                if depth < 16
                    && fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink())
                {
                    if let Ok(link) = fs::read_link(&cur) {
                        let next = if link.is_absolute() {
                            link
                        } else {
                            cur.parent().unwrap_or(Path::new("/")).join(link)
                        };
                        cur = resolve_path(&next, depth + 1);
                    }
                }
            }
        }
    }
    fs::canonicalize(&cur).unwrap_or(cur)
}

/// Pure F3 predicate: live iff canonical target equals `passwd_home/.codex` (None -> all live).
pub fn is_live(target: &Path, passwd_home: Option<&Path>) -> bool {
    passwd_home.is_none_or(|h| canonicalize_best(target) == canonicalize_best(&h.join(".codex")))
}

fn lookup_passwd_home() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(v) = std::env::var_os("BRAIND_INSTALL_PASSWD_HOME") {
        return (!v.is_empty()).then(|| PathBuf::from(v));
    }
    let uid = fs::metadata("/proc/self").ok()?.uid();
    fs::read_to_string("/etc/passwd")
        .ok()?
        .lines()
        .find_map(|line| {
            let c: Vec<&str> = line.split(':').collect();
            (c.len() >= 6 && c[2].parse::<u32>().ok() == Some(uid) && !c[5].is_empty())
                .then(|| PathBuf::from(c[5]))
        })
}

pub(super) fn guard_live(
    target: &Path,
    unrecorded: bool,
    has_ops_brain: bool,
) -> Result<(), String> {
    if (unrecorded || has_ops_brain) && is_live(target, lookup_passwd_home().as_deref()) {
        let flag = if unrecorded {
            "--unrecorded"
        } else {
            "--ops-brain"
        };
        return Err(format!(
            "refusing {flag} on live target {}: live targets must be recorded in `{DEFAULT_OPS_BRAIN}`",
            target.display()
        ));
    }
    Ok(())
}

// ── F2: No foreign state ────────────────────────────────────────────────────

pub fn check_state_journalable(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let v: Value = serde_json::from_slice(bytes)
        .map_err(|e| format!("{} is not valid JSON ({e})", path.display()))?;
    if v["version"].as_u64() != Some(2) {
        return Ok(());
    }
    let refuse = || {
        format!(
            "legacy state {} records foreign registrations; braind never journals them. \
             Recover: `clients/codex/install.sh --uninstall-hooks`, then move any remaining {} aside, then re-run.",
            path.display(),
            path.display()
        )
    };
    if v.get("protected")
        .is_some_and(|p| !p.is_null() && !p.as_array().is_some_and(Vec::is_empty))
    {
        return Err(refuse());
    }
    if let Some(Value::Array(items)) = v.get("installed") {
        for item in items {
            let ok = item.as_object().is_some_and(|o| {
                o.keys()
                    .all(|k| matches!(k.as_str(), "script" | "stage" | "event" | "command"))
            });
            if !ok {
                return Err(refuse());
            }
        }
    }
    Ok(())
}

// ── Fault seam (dev/test builds only) & Row model ───────────────────────────

struct Fault {
    after: Option<usize>,
    writes: usize,
}

impl Fault {
    fn from_env() -> Self {
        #[cfg(debug_assertions)]
        let after = std::env::var("BRAIND_INSTALL_FAULT")
            .ok()
            .and_then(|s| s.strip_prefix("after:")?.parse().ok());
        #[cfg(not(debug_assertions))]
        let after = None;
        Fault { after, writes: 0 }
    }
    fn check_zero(&self) -> Result<(), String> {
        (self.after != Some(0))
            .then_some(())
            .ok_or_else(|| "injected fault after write 0".into())
    }
    fn step(&mut self) -> Result<(), String> {
        self.writes += 1;
        (self.after != Some(self.writes))
            .then_some(())
            .ok_or_else(|| format!("injected fault after write {}", self.writes))
    }
    fn fired(&self) -> bool {
        self.after.is_some_and(|k| self.writes >= k)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PartDigest {
    pre: String,
    planned: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    post: Option<String>,
}

impl PartDigest {
    fn new(pre: String, planned: String) -> Self {
        PartDigest {
            pre,
            planned,
            post: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", content = "text", rename_all = "snake_case")]
enum ForwardFile {
    Write(String),
    Remove,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct InverseData {
    manifest: Option<String>,
    hooks_state: Option<String>,
    hooks_file_existed: bool,
    hooks_entries: Vec<OwnedEntry>,
    hooks_whole_file: Option<String>,
    managed_commands: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    stop_managed_commands: Vec<String>,
    force: bool,
    exe: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct ForwardData {
    write_order: Vec<String>,
    manifest: Option<ForwardFile>,
    hooks_state: Option<ForwardFile>,
    not_restorable: Vec<String>,
}

#[derive(Clone, Debug)]
struct OpRow {
    id: String,
    harness: String,
    target: String,
    argv: Vec<String>,
    op: String,
    stage: Option<String>,
    status: String,
    abandoned: bool,
    reverts: Option<String>,
    parts: BTreeMap<String, PartDigest>,
    inverse: InverseData,
    forward: ForwardData,
    trust_seen: BTreeMap<String, Value>,
    summary: String,
}

fn jstr<T: Serialize>(v: &T) -> Result<String, String> {
    serde_json::to_string(v).map_err(|e| e.to_string())
}

fn parse_field<T: DeserializeOwned + Default>(
    key: &str,
    body: &Value,
    k: &str,
) -> Result<T, String> {
    match body[k].as_str() {
        Some(t) => serde_json::from_str(t).map_err(|e| format!("row {key} {k}: {e}")),
        None => Ok(T::default()),
    }
}

impl OpRow {
    fn to_body(&self) -> Result<Value, String> {
        let body = json!({
            "harness": self.harness, "target": self.target, "argv": jstr(&self.argv)?,
            "op": self.op, "stage": self.stage, "status": self.status,
            "abandoned": self.abandoned, "reverts": self.reverts,
            "parts": jstr(&self.parts)?, "inverse": jstr(&self.inverse)?,
            "forward": jstr(&self.forward)?, "trust_seen": jstr(&self.trust_seen)?,
            "summary": self.summary,
        });
        let size = serde_json::to_vec(&body).map_err(|e| e.to_string())?.len();
        if size > MAX_ROW_BYTES {
            return Err(format!(
                "op row exceeds {MAX_ROW_BYTES}-byte cap ({size} bytes); refusing"
            ));
        }
        Ok(body)
    }

    fn from_doc(key: String, body: &Value) -> Result<Self, String> {
        let req = |k: &str| {
            body[k]
                .as_str()
                .map(String::from)
                .ok_or_else(|| format!("row {key}: missing {k}"))
        };
        let opt = |k: &str| body[k].as_str().map(String::from);
        Ok(OpRow {
            harness: req("harness")?,
            target: req("target")?,
            argv: serde_json::from_str(&req("argv")?)
                .map_err(|e| format!("row {key} argv: {e}"))?,
            op: req("op")?,
            stage: opt("stage"),
            status: req("status")?,
            abandoned: body["abandoned"].as_bool().unwrap_or(false),
            reverts: opt("reverts"),
            parts: serde_json::from_str(&req("parts")?)
                .map_err(|e| format!("row {key} parts: {e}"))?,
            inverse: parse_field(&key, body, "inverse")?,
            forward: parse_field(&key, body, "forward")?,
            trust_seen: parse_field(&key, body, "trust_seen")?,
            summary: opt("summary").unwrap_or_default(),
            id: key,
        })
    }

    fn managed_sets(&self) -> ManagedSets {
        ManagedSets::from_vecs(
            &self.inverse.managed_commands,
            &self.inverse.stop_managed_commands,
        )
    }

    fn hook_events(&self) -> Vec<HookEvent> {
        let mut has2 = false;
        let mut has3 = false;
        for tok in self.stage.as_deref().unwrap_or("").split(',') {
            has2 |= tok == "2";
            has3 |= tok == "3";
        }
        let raw = if self.op == "uninstall" {
            [
                has3.then_some(HookEvent::Stop),
                has2.then_some(HookEvent::SessionStart),
            ]
        } else {
            [
                has2.then_some(HookEvent::SessionStart),
                has3.then_some(HookEvent::Stop),
            ]
        };
        raw.into_iter().flatten().collect()
    }
}

fn build_argv(args: &[String]) -> Vec<String> {
    ["braind", "install", "codex"]
        .into_iter()
        .map(String::from)
        .chain(args.iter().cloned())
        .collect()
}

fn format_argv(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            if a.chars().any(char::is_whitespace) {
                format!("'{}'", a.replace('\'', "'\\''"))
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn opt_utf8(bytes: Option<&[u8]>) -> Option<String> {
    bytes.map(|b| String::from_utf8_lossy(b).into_owned())
}

fn forward_from_opt(text: Option<String>) -> (String, ForwardFile) {
    match text {
        Some(t) => (sha(t.as_bytes()), ForwardFile::Write(t)),
        None => (ABSENT.into(), ForwardFile::Remove),
    }
}

fn apply_forward_file(path: &Path, fwd: Option<&ForwardFile>) -> Result<(), String> {
    match fwd {
        Some(ForwardFile::Write(t)) => write_atomic(path, t.as_bytes()),
        Some(ForwardFile::Remove) if path.exists() => {
            fs::remove_file(path).map_err(|e| io_err("remove", path, e))
        }
        _ => Ok(()),
    }
}

// ── Daemon client & `ops-init` ──────────────────────────────────────────────

fn braind_home() -> PathBuf {
    std::env::var_os("BRAIND_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(".braind"))
                .unwrap_or_else(|| ".braind".into())
        })
}

struct OpsClient {
    mcp: McpClient,
    brain: String,
}

impl OpsClient {
    async fn connect(brain: &str) -> Result<Self, String> {
        let home = braind_home();
        let mut mcp = McpClient::for_home(&home, &Config::load(&home)?)?;
        mcp.initialize().await?;
        Ok(OpsClient {
            mcp,
            brain: brain.into(),
        })
    }

    fn init_hint(&self) -> String {
        if self.brain == DEFAULT_OPS_BRAIN {
            "braind install ops-init".into()
        } else {
            format!("braind install ops-init --ops-brain {}", self.brain)
        }
    }

    async fn state(&mut self, mut args: Value) -> Result<Value, String> {
        args["brain"] = json!(self.brain);
        self.mcp.call("state", args).await
    }

    async fn ensure_collection(&mut self) -> Result<(), String> {
        let hint = self.init_hint();
        let resp = self
            .state(json!({ "op": "collections" }))
            .await
            .map_err(|e| {
                format!(
                    "collection {COLLECTION} is not declared in brain {} ({e}); run `{hint}`",
                    self.brain
                )
            })?;
        let Some(info) = resp["collections"]
            .as_array()
            .and_then(|a| a.iter().find(|c| c["name"] == COLLECTION))
        else {
            return Err(format!(
                "collection {COLLECTION} is not declared in brain {}; run `{hint}`",
                self.brain
            ));
        };
        let have: CollectionSchema = serde_json::from_value(info["schema"].clone())
            .map_err(|e| format!("invalid {COLLECTION} schema in {}: {e}", self.brain))?;
        if have != hook_ops_schema() {
            return Err(format!(
                "collection {COLLECTION} in brain {} has an incompatible schema; refusing",
                self.brain
            ));
        }
        Ok(())
    }

    async fn put(&mut self, row: &OpRow) -> Result<(), String> {
        let body = row.to_body()?;
        self.state(json!({ "op": "put", "collection": COLLECTION, "key": row.id, "body": body }))
            .await
            .map(|_| ())
    }

    async fn get(&mut self, key: &str) -> Result<OpRow, String> {
        let doc = self
            .state(json!({ "op": "get", "collection": COLLECTION, "key": key }))
            .await?;
        OpRow::from_doc(key.into(), &doc["body"])
    }

    async fn list_for_target(
        &mut self,
        target: &str,
        status: Option<&str>,
    ) -> Result<Vec<OpRow>, String> {
        let mut filters = vec![json!({ "field": "target", "op": "eq", "value": target })];
        if let Some(st) = status {
            filters.push(json!({ "field": "status", "op": "eq", "value": st }));
        }
        let resp = self
            .state(
                json!({ "op": "list", "collection": COLLECTION, "where": filters, "limit": 500 }),
            )
            .await?;
        let mut rows: Vec<OpRow> = resp["documents"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| {
                d["key"]
                    .as_str()
                    .map(|k| OpRow::from_doc(k.into(), &d["body"]))
            })
            .collect::<Result<_, _>>()?;
        rows.sort_by(|a, b| b.id.cmp(&a.id));
        Ok(rows)
    }

    async fn adopt_or_refuse_begun(
        &mut self,
        target: &str,
        argv: &[String],
    ) -> Result<Option<OpRow>, String> {
        let Some(row) = self
            .list_for_target(target, Some("begun"))
            .await?
            .into_iter()
            .next()
        else {
            return Ok(None);
        };
        if row.argv != argv {
            return Err(format!(
                "unfinished op {}: re-run `{}`",
                row.id,
                format_argv(&row.argv)
            ));
        }
        Ok(Some(row))
    }
}

pub async fn ops_init(args: &[String]) -> Result<(), String> {
    let mut brain = DEFAULT_OPS_BRAIN.to_string();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--ops-brain" {
            brain = it
                .next()
                .cloned()
                .filter(|s| !s.is_empty())
                .ok_or("--ops-brain requires a brain name")?;
        } else {
            return Err(format!(
                "unknown argument {a:?}\nusage: braind install ops-init [--ops-brain <B>]"
            ));
        }
    }
    let mut client = OpsClient::connect(&brain).await?;
    client
        .mcp
        .call("attach", json!({ "brains": [&brain], "create": true, "description": "Hook-config operation log" }))
        .await?;
    let resp = client.state(json!({ "op": "collections" })).await?;
    let want = hook_ops_schema();
    if let Some(info) = resp["collections"]
        .as_array()
        .and_then(|a| a.iter().find(|c| c["name"] == COLLECTION))
    {
        let have: CollectionSchema = serde_json::from_value(info["schema"].clone())
            .map_err(|e| format!("invalid stored schema for {COLLECTION}: {e}"))?;
        if have == want {
            println!("ops-init: {brain}:{COLLECTION} already initialized");
            return Ok(());
        }
        return Err(format!("collection {COLLECTION} in brain {brain} already exists with a different schema; refusing"));
    }
    client
        .state(json!({ "op": "declare", "collection": COLLECTION,
                       "description": "Convergent hook-config operations journal", "schema": want }))
        .await?;
    println!("ops-init: declared {brain}:{COLLECTION}");
    Ok(())
}

// ── Observation, trust_seen, classification ─────────────────────────────────

fn observe_part(home: &Path, part: &str, managed: &ManagedSets) -> Result<String, String> {
    if part == "hooks.json" {
        Ok(hooks::slice_digest(&hooks::observe_slice(
            read(&home.join("hooks.json"))?.as_deref(),
            managed,
        )?))
    } else {
        Ok(read(&home.join(part))?
            .map(|b| sha(&b))
            .unwrap_or_else(|| ABSENT.into()))
    }
}

fn is_partial_manifest(home: &Path, row: &OpRow) -> bool {
    let Ok(Some(cur_bytes)) = read(&home.join(MANIFEST)) else {
        return false;
    };
    let Ok(cur) = serde_json::from_slice::<Manifest>(&cur_bytes) else {
        return false;
    };
    let pre: Manifest = row
        .inverse
        .manifest
        .as_deref()
        .and_then(|t| serde_json::from_str(t).ok())
        .unwrap_or_default();
    let planned: Manifest = match &row.forward.manifest {
        Some(ForwardFile::Write(t)) => serde_json::from_str(t).unwrap_or_default(),
        _ => Manifest::default(),
    };
    cur.files
        .keys()
        .chain(pre.files.keys())
        .chain(planned.files.keys())
        .all(|k| cur.files.get(k) == pre.files.get(k) || cur.files.get(k) == planned.files.get(k))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PartState {
    AtPlanned,
    AtPre,
    PartialManifest,
    ThirdValue,
}

fn classify(
    home: &Path,
    row: &OpRow,
    part: &str,
    pd: &PartDigest,
) -> Result<(PartState, String), String> {
    let obs = observe_part(home, part, &row.managed_sets())?;
    let st = if obs == pd.planned {
        PartState::AtPlanned
    } else if obs == pd.pre {
        PartState::AtPre
    } else if part == MANIFEST && is_partial_manifest(home, row) {
        PartState::PartialManifest
    } else {
        PartState::ThirdValue
    };
    Ok((st, obs))
}

fn event_snake(event: &str) -> String {
    event
        .chars()
        .enumerate()
        .fold(String::new(), |mut out, (i, ch)| {
            if ch.is_uppercase() && i > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            out
        })
}

/// Read ONLY `hooks.state[K]` for this op's own `(event, g, h)` slots; never writes config.toml.
fn read_trust_seen(home: &Path, slots: &[(String, usize, usize)]) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    let Some(state) = (!slots.is_empty())
        .then(|| fs::read_to_string(home.join("config.toml")).ok())
        .flatten()
        .and_then(|t| t.parse::<toml::Table>().ok())
        .and_then(|t| {
            t.get("hooks")?
                .as_table()?
                .get("state")?
                .as_table()
                .cloned()
        })
    else {
        return out;
    };
    let mut bases = vec![canonicalize_best(home).join("hooks.json")];
    if home.join("hooks.json") != bases[0] {
        bases.push(home.join("hooks.json"));
    }
    for (event, g, h) in slots {
        let ev = event_snake(event);
        for base in &bases {
            let k = format!("{}:{ev}:{g}:{h}", base.display());
            if let Some(jv) = state.get(&k).and_then(|v| serde_json::to_value(v).ok()) {
                out.insert(k, jv);
            }
        }
    }
    out
}

fn slots_of_hooks(home: &Path, row: &OpRow) -> Vec<(String, usize, usize)> {
    let mut set: Vec<_> = row
        .inverse
        .hooks_entries
        .iter()
        .map(|e| (e.event.clone(), e.g, e.h))
        .collect();
    if let Ok(Some(bytes)) = read(&home.join("hooks.json")) {
        for e in hooks::observe_slice(Some(&bytes), &row.managed_sets()).unwrap_or_default() {
            set.push((e.event, e.g, e.h));
        }
    }
    set.sort();
    set.dedup();
    set
}

fn lock_if_present(home: &Path) -> Result<Option<fs::File>, String> {
    home.join(LOCK)
        .exists()
        .then(|| codex::lock(home))
        .transpose()
}

fn ensure_lock(home: &Path, lock: &mut Option<fs::File>) -> Result<(), String> {
    if lock.is_none() {
        *lock = Some(codex::lock(home)?);
    }
    Ok(())
}

// ── Plan construction for install / uninstall ───────────────────────────────

struct BuiltPlan {
    row: OpRow,
    s1: Option<Stage1Plan>,
    s2: Option<hooks::Plan>,
}

fn build_install_or_uninstall(home: &Path, o: &Opts, args: &[String]) -> Result<BuiltPlan, String> {
    let (sel1, sel2, sel3) = (
        stage_selected(o, 1),
        stage_selected(o, 2),
        stage_selected(o, 3),
    );
    let events = selected_hook_events(o);
    let state_path = home.join(hooks::STATE);
    if !events.is_empty() {
        if let Some(b) = read(&state_path)? {
            check_state_journalable(&state_path, &b)?;
        }
    }
    let s2 = if !events.is_empty() {
        Some(if o.uninstall {
            hooks::plan_uninstall_events(home, &events, o.exe.as_deref())?
        } else {
            hooks::plan_install_events(home, &events, o.exe.as_deref())?
        })
    } else {
        None
    };
    let s1 = if sel1 {
        let p = if o.uninstall {
            plan_stage1_uninstall(home, false)?
        } else {
            plan_stage1_install(home, o.force, false)?
        };
        if !p.refused.is_empty() {
            return Err(refused_err(&p.refused));
        }
        Some(p)
    } else {
        None
    };

    let mut parts = BTreeMap::new();
    let mut inverse = InverseData {
        force: o.force,
        exe: o.exe.as_ref().map(|p| p.to_string_lossy().into_owned()),
        ..Default::default()
    };
    let mut forward = ForwardData::default();
    let (mut stages, mut s1_order, mut s2_order, mut trust_slots) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());

    if let Some(hp) = &s2 {
        if sel2 {
            stages.push("2");
            inverse.managed_commands =
                hooks::managed_commands_for(home, HookEvent::SessionStart, o.exe.as_deref())?;
        }
        if sel3 {
            stages.push("3");
            inverse.stop_managed_commands =
                hooks::managed_commands_for(home, HookEvent::Stop, o.exe.as_deref())?;
        }
        let managed =
            ManagedSets::from_vecs(&inverse.managed_commands, &inverse.stop_managed_commands);
        let pre_hooks = read(hp.target())?;
        let pre_entries = hooks::observe_slice(pre_hooks.as_deref(), &managed)?;
        trust_slots.extend(pre_entries.iter().map(|e| (e.event.clone(), e.g, e.h)));
        let pre_d = hooks::slice_digest(&pre_entries);
        inverse.hooks_file_existed = hp.existed();
        inverse.hooks_entries = pre_entries;
        match hp.planned_file() {
            Planned::Keep => {}
            Planned::Write(t) => {
                let post_e = hooks::observe_slice(Some(t.as_bytes()), &managed)?;
                trust_slots.extend(post_e.iter().map(|e| (e.event.clone(), e.g, e.h)));
                parts.insert(
                    "hooks.json".into(),
                    PartDigest::new(pre_d, hooks::slice_digest(&post_e)),
                );
                s2_order.push("hooks.json".into());
            }
            Planned::Remove => {
                inverse.hooks_whole_file = opt_utf8(pre_hooks.as_deref());
                parts.insert(
                    "hooks.json".into(),
                    PartDigest::new(pre_d, hooks::slice_digest(&[])),
                );
                s2_order.push("hooks.json".into());
            }
        }
        let pre_st = read(hp.state_path())?;
        inverse.hooks_state = opt_utf8(pre_st.as_deref());
        let pre_st_d = pre_st.as_deref().map(sha).unwrap_or_else(|| ABSENT.into());
        let state_target = match hp.planned_state() {
            Planned::Keep => None,
            Planned::Write(t) => Some(Some(t.to_string())),
            Planned::Remove => Some(None),
        };
        if let Some(opt_t) = state_target {
            let (planned_d, fwd) = forward_from_opt(opt_t);
            forward.hooks_state = Some(fwd);
            parts.insert(hooks::STATE.into(), PartDigest::new(pre_st_d, planned_d));
            s2_order.push(hooks::STATE.into());
        }
    }

    if let Some(p1) = &s1 {
        stages.push("1");
        inverse.manifest = p1.pre_manifest.clone();
        for step in &p1.steps {
            parts.insert(
                step.rel.clone(),
                PartDigest::new(
                    step.pre.clone().unwrap_or_else(|| ABSENT.into()),
                    step.planned.clone().unwrap_or_else(|| ABSENT.into()),
                ),
            );
            s1_order.push(step.rel.clone());
        }
        if p1.manifest_mutates {
            let pre_d = p1
                .pre_manifest
                .as_deref()
                .map(|t| sha(t.as_bytes()))
                .unwrap_or_else(|| ABSENT.into());
            let (planned_d, fwd) = forward_from_opt(p1.planned_manifest.clone());
            forward.manifest = Some(fwd);
            parts.insert(MANIFEST.into(), PartDigest::new(pre_d, planned_d));
            s1_order.push(MANIFEST.into());
        }
    }

    if o.uninstall {
        forward.write_order.append(&mut s2_order);
        forward.write_order.append(&mut s1_order);
    } else {
        forward.write_order.append(&mut s1_order);
        forward.write_order.append(&mut s2_order);
    }
    stages.sort();
    trust_slots.sort();
    trust_slots.dedup();
    let op_name = if o.uninstall { "uninstall" } else { "install" };
    let stage_str = (!stages.is_empty()).then(|| stages.join(","));
    let row = OpRow {
        id: ulid::Ulid::new().to_string(),
        harness: "codex".into(),
        target: canonicalize_best(home).to_string_lossy().into_owned(),
        argv: build_argv(args),
        op: op_name.into(),
        stage: stage_str.clone(),
        status: "begun".into(),
        abandoned: false,
        reverts: None,
        parts,
        inverse,
        forward,
        trust_seen: read_trust_seen(home, &trust_slots),
        summary: format!(
            "{op_name} codex stage {}",
            stage_str.as_deref().unwrap_or("none")
        ),
    };
    Ok(BuiltPlan { row, s1, s2 })
}

// ── Shared write / settle executor ──────────────────────────────────────────

async fn execute_parts(
    home: &Path,
    client: Option<&mut OpsClient>,
    row: &mut OpRow,
    mut pre_s1: Option<Stage1Plan>,
    mut pre_s2: Option<hooks::Plan>,
    mut pre_revert_hooks: Option<PlannedOwned>,
    lock: &mut Option<fs::File>,
) -> Result<bool, String> {
    if let Some(p1) = &pre_s1 {
        p1.msgs.iter().for_each(|m| println!("{m}"));
    }
    if let Some(p2) = &pre_s2 {
        p2.msgs()
            .iter()
            .for_each(|(st, m)| println!("stage {st}: {m}"));
    }

    let mut states = BTreeMap::new();
    for (part, pd) in &row.parts {
        let (st, obs) = classify(home, row, part, pd)?;
        if st == PartState::ThirdValue {
            return Err(format!(
                "part {part} drifted during unfinished op {} (observed {obs}, expected pre {} or planned {}); \
                 inspect and run `braind install codex --abandon {}`",
                row.id, pd.pre, pd.planned, row.id
            ));
        }
        states.insert(part.clone(), st);
    }

    let mut fault = Fault::from_env();
    fault.check_zero()?;
    let mut live_manifest = load_manifest(home).unwrap_or_default();
    let (mut stage1_touched, mut manifest_written, mut hooks_changed) = (false, false, false);
    let write_order = row.forward.write_order.clone();
    let managed = row.managed_sets();
    let orig_for_revert = if row.op == "revert" && pre_revert_hooks.is_none() {
        match (client, row.reverts.as_deref()) {
            (Some(c), Some(rid)) => Some(c.get(rid).await?),
            _ => None,
        }
    } else {
        None
    };

    let run_res: Result<(), String> = (|| {
        for part in &write_order {
            if states.get(part).copied() == Some(PartState::AtPlanned) {
                continue;
            }
            ensure_lock(home, lock)?;
            let pd = row.parts[part].clone();
            if part == MANIFEST {
                apply_forward_file(&home.join(MANIFEST), row.forward.manifest.as_ref())?;
                manifest_written = true;
                fault.step()?;
            } else if part == hooks::STATE {
                apply_forward_file(&home.join(hooks::STATE), row.forward.hooks_state.as_ref())?;
                fault.step()?;
            } else if part == "hooks.json" {
                let target = home.join("hooks.json");
                let expect_sha = read(&target)?.map(|b| sha(&b));
                let (action, existed) = resolve_hooks_action(
                    home,
                    row,
                    &pd,
                    &managed,
                    pre_s2.take(),
                    pre_revert_hooks.take(),
                    orig_for_revert.as_ref(),
                    expect_sha.is_some(),
                )?;
                if read(&target)?.map(|b| sha(&b)) != expect_sha {
                    return Err("hooks.json changed concurrently before write; refusing".into());
                }
                match action {
                    PlannedOwned::Keep => {}
                    PlannedOwned::Write(t) => {
                        if existed && row.op != "revert" {
                            backup_once(&target, hooks::BACKUP_SUFFIX)?;
                        }
                        write_atomic(&target, t.as_bytes())?;
                        hooks_changed = true;
                        fault.step()?;
                    }
                    PlannedOwned::Remove => {
                        if target.exists() {
                            fs::remove_file(&target).map_err(|e| io_err("remove", &target, e))?;
                        }
                        hooks_changed = true;
                        fault.step()?;
                    }
                }
            } else {
                let dest = home.join(part);
                if pd.planned == ABSENT {
                    remove_stage1_file(home, part)?;
                    live_manifest.files.remove(part);
                } else {
                    let bytes = payload_by_sha(&pd.planned).ok_or_else(|| {
                        format!("cannot write {part}: planned digest {} is not in this binary's payload", pd.planned)
                    })?;
                    let need_bak = pre_s1
                        .as_ref()
                        .and_then(|p| p.steps.iter().find(|s| s.rel == *part))
                        .is_some_and(|s| matches!(s.act, Stage1Act::ForceReplace(_)))
                        || (row.inverse.force && dest.exists());
                    if need_bak {
                        backup_once(&dest, BACKUP_SUFFIX)?;
                    }
                    write_atomic(&dest, bytes)?;
                    live_manifest.files.insert(part.clone(), pd.planned.clone());
                }
                stage1_touched = true;
                fault.step()?;
            }
        }
        let _ = pre_s1.take();
        Ok(())
    })();

    if let Err(e) = run_res {
        if !fault.fired() && stage1_touched && !manifest_written && row.parts.contains_key(MANIFEST)
        {
            let _ = save_manifest(home, &live_manifest);
        }
        return Err(e);
    }
    for (part, pd) in &mut row.parts {
        pd.post = Some(observe_part(home, part, &managed)?);
    }
    row.trust_seen = read_trust_seen(home, &slots_of_hooks(home, row));
    row.status = "done".into();
    Ok(hooks_changed)
}

#[allow(clippy::too_many_arguments)]
fn resolve_hooks_action(
    home: &Path,
    row: &mut OpRow,
    pd: &PartDigest,
    managed: &ManagedSets,
    pre_s2: Option<hooks::Plan>,
    pre_revert: Option<PlannedOwned>,
    orig: Option<&OpRow>,
    cur_exists: bool,
) -> Result<(PlannedOwned, bool), String> {
    let target = home.join("hooks.json");
    let to_owned = |p: Planned<'_>| match p {
        Planned::Keep => PlannedOwned::Keep,
        Planned::Write(t) => PlannedOwned::Write(t.into()),
        Planned::Remove => PlannedOwned::Remove,
    };
    if let Some(hp) = pre_s2 {
        return Ok((to_owned(hp.planned_file()), hp.existed()));
    }
    if let Some(act) = pre_revert {
        return Ok((act, cur_exists));
    }
    if row.op == "revert" {
        let orig = orig.ok_or("cannot re-plan revert hooks.json without original row")?;
        let mset = managed.union(&orig.managed_sets());
        let act = hooks::plan_revert_hooks(
            home,
            orig.inverse.hooks_file_existed,
            orig.inverse.hooks_whole_file.as_deref(),
            &orig.inverse.hooks_entries,
            &mset,
        )?;
        check_slice(&act, &target, managed, &pd.planned)?;
        return Ok((act, cur_exists));
    }
    let events = row.hook_events();
    let exe = row.inverse.exe.as_deref().map(Path::new);
    let hp = if row.op == "uninstall" {
        hooks::plan_uninstall_events(home, &events, exe)?
    } else {
        hooks::plan_install_events(home, &events, exe)?
    };
    let act = to_owned(hp.planned_file());
    check_slice(&act, &target, managed, &pd.planned)?;
    let cur = read(&target)?;
    row.inverse.hooks_file_existed = hp.existed();
    row.inverse.hooks_entries = hooks::observe_slice(cur.as_deref(), managed)?;
    row.inverse.hooks_whole_file = matches!(act, PlannedOwned::Remove)
        .then(|| opt_utf8(cur.as_deref()))
        .flatten();
    Ok((act, hp.existed()))
}

fn planned_slice_digest(
    act: &PlannedOwned,
    target: &Path,
    managed: &ManagedSets,
) -> Result<String, String> {
    match act {
        PlannedOwned::Write(t) => Ok(hooks::slice_digest(&hooks::observe_slice(
            Some(t.as_bytes()),
            managed,
        )?)),
        PlannedOwned::Remove => Ok(hooks::slice_digest(&[])),
        PlannedOwned::Keep => Ok(hooks::slice_digest(&hooks::observe_slice(
            read(target)?.as_deref(),
            managed,
        )?)),
    }
}

fn check_slice(
    act: &PlannedOwned,
    target: &Path,
    managed: &ManagedSets,
    want: &str,
) -> Result<(), String> {
    let got = planned_slice_digest(act, target, managed)?;
    (got == want).then_some(()).ok_or_else(|| {
        format!("re-planned hooks.json slice ({got}) does not match row planned ({want})")
    })
}

// ── Entry points: recorded, offline, abandon, revert ────────────────────────

pub(super) async fn run_recorded(home: &Path, o: &Opts, args: &[String]) -> Result<(), String> {
    let mut client =
        OpsClient::connect(o.ops_brain.as_deref().unwrap_or(DEFAULT_OPS_BRAIN)).await?;
    client.ensure_collection().await?;
    let mut lock = lock_if_present(home)?;
    let target = canonicalize_best(home).to_string_lossy().into_owned();
    let argv = build_argv(args);

    if let Some(mut row) = client.adopt_or_refuse_begun(&target, &argv).await? {
        execute_parts(
            home,
            Some(&mut client),
            &mut row,
            None,
            None,
            None,
            &mut lock,
        )
        .await?;
        client.put(&row).await?;
        println!("op: {} (settled)", row.id);
        if o.hooks {
            hooks::trust_step(home);
        }
        return Ok(());
    }
    if o.uninstall && !home.exists() {
        println!("{} does not exist; nothing to uninstall", home.display());
        return Ok(());
    }
    let built = build_install_or_uninstall(home, o, args)?;
    let mut row = built.row;
    if row.parts.is_empty() {
        if let Some(p1) = &built.s1 {
            p1.msgs.iter().for_each(|m| println!("{m}"));
        }
        if let Some(p2) = &built.s2 {
            p2.msgs()
                .iter()
                .for_each(|(st, m)| println!("stage {st}: {m}"));
        }
        if o.hooks && !o.uninstall {
            hooks::trust_step(home);
        }
        return Ok(());
    }
    client.put(&row).await?;
    execute_parts(
        home,
        Some(&mut client),
        &mut row,
        built.s1,
        built.s2,
        None,
        &mut lock,
    )
    .await?;
    client.put(&row).await?;
    println!("op: {}", row.id);
    if o.hooks {
        hooks::trust_step(home);
    }
    Ok(())
}

pub(super) async fn run_offline_uninstall(
    home: &Path,
    o: &Opts,
    args: &[String],
) -> Result<(), String> {
    if !home.exists() {
        println!("{} does not exist; nothing to uninstall", home.display());
        return Ok(());
    }
    let mut lock = lock_if_present(home)?;
    let built = build_install_or_uninstall(home, o, args)?;
    let mut row = built.row;
    execute_parts(home, None, &mut row, built.s1, built.s2, None, &mut lock).await?;
    let mut out = row.to_body()?;
    out["key"] = json!(row.id);
    println!(
        "{}",
        serde_json::to_string_pretty(&out).expect("serializes")
    );
    Ok(())
}

pub(super) async fn run_abandon(home: &Path, o: &Opts, op_id: &str) -> Result<(), String> {
    let mut client =
        OpsClient::connect(o.ops_brain.as_deref().unwrap_or(DEFAULT_OPS_BRAIN)).await?;
    client.ensure_collection().await?;
    let _lock = lock_if_present(home)?;
    let target = canonicalize_best(home).to_string_lossy().into_owned();
    let mut row = client.get(op_id).await?;
    if row.target != target {
        return Err(format!(
            "op {op_id} targets {}, not {target}; refusing",
            row.target
        ));
    }
    if row.status != "begun" {
        return Err(format!("op {op_id} is already {}", row.status));
    }
    let (mut has_third, mut observed) = (false, BTreeMap::new());
    for (part, pd) in &row.parts {
        let (st, obs) = classify(home, &row, part, pd)?;
        has_third |= st == PartState::ThirdValue;
        observed.insert(part.clone(), obs);
    }
    if !has_third {
        return Err(format!(
            "op {op_id} has no drifted (third-value) part; settle it by re-running `{}`",
            format_argv(&row.argv)
        ));
    }
    for (part, pd) in &mut row.parts {
        pd.post = observed.remove(part);
    }
    row.status = "done".into();
    row.abandoned = true;
    row.trust_seen = read_trust_seen(home, &slots_of_hooks(home, &row));
    row.summary = format!("abandoned: {}", row.summary);
    client.put(&row).await?;
    println!("op: {} (abandoned)", row.id);
    Ok(())
}

pub(super) async fn run_revert(
    home: &Path,
    o: &Opts,
    args: &[String],
    op_id: &str,
) -> Result<(), String> {
    let mut client =
        OpsClient::connect(o.ops_brain.as_deref().unwrap_or(DEFAULT_OPS_BRAIN)).await?;
    client.ensure_collection().await?;
    let mut lock = lock_if_present(home)?;
    let target = canonicalize_best(home).to_string_lossy().into_owned();
    let argv = build_argv(args);

    if let Some(mut row) = client.adopt_or_refuse_begun(&target, &argv).await? {
        let ch = execute_parts(
            home,
            Some(&mut client),
            &mut row,
            None,
            None,
            None,
            &mut lock,
        )
        .await?;
        client.put(&row).await?;
        print_revert_footer(home, &row, ch);
        return Ok(());
    }

    let orig = client.get(op_id).await?;
    if orig.target != target {
        return Err(format!(
            "op {op_id} targets {}, not {target}; refusing",
            orig.target
        ));
    }
    if orig.status != "done" {
        return Err(format!("op {op_id} is not done (status: {})", orig.status));
    }
    if orig.op == "revert" {
        return Err(format!("cannot revert a revert operation ({op_id})"));
    }
    if orig.abandoned {
        return Err(format!("cannot revert abandoned operation {op_id}"));
    }

    let orig_managed = orig.managed_sets();
    let mut obs_map = BTreeMap::new();
    let mut all_at_pre = true;
    for (part, pd) in &orig.parts {
        let obs = observe_part(home, part, &orig_managed)?;
        all_at_pre &= obs == pd.pre;
        obs_map.insert(part.clone(), obs);
    }
    if all_at_pre {
        println!("revert {op_id}: every part is already at pre; nothing to do");
        return Ok(());
    }

    let history = client.list_for_target(&target, None).await?;
    for (part, pd) in &orig.parts {
        let (obs, expect) = (&obs_map[part], pd.post.as_deref().unwrap_or(&pd.planned));
        if obs != expect {
            let newest = history
                .iter()
                .find(|r| r.parts.contains_key(part))
                .map(|r| format!("{} ({})", r.id, r.op))
                .unwrap_or_else(|| op_id.into());
            return Err(format!(
                "cannot revert {op_id}: part {part} changed (expected {expect}, observed {obs}); \
                 newest row touching {part}: {newest} — revert that first"
            ));
        }
    }

    let mut parts = BTreeMap::new();
    let mut forward = ForwardData::default();
    let mut inverse = InverseData {
        managed_commands: orig.inverse.managed_commands.clone(),
        stop_managed_commands: orig.inverse.stop_managed_commands.clone(),
        ..Default::default()
    };
    let mut revert_hooks_plan = None;

    for (rel, pd) in &orig.parts {
        if rel == MANIFEST || rel == "hooks.json" || rel == hooks::STATE {
            continue;
        }
        if pd.pre == ABSENT || payload_by_sha(&pd.pre).is_some() {
            parts.insert(
                rel.clone(),
                PartDigest::new(obs_map[rel].clone(), pd.pre.clone()),
            );
            forward.write_order.push(rel.clone());
        } else {
            forward.not_restorable.push(rel.clone());
        }
    }
    if orig.parts.contains_key(MANIFEST) {
        inverse.manifest = opt_utf8(read(&home.join(MANIFEST))?.as_deref());
        let target_manifest = match &orig.inverse.manifest {
            None => None,
            Some(t) if forward.not_restorable.is_empty() => Some(t.clone()),
            Some(t) => {
                let mut m: Manifest = serde_json::from_str(t).unwrap_or_default();
                forward.not_restorable.iter().for_each(|nr| {
                    m.files.remove(nr);
                });
                render_manifest(&m)
            }
        };
        let (planned_d, fwd) = forward_from_opt(target_manifest);
        forward.manifest = Some(fwd);
        parts.insert(
            MANIFEST.into(),
            PartDigest::new(obs_map[MANIFEST].clone(), planned_d),
        );
        forward.write_order.push(MANIFEST.into());
    }
    if orig.parts.contains_key("hooks.json") {
        let cur_hooks = read(&home.join("hooks.json"))?;
        inverse.hooks_file_existed = cur_hooks.is_some();
        inverse.hooks_entries = hooks::observe_slice(cur_hooks.as_deref(), &orig_managed)?;
        let act = hooks::plan_revert_hooks(
            home,
            orig.inverse.hooks_file_existed,
            orig.inverse.hooks_whole_file.as_deref(),
            &orig.inverse.hooks_entries,
            &orig_managed,
        )?;
        let planned_d = planned_slice_digest(&act, &home.join("hooks.json"), &orig_managed)?;
        if !matches!(act, PlannedOwned::Keep) {
            parts.insert(
                "hooks.json".into(),
                PartDigest::new(obs_map["hooks.json"].clone(), planned_d),
            );
            forward.write_order.push("hooks.json".into());
            revert_hooks_plan = Some(act);
        }
    }
    if orig.parts.contains_key(hooks::STATE) {
        inverse.hooks_state = opt_utf8(read(&home.join(hooks::STATE))?.as_deref());
        let (planned_d, fwd) = forward_from_opt(orig.inverse.hooks_state.clone());
        forward.hooks_state = Some(fwd);
        parts.insert(
            hooks::STATE.into(),
            PartDigest::new(obs_map[hooks::STATE].clone(), planned_d),
        );
        forward.write_order.push(hooks::STATE.into());
    }

    let mut trust_slots: Vec<_> = orig
        .inverse
        .hooks_entries
        .iter()
        .chain(&inverse.hooks_entries)
        .map(|e| (e.event.clone(), e.g, e.h))
        .collect();
    trust_slots.sort();
    trust_slots.dedup();
    let summary = if forward.not_restorable.is_empty() {
        format!("revert {op_id}")
    } else {
        format!(
            "revert {op_id} (not restorable: {})",
            forward.not_restorable.join(", ")
        )
    };
    let mut row = OpRow {
        id: ulid::Ulid::new().to_string(),
        harness: "codex".into(),
        target,
        argv,
        op: "revert".into(),
        stage: orig.stage.clone(),
        status: "begun".into(),
        abandoned: false,
        reverts: Some(op_id.into()),
        parts,
        inverse,
        forward,
        trust_seen: read_trust_seen(home, &trust_slots),
        summary,
    };

    client.put(&row).await?;
    let ch = execute_parts(
        home,
        Some(&mut client),
        &mut row,
        None,
        None,
        revert_hooks_plan,
        &mut lock,
    )
    .await?;
    client.put(&row).await?;
    print_revert_footer(home, &row, ch);
    Ok(())
}

fn print_revert_footer(home: &Path, row: &OpRow, hooks_changed: bool) {
    for nr in &row.forward.not_restorable {
        println!("revert: not restorable (not in running binary payload): {nr}");
    }
    println!("op: {}", row.id);
    if hooks_changed
        && read(&home.join("hooks.json"))
            .ok()
            .flatten()
            .and_then(|b| hooks::observe_slice(Some(&b), &row.managed_sets()).ok())
            .is_some_and(|s| !s.is_empty())
    {
        hooks::trust_step(home);
    }
}

#[cfg(test)]
mod tests;
