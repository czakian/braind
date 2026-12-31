//! Stages 2 and 3 of `braind install codex`: the SessionStart (stage 2) and
//! Stop (stage 3) registrations in `$CODEX_HOME/hooks.json` (contracts
//! plan/braind-hooks:01M8ZTH4TFBPZ2S3RCKP1R6CEE rev 5,
//! plan/braind-hooks:01M900EEEANZD7NEJG92RK5C30 rev 5). Ownership is by exact,
//! event-scoped command identity: SessionStart sees {M} ∪ state.commands ∪ v2;
//! Stop sees {M_stop} ∪ state.stop_commands. Foreign keys, groups and fields
//! keep value and order (local ordered-JSON enum over `indexmap`; serde_json's
//! `preserve_order` stays off). Every refusal is decided in a read-only plan.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::codex::{backup_once, io_err, read, sha, write_atomic};

pub(super) const STATE: &str = ".braind-codex-hooks-state.json";
pub(super) const BACKUP_SUFFIX: &str = ".bak-braind-hooks";
/// The description the shell installer shipped at 07414d0 and the one in
/// clients/codex/hooks/hooks.json@7e4f223: the only descriptions that count
/// as installer scaffolding when deciding whether to delete a created file.
const LEGACY_07414D0_DESCRIPTION: &str = include_str!("descriptions/legacy_07414d0.txt");
const DESCRIPTION_7E4F223: &str = include_str!("descriptions/hooks_7e4f223.txt");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HookEvent {
    SessionStart,
    Stop,
}

impl HookEvent {
    pub(super) const ALL: [HookEvent; 2] = [HookEvent::SessionStart, HookEvent::Stop];
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::SessionStart => "SessionStart",
            Self::Stop => "Stop",
        }
    }
    pub(super) fn stage(self) -> u8 {
        if self == Self::SessionStart {
            2
        } else {
            3
        }
    }
}

/// Event-scoped managed command sets (R5-3): a command is a candidate only under its own event.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ManagedSets {
    pub session_start: HashSet<String>,
    pub stop: HashSet<String>,
}

impl ManagedSets {
    pub(super) fn from_vecs(ss: &[String], stop: &[String]) -> Self {
        Self {
            session_start: ss.iter().cloned().collect(),
            stop: stop.iter().cloned().collect(),
        }
    }
    pub(super) fn for_event(&self, ev: HookEvent) -> &HashSet<String> {
        match ev {
            HookEvent::SessionStart => &self.session_start,
            HookEvent::Stop => &self.stop,
        }
    }
    pub(super) fn union(&self, other: &Self) -> Self {
        Self {
            session_start: self
                .session_start
                .union(&other.session_start)
                .cloned()
                .collect(),
            stop: self.stop.union(&other.stop).cloned().collect(),
        }
    }
}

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
struct StateV3 {
    version: u8,
    created_hooks_json: bool,
    /// sha256 of the hooks.json bytes braind last wrote; null = no continuity.
    installed_sha256: Option<String>,
    commands: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    stop_commands: Vec<String>,
}

fn render_state_v3(
    created_hooks_json: bool,
    installed_sha256: Option<String>,
    commands: Vec<String>,
    stop_commands: Vec<String>,
) -> String {
    let st = StateV3 {
        version: 3,
        created_hooks_json,
        installed_sha256,
        commands,
        stop_commands,
    };
    serde_json::to_string_pretty(&st).expect("serializes") + "\n"
}

/// What the state file says about stages 2 and 3 (absent: nothing recorded).
#[derive(Default)]
struct State {
    present: bool,
    created: bool,
    installed_sha256: Option<String>,
    commands: Vec<String>,
    stop_commands: Vec<String>,
}

impl State {
    fn cmds(&self, ev: HookEvent) -> &[String] {
        match ev {
            HookEvent::SessionStart => &self.commands,
            HookEvent::Stop => &self.stop_commands,
        }
    }
    fn managed_for(&self, ev: HookEvent, m: &str) -> HashSet<String> {
        self.cmds(ev)
            .iter()
            .cloned()
            .chain([m.to_string()])
            .collect()
    }
}

fn load_state(home: &Path) -> Result<State, String> {
    let path = home.join(STATE);
    let Some(bytes) = read(&path)? else {
        return Ok(State::default());
    };
    let bad = |why: &str| {
        format!(
            "{} is not a recognised hooks ownership record ({why}); repair or remove it, then rerun",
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
    let (commands, stop_commands) = match v["version"].as_u64() {
        Some(3) => {
            let cmds = list("commands", None).ok_or_else(|| bad("commands must be strings"))?;
            let stop_cmds = match v.get("stop_commands") {
                None | Some(Value::Null) => Vec::new(),
                Some(_) => list("stop_commands", None)
                    .ok_or_else(|| bad("stop_commands must be strings"))?,
            };
            (cmds, stop_cmds)
        }
        Some(2) => match list("installed", Some("command"))
            .ok_or_else(|| bad("installed entries need a string command"))?
        {
            c if c.is_empty() && v["settled"] == true => (c, Vec::new()),
            c if c.is_empty() => return Err(bad("empty installed list but not settled")),
            c if v["settled"] != true => {
                let commands = c.iter().map(|c| format!("`{c}`")).collect::<Vec<_>>();
                return Err(format!(
                    "{path} records an interrupted shell install. Recover: delete the hooks.json \
                     entries that run {}, restore any hook the record lists under `protected` that \
                     hooks.json lacks, move {path} aside, then rerun",
                    commands.join(", "),
                    path = path.display()
                ));
            }
            c => (c, Vec::new()),
        },
        _ => return Err(bad("unknown version")),
    };
    Ok(State {
        present: true,
        created,
        installed_sha256: v["installed_sha256"].as_str().map(String::from),
        commands,
        stop_commands,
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

/// Read-only view of `hooks.<event>` without creating missing keys.
fn event_groups(doc: &J, ev: HookEvent) -> Result<Option<&[J]>, String> {
    let shape = || format!("hooks.json: hooks.{} is not an array of groups", ev.name());
    let Some(top) = doc.obj() else {
        return Err(shape());
    };
    let Some(hv) = top.get("hooks") else {
        return Ok(None);
    };
    let Some(events) = hv.obj() else {
        return Err(shape());
    };
    match events.get(ev.name()) {
        None => Ok(None),
        Some(J::Arr(groups)) => Ok(Some(groups)),
        Some(_) => Err(shape()),
    }
}

fn groups_mut_by_name<'a>(doc: &'a mut J, name: &str) -> Result<&'a mut Vec<J>, String> {
    let shape = || format!("hooks.json: hooks.{name} is not an array of groups");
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
        .entry(name.into())
        .or_insert_with(|| J::Arr(Vec::new()))
    {
        J::Arr(groups) => Ok(groups),
        _ => Err(shape()),
    }
}

/// Mutable `hooks.<event>` array, created (with `hooks`) when absent.
fn event_groups_mut(doc: &mut J, ev: HookEvent) -> Result<&mut Vec<J>, String> {
    groups_mut_by_name(doc, ev.name())
}

/// What the ownership rules find under one event.
struct Found {
    /// Index of the owned group.
    owned: Option<usize>,
    /// Matcher registrations on a managed command: the user's, never mutated.
    matchers: Vec<String>,
}

/// Read-only scan of `hooks.<ev>` against its event-scoped managed command set.
fn scan(doc: &J, ev: HookEvent, managed: &HashSet<String>, m: &str) -> Result<Found, String> {
    let Some(groups) = event_groups(doc, ev)? else {
        return Ok(Found {
            owned: None,
            matchers: Vec::new(),
        });
    };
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
             group last under hooks.{}, {}",
            ev.name(),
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

/// Owned file plan for hooks.json (install, uninstall, settle, revert).
pub(super) enum PlannedOwned {
    Keep,
    Write(String),
    Remove,
}

fn remove_slot(groups: &mut Vec<J>, gi: usize) {
    if gi + 1 == groups.len() {
        groups.pop();
    } else {
        groups[gi] = group_with(Vec::new());
    }
}

/// A decided, validated hooks operation (stage 2 and/or stage 3): nothing written yet.
pub struct Plan {
    pub(super) target: PathBuf,
    pub(super) state_path: PathBuf,
    pub(super) existed: bool,
    /// sha256 of the hooks.json bytes `file` was computed from; `None` = absent.
    pub(super) base: Option<String>,
    pub(super) file: PlannedOwned,
    state_write: Option<String>,
    state_remove: bool,
    pub(super) msgs: Vec<(u8, String)>,
}

/// What a plan will do to one file, readable before `apply`.
pub enum Planned<'a> {
    Keep,
    Write(&'a str),
    Remove,
}

impl Plan {
    fn new(home: &Path, base: Option<String>) -> Self {
        Plan {
            target: home.join("hooks.json"),
            state_path: home.join(STATE),
            existed: base.is_some(),
            base,
            file: PlannedOwned::Keep,
            state_write: None,
            state_remove: false,
            msgs: Vec::new(),
        }
    }

    fn set_state_if_changed(&mut self, state: String) -> Result<(), String> {
        if read(&self.state_path)?.as_deref() != Some(state.as_bytes()) {
            self.state_write = Some(state);
        }
        Ok(())
    }

    pub fn apply(&self, dry_run: bool) -> Result<(), String> {
        let mutates = !matches!(self.file, PlannedOwned::Keep)
            || self.state_write.is_some()
            || self.state_remove;
        let would = if dry_run && mutates { "would " } else { "" };
        for (st, msg) in &self.msgs {
            println!("stage {st}: {would}{msg}");
        }
        if dry_run {
            return Ok(());
        }
        if !matches!(self.file, PlannedOwned::Keep) {
            unchanged_since(&self.target, self.base.as_deref())?;
        }
        match &self.file {
            PlannedOwned::Keep => {}
            PlannedOwned::Write(text) => {
                if self.existed {
                    backup_once(&self.target, BACKUP_SUFFIX)?;
                }
                write_atomic(&self.target, text.as_bytes())?;
            }
            PlannedOwned::Remove => {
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

    pub fn planned_file(&self) -> Planned<'_> {
        match &self.file {
            PlannedOwned::Keep => Planned::Keep,
            PlannedOwned::Write(text) => Planned::Write(text),
            PlannedOwned::Remove => Planned::Remove,
        }
    }

    pub fn planned_state(&self) -> Planned<'_> {
        match (&self.state_write, self.state_remove) {
            (Some(text), _) => Planned::Write(text),
            (None, true) => Planned::Remove,
            (None, false) => Planned::Keep,
        }
    }

    #[cfg(test)]
    pub fn target(&self) -> &Path {
        &self.target
    }

    #[cfg(test)]
    pub fn state_path(&self) -> &Path {
        &self.state_path
    }
}

/// Refuses when `target` no longer holds what a plan was computed from, so a
/// write never discards an edit made since. Called immediately before writing.
pub(super) fn unchanged_since(target: &Path, base: Option<&str>) -> Result<(), String> {
    if read(target)?.map(|b| sha(&b)).as_deref() == base {
        return Ok(());
    }
    Err(format!(
        "{} changed after it was read, so it was not written; rerun to plan from the current file",
        target.display()
    ))
}

/// One owned registration inside hooks.json, preserving key order via `group_raw`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct OwnedEntry {
    pub event: String,
    pub g: usize,
    pub h: usize,
    pub group_raw: String,
}

pub(super) fn managed_commands_for(
    home: &Path,
    ev: HookEvent,
    exe: Option<&Path>,
) -> Result<Vec<String>, String> {
    let m = hook_command_for(ev, exe)?;
    let mut cmds: Vec<String> = load_state(home)?.managed_for(ev, &m).into_iter().collect();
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

/// Event-scoped owned registrations in `hooks.json` under SessionStart/Stop.
pub(super) fn observe_slice(
    bytes: Option<&[u8]>,
    managed: &ManagedSets,
) -> Result<Vec<OwnedEntry>, String> {
    let Some(bytes) = bytes else {
        return Ok(Vec::new());
    };
    let doc: J = serde_json::from_slice(bytes).map_err(|e| format!("hooks.json: {e}"))?;
    let mut out = Vec::new();
    let Some(events) = doc.obj().and_then(|t| t.get("hooks")).and_then(J::obj) else {
        return Ok(out);
    };
    for ev in HookEvent::ALL {
        let ev_managed = managed.for_event(ev);
        if ev_managed.is_empty() {
            continue;
        }
        let Some(J::Arr(groups)) = events.get(ev.name()) else {
            continue;
        };
        for (g, group) in groups.iter().enumerate() {
            for (h, entry) in unfiltered_entries(group).into_iter().flatten().enumerate() {
                if is_managed_entry(entry, ev_managed) {
                    out.push(OwnedEntry {
                        event: ev.name().into(),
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

/// Compute the hooks.json write/remove needed to restore `pre_entries` (or `whole_file` if absent),
/// with the digest of the bytes it was computed from.
pub(super) fn plan_revert_hooks(
    home: &Path,
    existed_before: bool,
    whole_file: Option<&str>,
    pre_entries: &[OwnedEntry],
    managed: &ManagedSets,
) -> Result<(PlannedOwned, Option<String>), String> {
    let Some((mut doc, base)) = read_target(&home.join("hooks.json"))? else {
        if let Some(text) = whole_file {
            return Ok((PlannedOwned::Write(text.into()), None));
        }
        if pre_entries.is_empty() {
            return Ok((PlannedOwned::Keep, None));
        }
        let mut doc = J::Obj(Map::new());
        apply_pre_entries(&mut doc, pre_entries)?;
        return Ok((PlannedOwned::Write(render(&doc)), None));
    };
    if let J::Obj(top) = &mut doc {
        if let Some(J::Obj(events)) = top.get_mut("hooks") {
            for ev in HookEvent::ALL {
                let ev_managed = managed.for_event(ev);
                if ev_managed.is_empty() {
                    continue;
                }
                let Some(J::Arr(groups)) = events.get_mut(ev.name()) else {
                    continue;
                };
                for gi in (0..groups.len()).rev() {
                    if unfiltered_entries(&groups[gi])
                        .is_some_and(|es| es.iter().any(|e| is_managed_entry(e, ev_managed)))
                    {
                        remove_slot(groups, gi);
                    }
                }
            }
        }
    }
    if !pre_entries.is_empty() {
        apply_pre_entries(&mut doc, pre_entries)?;
    }
    if !existed_before && pre_entries.is_empty() && is_installer_shape(&doc, None, None) {
        Ok((PlannedOwned::Remove, Some(base)))
    } else {
        Ok((PlannedOwned::Write(render(&doc)), Some(base)))
    }
}

fn apply_pre_entries(doc: &mut J, pre_entries: &[OwnedEntry]) -> Result<(), String> {
    for e in pre_entries {
        let groups = groups_mut_by_name(doc, &e.event)?;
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

/// The hook command for `ev`: shell-quoted canonical executable plus the event's
/// subcommand. `exe` is the hidden `--exe` override; otherwise canonical `current_exe()`.
pub(super) fn hook_command_for(ev: HookEvent, exe: Option<&Path>) -> Result<String, String> {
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
    let sub = if ev == HookEvent::SessionStart {
        " hook session-start --harness codex"
    } else {
        " hook stop --harness codex"
    };
    Ok(quoted + sub)
}

fn single_cmd(cmds: &[String]) -> Option<&str> {
    (cmds.len() == 1).then(|| cmds[0].as_str())
}

pub(super) fn plan_events(
    home: &Path,
    events: &[HookEvent],
    exe: Option<&Path>,
    uninstall: bool,
) -> Result<Plan, String> {
    let cmds: Vec<_> = events
        .iter()
        .map(|&ev| Ok((ev, hook_command_for(ev, exe)?)))
        .collect::<Result<_, String>>()?;
    if uninstall {
        plan_uninstall_cmds(home, &cmds)
    } else {
        plan_install_cmds(home, &cmds)
    }
}

pub(super) fn plan_install_cmds(home: &Path, cmds: &[(HookEvent, String)]) -> Result<Plan, String> {
    let st = load_state(home)?;
    let found = read_target(&home.join("hooks.json"))?;
    let mut plan = Plan::new(home, found.as_ref().map(|(_, sha)| sha.clone()));
    let created = found.is_none() || st.created;
    let prior_continuous = found.as_ref().is_none_or(|(_, orig_sha)| {
        st.created && st.installed_sha256.as_deref() == Some(orig_sha.as_str())
    });
    let mut changed = true;
    let doc = match found {
        None => {
            let mut doc = J::Obj(Map::new());
            for (ev, m) in cmds {
                event_groups_mut(&mut doc, *ev)?.push(owned_group(m));
                plan.msgs.push((
                    ev.stage(),
                    format!("create hooks.json with the {} registration", ev.name()),
                ));
            }
            doc
        }
        Some((mut doc, _)) => {
            let before = render(&doc);
            let mut scanned = Vec::with_capacity(cmds.len());
            for (ev, m) in cmds {
                let f = scan(&doc, *ev, &st.managed_for(*ev, m), m)?;
                if f.owned.is_none() && !f.matchers.is_empty() && !st.cmds(*ev).is_empty() {
                    return Err(format!(
                        "hooks.json: the installer-owned {} group now carries a matcher ({}) while a \
                         prior install is on record; refusing to guess. This needs a hand-merge: {}",
                        ev.name(),
                        f.matchers.join("; "),
                        serde_json::to_string(&owned_group(m)).expect("serializes")
                    ));
                }
                scanned.push((*ev, m.as_str(), f));
            }
            for (ev, m, f) in scanned {
                let groups = event_groups_mut(&mut doc, ev)?;
                let want = owned_group(m);
                let ev_changed = match f.owned {
                    Some(gi) if groups[gi] == want => false,
                    Some(gi) => {
                        groups[gi] = want;
                        true
                    }
                    None => {
                        groups.push(want);
                        true
                    }
                };
                plan.msgs.push((
                    ev.stage(),
                    if ev_changed {
                        format!("register the {} hook in hooks.json", ev.name())
                    } else {
                        format!("{} registration already current", ev.name())
                    },
                ));
                for note in &f.matchers {
                    plan.msgs
                        .push((ev.stage(), format!("kept your registration ({note})")));
                }
            }
            changed = render(&doc) != before;
            doc
        }
    };
    let next = |ev: HookEvent| {
        cmds.iter()
            .find(|(e, _)| *e == ev)
            .map_or_else(|| st.cmds(ev).to_vec(), |(_, m)| vec![m.clone()])
    };
    let (next_ss, next_stop) = (next(HookEvent::SessionStart), next(HookEvent::Stop));
    let mut installed_sha256 = st.installed_sha256;
    if changed {
        let text = render(&doc);
        if prior_continuous
            && is_installer_shape(&doc, single_cmd(&next_ss), single_cmd(&next_stop))
        {
            installed_sha256 = Some(sha(text.as_bytes()));
        }
        plan.file = PlannedOwned::Write(text);
    }
    let state = render_state_v3(created, installed_sha256, next_ss, next_stop);
    plan.set_state_if_changed(state)?;
    Ok(plan)
}

pub(super) fn plan_uninstall_cmds(
    home: &Path,
    cmds: &[(HookEvent, String)],
) -> Result<Plan, String> {
    let st = load_state(home)?;
    let found = read_target(&home.join("hooks.json"))?;
    let mut plan = Plan::new(home, found.as_ref().map(|(_, sha)| sha.clone()));
    let keep = |drop: bool, v: &[String]| if drop { Vec::new() } else { v.to_vec() };
    let has_ev = |ev: HookEvent| cmds.iter().any(|(e, _)| *e == ev);
    let Some((mut doc, orig_sha)) = found else {
        let (next_ss, next_stop) = (
            keep(has_ev(HookEvent::SessionStart), &st.commands),
            keep(has_ev(HookEvent::Stop), &st.stop_commands),
        );
        if st.present {
            if next_ss.is_empty() && next_stop.is_empty() {
                plan.state_remove = true;
            } else {
                plan.set_state_if_changed(render_state_v3(
                    st.created,
                    st.installed_sha256,
                    next_ss,
                    next_stop,
                ))?;
            }
        }
        plan.msgs.push((
            cmds.first().map_or(2, |(ev, _)| ev.stage()),
            "no hooks.json; nothing to remove (a stale ownership record is retired)".into(),
        ));
        return Ok(plan);
    };
    let scanned: Vec<_> = cmds
        .iter()
        .map(|(ev, m)| Ok((*ev, scan(&doc, *ev, &st.managed_for(*ev, m), m)?)))
        .collect::<Result<_, String>>()?;
    let (mut removed_ss, mut removed_stop) = (false, false);
    for (ev, f) in scanned {
        for note in &f.matchers {
            plan.msgs
                .push((ev.stage(), format!("kept your registration ({note})")));
        }
        let Some(gi) = f.owned else {
            plan.msgs.push((
                ev.stage(),
                format!(
                    "no installer-owned {} registration; hooks.json and the record are unchanged",
                    ev.name()
                ),
            ));
            continue;
        };
        remove_slot(event_groups_mut(&mut doc, ev)?, gi);
        match ev {
            HookEvent::SessionStart => removed_ss = true,
            HookEvent::Stop => removed_stop = true,
        }
    }
    if !removed_ss && !removed_stop {
        return Ok(plan);
    }
    let (next_ss, next_stop) = (
        keep(removed_ss, &st.commands),
        keep(removed_stop, &st.stop_commands),
    );
    let unedited = st.installed_sha256.as_deref() == Some(orig_sha.as_str());
    let all_gone = next_ss.is_empty() && next_stop.is_empty();
    if all_gone {
        plan.state_remove = st.present;
        if st.created && unedited && is_installer_shape(&doc, None, None) {
            plan.file = PlannedOwned::Remove;
            plan.msgs.push((
                if removed_ss { 2 } else { 3 },
                "remove hooks.json (installer-created; only scaffolding remains)".into(),
            ));
            return Ok(plan);
        }
    }
    let text = render(&doc);
    if !all_gone {
        let next_sha = if st.created
            && unedited
            && is_installer_shape(&doc, single_cmd(&next_ss), single_cmd(&next_stop))
        {
            Some(sha(text.as_bytes()))
        } else {
            st.installed_sha256
        };
        plan.set_state_if_changed(render_state_v3(st.created, next_sha, next_ss, next_stop))?;
    }
    plan.file = PlannedOwned::Write(text);
    for (removed, ev) in [
        (removed_stop, HookEvent::Stop),
        (removed_ss, HookEvent::SessionStart),
    ] {
        if removed {
            plan.msgs.push((
                ev.stage(),
                format!("remove the {} registration (hooks.json kept)", ev.name()),
            ));
        }
    }
    Ok(plan)
}

#[cfg(test)]
pub fn plan_install(home: &Path, m: &str) -> Result<Plan, String> {
    plan_install_cmds(home, &[(HookEvent::SessionStart, m.into())])
}

#[cfg(test)]
pub fn plan_uninstall(home: &Path, m: &str) -> Result<Plan, String> {
    plan_uninstall_cmds(home, &[(HookEvent::SessionStart, m.into())])
}

/// Provable installer shape: keys within {hooks, description} with a known
/// description, only SessionStart/Stop under hooks, each matching its expected
/// owned group (or empty when none expected).
fn is_installer_shape(doc: &J, expect_ss: Option<&str>, expect_stop: Option<&str>) -> bool {
    let want = |events: &Map, ev: &str, cmd: Option<&str>| match (events.get(ev), cmd) {
        (Some(J::Arr(a)), Some(c)) => a.as_slice() == [owned_group(c)],
        (None, None) => true,
        (Some(J::Arr(a)), None) => a.is_empty(),
        _ => false,
    };
    doc.obj().is_some_and(|top| {
        top.contains_key("hooks")
            && top.iter().all(|(k, v)| match (k.as_str(), v) {
                ("description", J::Str(s)) => {
                    s == LEGACY_07414D0_DESCRIPTION || s == DESCRIPTION_7E4F223
                }
                ("hooks", J::Obj(events)) => {
                    events.keys().all(|k| k == "SessionStart" || k == "Stop")
                        && want(events, "SessionStart", expect_ss)
                        && want(events, "Stop", expect_stop)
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
         braind hook definition(s) and trust them. Trust is a hash of the hook definition, so any \
         change to the command (a moved binary, a reinstall from another path) needs /hooks re-review."
    );
}

#[cfg(test)]
mod tests;
