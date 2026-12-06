//! Hook-stage identity and delivery (contract part 4). Discovery is read-only
//! and runs before the claim; foreign hooks are fingerprinted, never invoked.
//! Delivery mirrors clients/codex/install.sh:4393-4402: a top-level developer
//! `response_item` whose `content_item_kinds` names `hooks.additional_context`
//! at an index whose `content[index].text` EQUALS the pointer exactly. The
//! inline-`[hooks]` detection mirrors install.sh:4350-4370.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

/// hooks.json parsed; an absent file is `None`, an unparsable one refuses (the
/// hook set could not be established).
fn read_hooks_json(path: &Path) -> Result<Option<Value>, String> {
    match fs::read(path) {
        Ok(b) => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|e| format!("refusing: {} is not valid JSON ({e})", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

pub struct Discovery {
    /// The braind SessionStart registration command, when hooks.json holds one.
    pub braind_command: Option<String>,
    /// The braind Stop registration command, when `--stop-hook` is set.
    pub stop_command: Option<String>,
}

/// `(event, command)` for every command in hooks.json. An absent file has none;
/// an unparsable one refuses, since the hook set could not be established.
pub fn hook_commands(codex_home: &Path) -> Result<Vec<(String, String)>, String> {
    let Some(doc) = read_hooks_json(&codex_home.join("hooks.json"))? else {
        return Ok(Vec::new());
    };
    fn walk(v: &Value, event: &str, out: &mut Vec<(String, String)>) {
        match v {
            Value::Object(m) => {
                for (k, x) in m {
                    match (k.as_str(), x) {
                        ("command", Value::String(c)) => out.push((event.into(), c.clone())),
                        _ => walk(x, event, out),
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, event, out)),
            _ => {}
        }
    }
    let root = doc.get("hooks").unwrap_or(&doc);
    let mut out = Vec::new();
    for (event, v) in root.as_object().into_iter().flatten() {
        walk(v, event, &mut out);
    }
    Ok(out)
}

/// Absolute first-word executables of every hook command (A5.4).
pub fn hook_executables(codex_home: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for (_, cmd) in hook_commands(codex_home)? {
        let words = shlex::split(&cmd)
            .ok_or_else(|| format!("refusing: hook command {cmd:?} cannot be parsed"))?;
        if let Some(first) = words.first().filter(|w| Path::new(w).is_absolute()) {
            out.push(PathBuf::from(first));
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

fn names_braind(word: &str, bin: &Path) -> bool {
    Path::new(word) == bin || fs::canonicalize(word).is_ok_and(|c| c == bin)
}

/// The stage's WHOLE enabled-hook allowlist: `(event, args after the braind
/// binary)`. Stage 3 (`--stop-hook`, item 78) appends its `Stop` entry here.
fn allowlist(stop_hook: bool) -> Vec<(&'static str, &'static [&'static str])> {
    let mut list: Vec<(&'static str, &'static [&'static str])> = vec![(
        "SessionStart",
        &["hook", "session-start", "--harness", "codex"],
    )];
    if stop_hook {
        list.push(("Stop", &["hook", "stop", "--harness", "codex"]));
    }
    list
}

/// A hooks.json group the allowlist can see through: unfiltered (no matcher), and
/// only bare `{type: command, command}` entries. Any other key refuses to parse.
#[derive(serde::Deserialize)]
#[allow(dead_code)] // parsed only to prove the shape
#[serde(deny_unknown_fields)]
struct Group {
    hooks: Vec<Hook>,
}

#[derive(serde::Deserialize)]
#[allow(dead_code)]
#[serde(deny_unknown_fields, tag = "type", rename_all = "lowercase")]
enum Hook {
    Command { command: String },
}

/// Refuses a hooks.json whose shape could hide a hook from the allowlist.
fn assert_plain_hooks(codex_home: &Path) -> Result<(), String> {
    let path = codex_home.join("hooks.json");
    let Some(doc) = read_hooks_json(&path)? else {
        return Ok(());
    };
    serde_json::from_value::<BTreeMap<String, Vec<Group>>>(doc.get("hooks").unwrap_or(&doc).clone())
        .map(drop)
        .map_err(|e| {
            format!(
                "refusing: {} is not plain unfiltered command hooks ({e})",
                path.display()
            )
        })
}

/// Read-only discovery over `config` (the parsed config.toml) and hooks.json.
/// `bypass`: codex will run EVERY enabled hook (`--dangerously-bypass-hook-trust`,
/// which does not select the braind command), so with a hook stage or the bypass
/// the whole hooks.json must EQUAL the stage allowlist (R5-8).
pub fn discover(
    codex_home: &Path,
    config: &toml::Table,
    braind_bin: &Path,
    hook_stage: bool,
    stop_hook: bool,
    bypass: bool,
) -> Result<Discovery, String> {
    if let Some(hooks) = config.get("hooks") {
        let table = hooks.as_table();
        if table.is_none_or(|t| t.keys().any(|k| k != "state")) {
            return Err(
                "refusing: config.toml defines inline [hooks]; Codex fires those beside \
                 hooks.json, so the stage would be ambiguous"
                    .into(),
            );
        }
        if table
            .and_then(|t| t.get("state"))
            .is_some_and(|s| s.as_table().is_none_or(|t| !t.is_empty()))
        {
            return Err(
                "refusing: config.toml carries [hooks.state] trust; scratch trust comes \
                 only from --bypass-hook-trust"
                    .into(),
            );
        }
    }
    let strict = hook_stage || bypass;
    if strict {
        assert_plain_hooks(codex_home)?;
    }
    let (mut remaining, mut foreign, mut command, mut stop_command) =
        (allowlist(stop_hook), Vec::new(), None, None);
    for (event, cmd) in hook_commands(codex_home)? {
        if cmd.contains("braind-session-start.sh") || cmd.contains("clients/codex/hooks/scripts/") {
            return Err(format!(
                "refusing: hooks.json registers the legacy shell producer ({cmd:?}); it would \
                 inject a second pointer or trust the wrong hook"
            ));
        }
        let words = shlex::split(&cmd)
            .ok_or_else(|| format!("refusing: hook command {cmd:?} cannot be parsed"))?;
        let slot = remaining.iter().position(|(e, args)| {
            *e == event
                && words.len() == args.len() + 1
                && names_braind(&words[0], braind_bin)
                && words[1..] == **args
        });
        match slot {
            Some(i) => {
                let (ev, _) = remaining.remove(i);
                if ev == "Stop" {
                    stop_command = Some(cmd);
                } else {
                    command = Some(cmd);
                }
            }
            None => foreign.push(format!("{event}: {cmd}")),
        }
    }
    if command.is_some() && !hook_stage {
        return Err(
            "refusing: hooks.json registers the braind hook but --hook-stage was not given; \
             execute measures the layer, so the label must say so"
                .into(),
        );
    }
    if strict && !foreign.is_empty() {
        return Err(format!(
            "refusing: hooks.json holds hooks outside the stage allowlist (foreign, duplicate or \
             another event) and the bypass would run them all: {}",
            foreign.join("; ")
        ));
    }
    if hook_stage && !remaining.is_empty() {
        let missing: Vec<String> = remaining
            .iter()
            .map(|(ev, args)| format!("{ev}: `{} {}`", braind_bin.display(), args.join(" ")))
            .collect();
        return Err(format!(
            "refusing: hooks.json is missing required stage registration(s): {}",
            missing.join("; ")
        ));
    }
    Ok(Discovery {
        braind_command: command,
        stop_command,
    })
}

const SESSION_START_STDIN: &[u8] = br#"{"hook_event_name":"SessionStart","source":"startup"}"#;

fn is_executable_file(p: &Path) -> bool {
    fs::metadata(p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
}

/// Resolve an executable: explicit paths must be executable files; bare command
/// names are resolved on non-empty `PATH` entries (never searching cwd via an
/// empty `PATH` or empty `PATH` segment).
pub fn resolve_executable(bin: &Path) -> Result<PathBuf, String> {
    let mut comps = bin.components();
    let is_bare = !bin.as_os_str().as_bytes().contains(&b'/')
        && matches!(comps.next(), Some(Component::Normal(_)))
        && comps.next().is_none();
    if is_bare {
        return std::env::var_os("PATH")
            .filter(|p| !p.is_empty())
            .and_then(|paths| {
                std::env::split_paths(&paths)
                    .filter(|d| !d.as_os_str().is_empty())
                    .map(|d| d.join(bin))
                    .find(|c| is_executable_file(c))
            })
            .ok_or_else(|| format!("{} not found on PATH (or not executable)", bin.display()));
    }
    if is_executable_file(bin) {
        Ok(bin.to_path_buf())
    } else {
        Err(format!(
            "{} does not exist or is not executable",
            bin.display()
        ))
    }
}

/// Run a SessionStart hook command once with the pinned startup stdin and return
/// its non-empty `hookSpecificOutput.additionalContext` string.
pub fn probe_additional_context(cmd: &mut Command, subject: &str) -> Result<String, String> {
    let fail = |why: String| format!("refusing: {subject} {why}");
    let prog = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| fail(format!("cannot run {prog}: {e}")))?;
    let _ = child
        .stdin
        .take()
        .ok_or_else(|| fail("no stdin".into()))?
        .write_all(SESSION_START_STDIN);
    let out = child.wait_with_output().map_err(|e| fail(e.to_string()))?;
    if !out.status.success() {
        return Err(fail(format!("exited {:?}", out.status.code())));
    }
    let v: Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| fail(format!("printed unparsable output ({e})")))?;
    match v["hookSpecificOutput"]["additionalContext"].as_str() {
        Some(s) if !s.is_empty() => Ok(s.to_string()),
        _ => Err(fail("printed no additionalContext".into())),
    }
}

/// The expected pointer: the shipped braind hook's SessionStart output, run once.
pub fn pointer(braind_bin: &Path, home: &Path, codex_home: &Path) -> Result<String, String> {
    let mut cmd = Command::new(braind_bin);
    cmd.args(["hook", "session-start", "--harness", "codex"])
        .env("HOME", home)
        .env("CODEX_HOME", codex_home);
    probe_additional_context(&mut cmd, "the braind pointer probe")
}

/// Count top-level developer `hooks.additional_context` string slots in rollout text;
/// when `pointer` is `Some(want)`, count only slots whose text equals `want`.
pub fn count_hook_slots(text: &str, pointer: Option<&str>) -> usize {
    let mut n = 0;
    for v in text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
    {
        let p = &v["payload"];
        if v["type"] != "response_item" || p["type"] != "message" || p["role"] != "developer" {
            continue;
        }
        let kinds =
            p["internal_chat_message_metadata_passthrough"]["content_item_kinds"].as_array();
        for (i, kind) in kinds.into_iter().flatten().enumerate() {
            if kind == "hooks.additional_context"
                && p["content"][i]["text"]
                    .as_str()
                    .is_some_and(|t| pointer.is_none_or(|want| t == want))
            {
                n += 1;
            }
        }
    }
    n
}

/// N: how many developer `hooks.additional_context` slots carry exactly `pointer`.
pub fn delivery_count(rollout: &Path, pointer: &str) -> usize {
    fs::read_to_string(rollout).map_or(0, |text| count_hook_slots(&text, Some(pointer)))
}

const STOP_HOOK_PROMPT_PREFIX: &str = "<hook_prompt hook_run_id=\"stop:";

/// Count Stop boundary items in rollout text (contract 01M900EEEANZD7NEJG92RK5C30
/// R4-7): user-role `response_item` messages whose first text starts with
/// `<hook_prompt hook_run_id="stop:`. Never matches TUI-only "Blocked by hook".
pub fn count_stop_blocks(text: &str) -> usize {
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| {
            let p = &v["payload"];
            v["type"] == "response_item"
                && p["type"] == "message"
                && p["role"] == "user"
                && p["content"]
                    .as_array()
                    .and_then(|a| a.iter().find_map(|c| c["text"].as_str()))
                    .is_some_and(|t| t.starts_with(STOP_HOOK_PROMPT_PREFIX))
        })
        .count()
}

pub fn stop_block_count(rollout: &Path) -> usize {
    fs::read_to_string(rollout).map_or(0, |text| count_stop_blocks(&text))
}

/// Per-task `hook_delivery` (part 4 vocabulary).
pub fn delivery_status(hook_arm: bool, n: usize) -> &'static str {
    match (hook_arm, n) {
        (true, 1) => "delivered",
        (true, 0) => "hook-not-delivered",
        (true, _) => "hook-ambiguous",
        (false, 0) => "clean",
        (false, _) => "unexpected-hook",
    }
}

/// The `arm_status` a non-ok `hook_delivery` decides.
pub fn arm_status_for(delivery: &str) -> Option<&'static str> {
    match delivery {
        "delivered" | "clean" => None,
        "hook-not-delivered" => Some("invalid-hook-not-delivered"),
        "hook-ambiguous" => Some("invalid-hook-ambiguous"),
        _ => Some("invalid-unexpected-hook"),
    }
}
