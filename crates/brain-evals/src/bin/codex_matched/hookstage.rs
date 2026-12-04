//! Hook-stage identity and delivery (contract part 4). Discovery is read-only
//! and runs before the claim; foreign hooks are fingerprinted, never invoked.
//! Delivery mirrors clients/codex/install.sh:4393-4402: a top-level developer
//! `response_item` whose `content_item_kinds` names `hooks.additional_context`
//! at an index whose `content[index].text` EQUALS the pointer exactly. The
//! inline-`[hooks]` detection mirrors install.sh:4350-4370.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

pub struct Discovery {
    /// The braind SessionStart registration command, when hooks.json holds one.
    pub braind_command: Option<String>,
}

/// `(event, command)` for every command in hooks.json. An absent file has none;
/// an unparsable one refuses, since the hook set could not be established.
pub fn hook_commands(codex_home: &Path) -> Result<Vec<(String, String)>, String> {
    let path = codex_home.join("hooks.json");
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let doc: Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("refusing: {} is not valid JSON ({e})", path.display()))?;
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

/// Read-only discovery over `config` (the parsed config.toml) and hooks.json.
pub fn discover(
    codex_home: &Path,
    config: &toml::Table,
    braind_bin: &Path,
    hook_stage: bool,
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
    let mut registered = Vec::new();
    for (event, cmd) in hook_commands(codex_home)? {
        if cmd.contains("braind-session-start.sh") || cmd.contains("clients/codex/hooks/scripts/") {
            return Err(format!(
                "refusing: hooks.json registers the legacy shell producer ({cmd:?}); it would \
                 inject a second pointer or trust the wrong hook"
            ));
        }
        let words = shlex::split(&cmd)
            .ok_or_else(|| format!("refusing: hook command {cmd:?} cannot be parsed"))?;
        if event == "SessionStart"
            && words.len() == 5
            && names_braind(&words[0], braind_bin)
            && words[1..] == ["hook", "session-start", "--harness", "codex"]
        {
            registered.push(cmd);
        }
    }
    if registered.len() > 1 {
        return Err(
            "refusing: hooks.json registers the braind SessionStart hook more than once".into(),
        );
    }
    match (registered.pop(), hook_stage) {
        (None, true) => Err(format!(
            "refusing: --hook-stage was given but hooks.json holds no SessionStart registration \
             of `{} hook session-start --harness codex`",
            braind_bin.display()
        )),
        (Some(_), false) => Err(
            "refusing: hooks.json registers the braind hook but --hook-stage was not given; \
             execute measures the layer, so the label must say so"
                .into(),
        ),
        (cmd, _) => Ok(Discovery {
            braind_command: cmd,
        }),
    }
}

/// The expected pointer: the shipped braind hook's SessionStart output, run once.
pub fn pointer(braind_bin: &Path, home: &Path, codex_home: &Path) -> Result<String, String> {
    let fail = |why: String| format!("refusing: the braind pointer probe {why}");
    let mut child = Command::new(braind_bin)
        .args(["hook", "session-start", "--harness", "codex"])
        .env("HOME", home)
        .env("CODEX_HOME", codex_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| fail(format!("cannot run {}: {e}", braind_bin.display())))?;
    let _ = child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(br#"{"hook_event_name":"SessionStart","source":"startup"}"#);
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

/// N: how many developer `hooks.additional_context` slots carry exactly `pointer`.
pub fn delivery_count(rollout: &Path, pointer: &str) -> usize {
    let Ok(text) = fs::read_to_string(rollout) else {
        return 0;
    };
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
            if kind == "hooks.additional_context" && p["content"][i]["text"] == pointer {
                n += 1;
            }
        }
    }
    n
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
