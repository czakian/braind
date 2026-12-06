//! Stage 2 of `braind install codex`: the SessionStart registration in
//! `$CODEX_HOME/hooks.json` (contract plan/braind-hooks:01M8ZTH4TFBPZ2S3RCKP1R6CEE
//! rev 5). The registration is one group whose command is M, the shell-quoted
//! canonical path of this binary plus ` hook session-start --harness codex`.
//! Ownership is by exact command identity: the MANAGED SET is M, the commands
//! the state file recorded, and a v2 shell-installer's recorded commands. Only
//! SessionStart is inspected; foreign keys, groups and fields keep value and
//! order (a local ordered-JSON enum over `indexmap`; serde_json's
//! `preserve_order` stays off). Every refusal is decided in a read-only plan,
//! before any write, so hooks.json and the state file stay byte-identical.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::codex::{backup_once, io_err, read, sha, write_atomic};

pub(super) const STATE: &str = ".braind-codex-hooks-state.json";
pub(super) const BACKUP_SUFFIX: &str = ".bak-braind-hooks";
const SUBCOMMAND: &str = " hook session-start --harness codex";
/// The description the shell installer shipped at 07414d0 and the one in
/// clients/codex/hooks/hooks.json@7e4f223: the only descriptions that count
/// as installer scaffolding when deciding whether to delete a created file.
const LEGACY_07414D0_DESCRIPTION: &str = include_str!("descriptions/legacy_07414d0.txt");
const DESCRIPTION_7E4F223: &str = include_str!("descriptions/hooks_7e4f223.txt");

type Map = IndexMap<String, J>;

/// JSON that round-trips key order (an untagged enum over an `IndexMap`).
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum J {
    Null(()),
    Bool(bool),
    Num(serde_json::Number),
    Str(String),
    Arr(Vec<J>),
    Obj(Map),
}

impl J {
    fn obj(&self) -> Option<&Map> {
        let J::Obj(m) = self else { return None };
        Some(m)
    }
    fn str(&self) -> Option<&str> {
        let J::Str(s) = self else { return None };
        Some(s)
    }
}

fn group_with(entries: Vec<J>) -> J {
    J::Obj(Map::from([("hooks".to_string(), J::Arr(entries))]))
}

/// The registration this installer owns: `{"hooks":[{"type":"command","command":c}]}`.
fn owned_group(command: &str) -> J {
    group_with(vec![J::Obj(Map::from([
        ("type".to_string(), J::Str("command".into())),
        ("command".to_string(), J::Str(command.into())),
    ]))])
}

fn render(doc: &J) -> String {
    serde_json::to_string_pretty(doc).expect("JSON values serialize") + "\n"
}

#[derive(Serialize)]
struct StateV3<'a> {
    version: u8,
    created_hooks_json: bool,
    /// sha256 of the hooks.json bytes braind last wrote; null = no continuity.
    installed_sha256: Option<String>,
    commands: [&'a str; 1],
}

/// What the state file says about stage 2 (absent: nothing recorded).
#[derive(Default)]
struct State {
    present: bool,
    /// hooks.json did not exist before the installer created it.
    created: bool,
    /// Continuity: the hex sha256 of the hooks.json bytes braind last wrote.
    installed_sha256: Option<String>,
    commands: Vec<String>,
    /// A prior stage-2 install is on record (v3, or a v2 with installed
    /// commands); a v2 settled retirement owns nothing.
    recorded: bool,
}

fn load_state(home: &Path) -> Result<State, String> {
    let path = home.join(STATE);
    let Some(bytes) = read(&path)? else {
        return Ok(State::default());
    };
    let bad = |why: &str| {
        format!(
            "{} is not a recognised stage-2 ownership record ({why}); repair or remove it, then rerun",
            path.display()
        )
    };
    let v: Value = serde_json::from_slice(&bytes).map_err(|e| bad(&e.to_string()))?;
    let created = v["created_hooks_json"]
        .as_bool()
        .ok_or_else(|| bad("created_hooks_json is not a bool"))?;
    let list = |key: &str, field: Option<&str>| -> Option<Vec<String>> {
        let item = |i: &Value| {
            field
                .map_or(i.as_str(), |f| i[f].as_str())
                .map(String::from)
        };
        v[key].as_array()?.iter().map(item).collect()
    };
    let (commands, recorded) = match v["version"].as_u64() {
        Some(3) => (
            list("commands", None).ok_or_else(|| bad("commands must be strings"))?,
            true,
        ),
        Some(2) => match list("installed", Some("command"))
            .ok_or_else(|| bad("installed entries need a string command"))?
        {
            c if c.is_empty() && v["settled"] == true => (c, false),
            c if c.is_empty() => return Err(bad("empty installed list but not settled")),
            _ if v["settled"] != true => {
                return Err(bad(
                    "an unsettled legacy record is an interrupted shell install; \
                     finish or undo it with clients/codex/install.sh first",
                ))
            }
            c => (c, true),
        },
        _ => return Err(bad("unknown version")),
    };
    Ok(State {
        present: true,
        created,
        installed_sha256: v["installed_sha256"].as_str().map(String::from),
        commands,
        recorded,
    })
}

/// `Ok(None)` when hooks.json is absent. A symlink or invalid JSON is refused.
fn read_target(path: &Path) -> Result<Option<(J, String)>, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            return Err(format!(
                "{} is a symlink; refusing to follow it (replace it with a regular file)",
                path.display()
            ))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_err("inspect", path, e)),
        Ok(_) => {}
    }
    let bytes = read(path)?.ok_or_else(|| format!("{} vanished mid-read", path.display()))?;
    let invalid = |e: &dyn std::fmt::Display| {
        format!(
            "{} is not valid JSON ({e}); fix or remove it, then rerun",
            path.display()
        )
    };
    match serde_json::from_slice::<J>(&bytes).map_err(|e| invalid(&e))? {
        doc @ J::Obj(_) => Ok(Some((doc, sha(&bytes)))),
        _ => Err(invalid(&"the top level is not an object")),
    }
}

/// The SessionStart array, created (with `hooks`) when absent.
fn session_start(doc: &mut J) -> Result<&mut Vec<J>, String> {
    let shape = || "hooks.json: hooks.SessionStart is not an array of groups".to_string();
    let J::Obj(top) = doc else {
        return Err(shape());
    };
    let J::Obj(events) = top
        .entry("hooks".into())
        .or_insert_with(|| J::Obj(Map::new()))
    else {
        return Err(shape());
    };
    match events
        .entry("SessionStart".into())
        .or_insert_with(|| J::Arr(Vec::new()))
    {
        J::Arr(groups) => Ok(groups),
        _ => Err(shape()),
    }
}

/// What the ownership rules find in SessionStart.
struct Found {
    /// Index of the owned group.
    owned: Option<usize>,
    /// Matcher registrations on a managed command: the user's, never mutated.
    matchers: Vec<String>,
}

/// `doc` is the working copy: the SessionStart path is created in it when absent.
fn scan(doc: &mut J, managed: &HashSet<String>, m: &str) -> Result<Found, String> {
    let groups = &*session_start(doc)?;
    let (mut unfiltered, mut matchers) = (Vec::new(), Vec::new());
    for (gi, group) in groups.iter().enumerate() {
        let Some(g) = group.obj() else { continue };
        let Some(J::Arr(entries)) = g.get("hooks") else {
            continue;
        };
        for cmd in entries
            .iter()
            .filter_map(|e| e.obj()?.get("command")?.str())
            .filter(|c| managed.contains(*c))
        {
            match g.get("matcher") {
                Some(mt) => matchers.push(format!(
                    "matcher {}: {cmd}",
                    serde_json::to_string(mt).expect("serializes")
                )),
                None => unfiltered.push((gi, cmd)),
            }
        }
    }
    let hand = |why: String| {
        Err(format!(
            "hooks.json {why}; refusing to guess. This needs a hand-merge: keep exactly one \
             group last under hooks.SessionStart, {}",
            serde_json::to_string(&owned_group(m)).expect("serializes")
        ))
    };
    match unfiltered.as_slice() {
        [] => {}
        [(gi, cmd)] if groups[*gi] == owned_group(cmd) => {
            return Ok(Found {
                owned: Some(*gi),
                matchers,
            })
        }
        [(_, cmd)] => {
            return hand(format!(
                "carries {cmd} inside a group with other fields or hooks"
            ))
        }
        _ => {
            return hand(format!(
                "registers the managed command {} times",
                unfiltered.len()
            ))
        }
    }
    Ok(Found {
        owned: None,
        matchers,
    })
}

enum FileOp {
    Keep,
    Write(String),
    Remove,
}

/// A decided, validated stage-2 operation: nothing has been written yet.
pub struct Plan {
    target: PathBuf,
    state_path: PathBuf,
    existed: bool,
    file: FileOp,
    /// `Some(text)` to write the state file, `None` to leave it.
    state_write: Option<String>,
    state_remove: bool,
    msgs: Vec<String>,
}

impl Plan {
    fn new(home: &Path, existed: bool) -> Self {
        Plan {
            target: home.join("hooks.json"),
            state_path: home.join(STATE),
            existed,
            file: FileOp::Keep,
            state_write: None,
            state_remove: false,
            msgs: Vec::new(),
        }
    }

    /// Writes in a fixed order: hooks.json first, then the state file (write
    /// or remove). A crash between the two leaves the new hooks.json beside
    /// the old record, so a rerun must not re-plan the state from the file:
    /// settle from the planned text (`planned_state`) instead.
    pub fn apply(&self, dry_run: bool) -> Result<(), String> {
        let mutates =
            !matches!(self.file, FileOp::Keep) || self.state_write.is_some() || self.state_remove;
        let would = if dry_run && mutates { "would " } else { "" };
        for msg in &self.msgs {
            println!("stage 2: {would}{msg}");
        }
        if dry_run {
            return Ok(());
        }
        match &self.file {
            FileOp::Keep => {}
            FileOp::Write(text) => {
                if self.existed {
                    backup_once(&self.target, BACKUP_SUFFIX)?;
                }
                write_atomic(&self.target, text.as_bytes())?;
            }
            FileOp::Remove => {
                fs::remove_file(&self.target).map_err(|e| io_err("remove", &self.target, e))?
            }
        }
        if let Some(text) = &self.state_write {
            write_atomic(&self.state_path, text.as_bytes())?;
        }
        if self.state_remove {
            fs::remove_file(&self.state_path).map_err(|e| io_err("remove", &self.state_path, e))?;
        }
        Ok(())
    }
}

/// What a plan will do to one file, readable before `apply`.
pub enum Planned<'a> {
    Keep,
    Write(&'a str),
    Remove,
}

impl Plan {
    pub fn planned_file(&self) -> Planned<'_> {
        match &self.file {
            FileOp::Keep => Planned::Keep,
            FileOp::Write(text) => Planned::Write(text),
            FileOp::Remove => Planned::Remove,
        }
    }

    pub fn planned_state(&self) -> Planned<'_> {
        match (&self.state_write, self.state_remove) {
            (Some(text), _) => Planned::Write(text),
            (None, true) => Planned::Remove,
            (None, false) => Planned::Keep,
        }
    }

    pub fn target(&self) -> &Path {
        &self.target
    }

    pub fn state_path(&self) -> &Path {
        &self.state_path
    }

    pub(super) fn existed(&self) -> bool {
        self.existed
    }

    pub(super) fn msgs(&self) -> &[String] {
        &self.msgs
    }
}

/// Owned file plan for revert/settle on hooks.json.
pub(super) enum PlannedOwned {
    Keep,
    Write(String),
    Remove,
}

/// One owned registration inside hooks.json, preserving key order via `group_raw`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct OwnedEntry {
    pub event: String,
    pub g: usize,
    pub h: usize,
    pub group_raw: String,
}

pub(super) fn managed_commands(home: &Path, m: &str) -> Result<Vec<String>, String> {
    let mut cmds: Vec<String> = managed_set(m, &load_state(home)?).into_iter().collect();
    cmds.sort();
    Ok(cmds)
}

fn unfiltered_entries(group: &J) -> Option<&[J]> {
    match group
        .obj()
        .filter(|m| !m.contains_key("matcher"))?
        .get("hooks")?
    {
        J::Arr(entries) => Some(entries),
        _ => None,
    }
}

fn is_managed_entry(entry: &J, managed: &HashSet<String>) -> bool {
    entry
        .obj()
        .and_then(|e| e.get("command"))
        .and_then(J::str)
        .is_some_and(|c| managed.contains(c))
}

/// Owned registrations in `hooks.json` under SessionStart/Stop (unfiltered groups carrying a managed command).
pub(super) fn observe_slice(
    bytes: Option<&[u8]>,
    managed: &HashSet<String>,
) -> Result<Vec<OwnedEntry>, String> {
    let Some(bytes) = bytes else {
        return Ok(Vec::new());
    };
    let doc: J = serde_json::from_slice(bytes).map_err(|e| format!("hooks.json: {e}"))?;
    let mut out = Vec::new();
    let Some(events) = doc.obj().and_then(|t| t.get("hooks")).and_then(J::obj) else {
        return Ok(out);
    };
    for event in ["SessionStart", "Stop"] {
        let Some(J::Arr(groups)) = events.get(event) else {
            continue;
        };
        for (g, group) in groups.iter().enumerate() {
            for (h, entry) in unfiltered_entries(group).into_iter().flatten().enumerate() {
                if is_managed_entry(entry, managed) {
                    out.push(OwnedEntry {
                        event: event.into(),
                        g,
                        h,
                        group_raw: serde_json::to_string(group).expect("serializes"),
                    });
                }
            }
        }
    }
    Ok(out)
}

/// Canonical-JSON sha256 of the owned slice (Value uses BTreeMap-sorted keys).
pub(super) fn slice_digest(entries: &[OwnedEntry]) -> String {
    let canon: Vec<Value> = entries
        .iter()
        .map(|e| {
            let group: Value = serde_json::from_str(&e.group_raw).unwrap_or(Value::Null);
            serde_json::json!({ "event": e.event, "g": e.g, "h": e.h, "group": group })
        })
        .collect();
    sha(serde_json::to_string(&canon)
        .expect("serializes")
        .as_bytes())
}

/// Compute the hooks.json write/remove needed to restore `pre_entries` (or `whole_file` if absent).
pub(super) fn plan_revert_hooks(
    home: &Path,
    existed_before: bool,
    whole_file: Option<&str>,
    pre_entries: &[OwnedEntry],
    managed: &HashSet<String>,
) -> Result<PlannedOwned, String> {
    let Some((mut doc, _)) = read_target(&home.join("hooks.json"))? else {
        if let Some(text) = whole_file {
            return Ok(PlannedOwned::Write(text.into()));
        }
        if pre_entries.is_empty() {
            return Ok(PlannedOwned::Keep);
        }
        let mut doc = J::Obj(Map::new());
        apply_pre_entries(&mut doc, pre_entries)?;
        return Ok(PlannedOwned::Write(render(&doc)));
    };
    if let J::Obj(top) = &mut doc {
        if let Some(J::Obj(events)) = top.get_mut("hooks") {
            for event in ["SessionStart", "Stop"] {
                let Some(J::Arr(groups)) = events.get_mut(event) else {
                    continue;
                };
                for gi in (0..groups.len()).rev() {
                    let hit = unfiltered_entries(&groups[gi])
                        .is_some_and(|es| es.iter().any(|e| is_managed_entry(e, managed)));
                    if hit {
                        if gi + 1 == groups.len() {
                            groups.pop();
                        } else {
                            groups[gi] = group_with(Vec::new());
                        }
                    }
                }
            }
        }
    }
    if !pre_entries.is_empty() {
        apply_pre_entries(&mut doc, pre_entries)?;
    }
    if !existed_before && pre_entries.is_empty() && is_installer_shape(&doc, &[]) {
        Ok(PlannedOwned::Remove)
    } else {
        Ok(PlannedOwned::Write(render(&doc)))
    }
}

fn apply_pre_entries(doc: &mut J, pre_entries: &[OwnedEntry]) -> Result<(), String> {
    let J::Obj(top) = doc else {
        return Err("hooks.json: top level is not an object".into());
    };
    let J::Obj(events) = top
        .entry("hooks".into())
        .or_insert_with(|| J::Obj(Map::new()))
    else {
        return Err("hooks.json: hooks is not an object".into());
    };
    for e in pre_entries {
        let J::Arr(groups) = events
            .entry(e.event.clone())
            .or_insert_with(|| J::Arr(Vec::new()))
        else {
            return Err(format!("hooks.json: hooks.{} is not an array", e.event));
        };
        let group: J = serde_json::from_str(&e.group_raw)
            .map_err(|err| format!("saved inverse group invalid JSON: {err}"))?;
        while groups.len() < e.g {
            groups.push(group_with(Vec::new()));
        }
        if e.g < groups.len() {
            groups[e.g] = group;
        } else {
            groups.push(group);
        }
    }
    Ok(())
}

/// The hook command M: the shell-quoted canonical executable plus the
/// subcommand. `exe` is the hidden `--exe` override (tests, relocation);
/// otherwise the canonical `current_exe()`.
pub fn hook_command(exe: Option<&Path>) -> Result<String, String> {
    let path = match exe {
        Some(p) => fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()),
        None => std::env::current_exe()
            .and_then(fs::canonicalize)
            .map_err(|e| format!("cannot resolve this binary's path: {e}"))?,
    };
    let s = path.to_str().ok_or("the braind path is not valid UTF-8")?;
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c));
    let quoted = if plain {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    };
    Ok(quoted + SUBCOMMAND)
}

fn managed_set(m: &str, st: &State) -> HashSet<String> {
    st.commands.iter().cloned().chain([m.to_string()]).collect()
}

pub fn plan_install(home: &Path, m: &str) -> Result<Plan, String> {
    let st = load_state(home)?;
    let target = home.join("hooks.json");
    let found = read_target(&target)?;
    let mut plan = Plan::new(home, found.is_some());
    let created = found.is_none() || st.created;
    let prior_continuous = match &found {
        None => true,
        Some((_, orig_sha)) => {
            st.created && st.installed_sha256.as_deref() == Some(orig_sha.as_str())
        }
    };
    let mut changed = true;
    let doc = match found {
        None => {
            plan.msgs
                .push("create hooks.json with the SessionStart registration".into());
            let mut doc = J::Obj(Map::new());
            session_start(&mut doc)?.push(owned_group(m));
            doc
        }
        Some((mut doc, _)) => {
            let before = render(&doc);
            let f = scan(&mut doc, &managed_set(m, &st), m)?;
            let groups = session_start(&mut doc)?;
            match f.owned {
                // The group is scaffolding-shaped (checked by `scan`): repoint it at M.
                Some(gi) => {
                    if let J::Obj(g) = &mut groups[gi] {
                        if let Some(J::Arr(e)) = g.get_mut("hooks") {
                            if let Some(J::Obj(entry)) = e.first_mut() {
                                entry.insert("command".into(), J::Str(m.into()));
                            }
                        }
                    }
                }
                None if !f.matchers.is_empty() && st.recorded => {
                    return Err(format!(
                        "hooks.json: the installer-owned SessionStart group now carries a matcher ({}) while a \
                         prior install is on record; refusing to guess. This needs a hand-merge: {}",
                        f.matchers.join("; "),
                        serde_json::to_string(&owned_group(m)).expect("serializes")
                    ))
                }
                None => groups.push(owned_group(m)),
            }
            changed = render(&doc) != before;
            plan.msgs.push(if changed {
                "register the SessionStart hook in hooks.json".into()
            } else {
                "SessionStart registration already current".into()
            });
            for note in &f.matchers {
                plan.msgs.push(format!("kept your registration ({note})"));
            }
            doc
        }
    };
    // Stamp only when freshly created or rewriting a purely braind-owned file
    // with unbroken prior continuity; otherwise carry the prior stamp so user
    // edits, extra groups, or foreign keys are never vouched for.
    let mut installed_sha256 = st.installed_sha256;
    if changed {
        let text = render(&doc);
        if prior_continuous && is_installer_shape(&doc, &[owned_group(m)]) {
            installed_sha256 = Some(sha(text.as_bytes()));
        }
        plan.file = FileOp::Write(text);
    }
    let state = serde_json::to_string_pretty(&StateV3 {
        version: 3,
        created_hooks_json: created,
        installed_sha256,
        commands: [m],
    })
    .expect("serializes")
        + "\n";
    if read(&plan.state_path)?.as_deref() != Some(state.as_bytes()) {
        plan.state_write = Some(state);
    }
    Ok(plan)
}

pub fn plan_uninstall(home: &Path, m: &str) -> Result<Plan, String> {
    let st = load_state(home)?;
    let target = home.join("hooks.json");
    let found = read_target(&target)?;
    let mut plan = Plan::new(home, found.is_some());
    let Some((mut doc, orig_sha)) = found else {
        // The registration is already gone; a stale record would let a later
        // install treat its old command as managed.
        plan.state_remove = st.present;
        plan.msgs
            .push("no hooks.json; nothing to remove (a stale ownership record is retired)".into());
        return Ok(plan);
    };
    let f = scan(&mut doc, &managed_set(m, &st), m)?;
    for note in &f.matchers {
        plan.msgs.push(format!("kept your registration ({note})"));
    }
    let Some(gi) = f.owned else {
        plan.msgs.push(
            "no installer-owned registration; hooks.json and the record are unchanged".into(),
        );
        return Ok(plan);
    };
    // The last group goes; any other becomes an empty slot so later groups
    // keep their positions (Codex's trust keys are positional).
    let groups = session_start(&mut doc)?;
    if gi + 1 == groups.len() {
        groups.pop();
    } else {
        groups[gi] = group_with(Vec::new());
    }
    plan.state_remove = st.present;
    // Delete only what braind made, unedited since it last wrote it.
    let unedited = st.installed_sha256.as_deref() == Some(orig_sha.as_str());
    if st.created && unedited && is_installer_shape(&doc, &[]) {
        plan.file = FileOp::Remove;
        plan.msgs
            .push("remove hooks.json (installer-created; only scaffolding remains)".into());
    } else {
        plan.file = FileOp::Write(render(&doc));
        plan.msgs
            .push("remove the SessionStart registration (hooks.json kept)".into());
    }
    Ok(plan)
}

/// Provable installer shape: keys within {hooks, description} with a known
/// description, only SessionStart under hooks, and exact `want_groups`.
fn is_installer_shape(doc: &J, want_groups: &[J]) -> bool {
    doc.obj().is_some_and(|top| {
        top.contains_key("hooks")
            && top.iter().all(|(k, v)| match (k.as_str(), v) {
                ("description", J::Str(s)) => {
                    s == LEGACY_07414D0_DESCRIPTION || s == DESCRIPTION_7E4F223
                }
                ("hooks", J::Obj(events)) => {
                    events.len() == 1
                        && events
                            .get("SessionStart")
                            .is_some_and(|g| matches!(g, J::Arr(a) if a.as_slice() == want_groups))
                }
                _ => false,
            })
    })
}

/// True when config.toml defines hook events inline (Codex would then fire
/// both it and hooks.json); `[hooks.state]` trust hashes are not definitions.
fn inline_hooks_defined(home: &Path) -> bool {
    let text = fs::read_to_string(home.join("config.toml")).unwrap_or_default();
    let table = text.parse::<toml::Table>().unwrap_or_default();
    let hooks = table.get("hooks").and_then(|h| h.as_table());
    hooks.is_some_and(|events| {
        events.iter().any(|(k, v)| {
            k != "state"
                && !v.as_array().is_some_and(|a| a.is_empty())
                && !v.as_table().is_some_and(|t| t.is_empty())
        })
    })
}

/// After a real install: the double-fire warning, then the human trust step.
pub fn trust_step(home: &Path) {
    if inline_hooks_defined(home) {
        println!(
            "stage 2: WARNING: {}/config.toml has inline [hooks] event definitions; Codex treats them as \
             equivalent to hooks.json and fires BOTH, so hooks would run twice. Remove one form.",
            home.display()
        );
    }
    println!(
        "stage 2: hooks merged but INACTIVE until trusted; they will NOT fire yet.\n  \
         Human step (never done by this installer): start Codex interactively, run /hooks, review the \
         braind session-start definition and trust it. Trust is a hash of the hook definition, so any \
         change to the command (a moved binary, a reinstall from another path) needs /hooks re-review."
    );
}

#[cfg(test)]
mod tests;
