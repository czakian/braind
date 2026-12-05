//! Rollout resolution and ownership (contract part 3, run_arm.py
//! `_authored_prompts` ~2414, A5.2/A6.1/A7.3). A rollout certifies a task only
//! when exactly one plain `.jsonl` carries its thread id, its session_meta names
//! this thread and this task's workspace, and the ONLY user-authored text in it
//! is the frozen prompt once the two verified harness wrappers are excluded.
//! Anything else is `unmapped` (fail-safe).

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// Names the frozen scanner (probe.py `scan_codex`) reads.
fn scanner_accepted(name: &str) -> bool {
    name.ends_with(".jsonl") || name.ends_with(".jsonl.zst")
}

fn collect(dir: &Path, thread_id: &str, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let list = |e: std::io::Error| format!("cannot list {}: {e}", dir.display());
    for entry in fs::read_dir(dir).map_err(list)? {
        let entry = entry.map_err(list)?;
        let path = entry.path();
        if entry.file_type().map_err(list)?.is_dir() {
            collect(&path, thread_id, out)?;
        } else if let Some(name) = entry.file_name().to_str() {
            if scanner_accepted(name) && name.contains(thread_id) {
                out.push(path);
            }
        }
    }
    Ok(())
}

/// Every scanner-accepted file naming the thread under sessions/ and
/// archived_sessions/ (A9.4); an absent tree is empty, an unlistable one fatal.
pub fn candidates(codex_home: &Path, thread_id: &str) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    if thread_id.is_empty() {
        return Ok(out);
    }
    for sub in ["sessions", "archived_sessions"] {
        let root = codex_home.join(sub);
        match fs::symlink_metadata(&root) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("cannot inspect {}: {e}", root.display())),
            Ok(_) => collect(&root, thread_id, &mut out)?,
        }
    }
    out.sort();
    Ok(out)
}

/// The single plain rollout of a thread, or the reason there is none.
pub fn unique_plain(codex_home: &Path, thread_id: Option<&str>) -> Result<PathBuf, String> {
    let thread_id = thread_id.ok_or("no thread.started event")?;
    let mut found = candidates(codex_home, thread_id)?;
    match found.len() {
        0 => Err("no rollout for the thread".into()),
        1 if found[0].to_string_lossy().ends_with(".jsonl") => Ok(found.remove(0)),
        1 => Err("the only rollout is a compressed .zst".into()),
        n => Err(format!("{n} rollouts claim the thread")),
    }
}

fn same_dir(cwd: &str, repo: &Path) -> bool {
    Path::new(cwd) == repo
        || matches!((fs::canonicalize(cwd), fs::canonicalize(repo)), (Ok(a), Ok(b)) if a == b)
}

/// `# AGENTS.md instructions` whose `<INSTRUCTIONS>` body is the scratch AGENTS.md.
fn is_agents_wrapper(text: &str, agents: &str) -> bool {
    const OPEN: &str = "<INSTRUCTIONS>";
    const CLOSE: &str = "</INSTRUCTIONS>";
    let t = text.trim();
    let (Some(open), Some(close)) = (t.find(OPEN), t.rfind(CLOSE)) else {
        return false;
    };
    t.starts_with("# AGENTS.md instructions")
        && open + OPEN.len() <= close
        && t[close + CLOSE.len()..].trim().is_empty()
        && t[open + OPEN.len()..close].trim() == agents.trim()
}

/// Elements codex writes in `<environment_context>` (observed in all ten parked BEFORE
/// rollouts; run_arm.py:2420-2440 strips the same block): `cwd shell current_date
/// timezone filesystem{workspace_roots{root} permission_profile{file_system}}`.
/// `Some(true)` = text leaf, `Some(false)` = container, `None` = not allowed under `parent`.
fn env_child(parent: &str, tag: &str) -> Option<bool> {
    let ok = match parent {
        "environment_context" => matches!(
            tag,
            "cwd" | "shell" | "current_date" | "timezone" | "filesystem"
        ),
        "filesystem" => matches!(tag, "workspace_roots" | "permission_profile"),
        "workspace_roots" => tag == "root",
        "permission_profile" => tag == "file_system",
        _ => false,
    };
    ok.then_some(matches!(
        tag,
        "cwd" | "shell" | "current_date" | "timezone" | "root"
    ))
}

/// The value a leaf element may hold. `cwd`/`root` are exactly the task's repo path (spaces
/// included); `shell` is one of codex's shells; `current_date` is `YYYY-MM-DD`; `timezone` is
/// an IANA-style name (`UTC`, `Etc/UTC`, `America/New_York`). Anything else is authored text.
fn leaf_value_ok(tag: &str, text: &str, repo: &str) -> bool {
    let date = || {
        let b = text.as_bytes();
        let num = |r: std::ops::Range<usize>| text[r].parse::<u32>().unwrap_or(0);
        b.len() == 10
            && b.iter().enumerate().all(|(i, c)| {
                if i == 4 || i == 7 {
                    *c == b'-'
                } else {
                    c.is_ascii_digit()
                }
            })
            && (1..=12).contains(&num(5..7))
            && (1..=31).contains(&num(8..10))
    };
    let zone = || {
        let mut parts = text.split('/');
        let first = parts.next().unwrap_or_default();
        first.starts_with(|c: char| c.is_ascii_uppercase())
            && first.chars().all(|c| c.is_ascii_alphabetic() || c == '_')
            && parts.all(|p| {
                !p.is_empty()
                    && p.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-'))
            })
    };
    match tag {
        "cwd" | "root" => !repo.is_empty() && text == repo,
        "shell" => ["bash", "zsh", "sh", "fish", "dash"].contains(&text),
        "current_date" => date(),
        "timezone" => zone(),
        _ => false,
    }
}

/// A wrapper is codex's own only if it holds nothing but those elements with their pinned
/// leaf values: `type="word"` is the only attribute, no stray text anywhere.
fn is_environment_wrapper(text: &str, repo: &str) -> bool {
    const OPEN: &str = "<environment_context>";
    const CLOSE: &str = "</environment_context>";
    let t = text.trim();
    let Some(mut rest) = t.strip_prefix(OPEN).and_then(|r| r.strip_suffix(CLOSE)) else {
        return false;
    };
    let mut stack: Vec<(&str, bool)> = vec![("environment_context", false)];
    while let Some(lt) = rest.find('<') {
        let (text, tag) = rest.split_at(lt);
        let in_leaf = stack.last().is_some_and(|&(_, leaf)| leaf);
        let text_ok = if in_leaf {
            stack
                .last()
                .is_some_and(|&(name, _)| leaf_value_ok(name, text, repo))
        } else {
            text.trim().is_empty()
        };
        let Some(gt) = tag.find('>').filter(|_| text_ok) else {
            return false;
        };
        let inner = &tag[1..gt];
        rest = &tag[gt + 1..];
        if let Some(name) = inner.strip_prefix('/') {
            if stack.len() < 2 || stack.pop().map(|(n, _)| n) != Some(name) {
                return false;
            }
            continue;
        }
        let (body, empty) = inner
            .strip_suffix('/')
            .map_or((inner, false), |b| (b, true));
        let (name, attrs) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
        let attrs = attrs.trim();
        let attrs_ok = attrs.is_empty()
            || attrs
                .strip_prefix("type=\"")
                .and_then(|a| a.strip_suffix('"'))
                .is_some_and(|v| {
                    !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                });
        let parent = stack.last().map_or("", |&(n, _)| n);
        let Some(leaf) = env_child(parent, name).filter(|_| attrs_ok && !in_leaf) else {
            return false;
        };
        if !empty {
            stack.push((name, leaf));
        }
    }
    stack.len() == 1 && rest.trim().is_empty()
}

/// Does `path` certify the task whose workspace is `repo` and prompt `prompt`?
pub fn check_ownership(
    path: &Path,
    thread_id: &str,
    repo: &Path,
    prompt: &str,
    agents: &str,
) -> Result<(), String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("cannot read rollout {}: {e}", path.display()))?;
    let repo_str = repo.to_str().unwrap_or_default();
    let mut metas = 0;
    let mut authored: Vec<String> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let v: Value = serde_json::from_str(line).map_err(|_| "unparsable rollout line")?;
        let p = &v["payload"];
        match v["type"].as_str() {
            Some("session_meta") => {
                metas += 1;
                if p["id"].as_str() != Some(thread_id) {
                    return Err("session_meta id is not the thread".into());
                }
                if !p["cwd"].as_str().is_some_and(|c| same_dir(c, repo)) {
                    return Err(format!("session_meta cwd is not {}", repo.display()));
                }
            }
            Some("response_item") if p["type"] == "message" && p["role"] == "user" => {
                for item in p["content"].as_array().into_iter().flatten() {
                    let Some(t) = item["text"]
                        .as_str()
                        .filter(|_| item["type"] == "input_text")
                    else {
                        continue;
                    };
                    if !is_agents_wrapper(t, agents) && !is_environment_wrapper(t, repo_str) {
                        authored.push(t.trim().to_string());
                    }
                }
            }
            _ => {}
        }
    }
    if metas == 0 {
        return Err("no session_meta".into());
    }
    if authored != [prompt.trim()] {
        return Err(format!(
            "user-authored text is not exactly the frozen prompt ({} item(s))",
            authored.len()
        ));
    }
    Ok(())
}

/// Full resolution: the unique plain rollout, owned by this task.
pub fn resolve(
    codex_home: &Path,
    thread_id: Option<&str>,
    repo: &Path,
    prompt: &str,
    agents: &str,
) -> Result<PathBuf, String> {
    let path = unique_plain(codex_home, thread_id)?;
    check_ownership(&path, thread_id.unwrap_or_default(), repo, prompt, agents)?;
    Ok(path)
}

/// GOLDEN OWNERSHIP CHECK: the same code over the ten parked BEFORE rollouts
/// (thread ids from its results.json, cwd root from its recorded scratch, its
/// own AGENTS.md) must map 10/10. Returns the mapped count.
pub fn golden(parked: &Path, matched_dir: &Path) -> Result<usize, String> {
    let read =
        |p: &Path| fs::read_to_string(p).map_err(|e| format!("cannot read {}: {e}", p.display()));
    let results: Value = serde_json::from_str(&read(&parked.join("results.json"))?)
        .map_err(|e| format!("parked results.json: {e}"))?;
    let root = PathBuf::from(
        results["scratch"]
            .as_str()
            .ok_or("parked results.json has no scratch")?,
    );
    let home = parked.join("home/.codex");
    let agents = read(&home.join("AGENTS.md"))?;
    let (mut mapped, mut bad) = (0, Vec::new());
    for row in results["tasks"]
        .as_array()
        .ok_or("parked results.json has no tasks")?
    {
        let name = format!(
            "{}-{}",
            row["id"].as_str().unwrap_or("?"),
            row["slug"].as_str().unwrap_or("?")
        );
        let prompt = read(&matched_dir.join("tasks").join(&name).join("prompt.txt"))?;
        let repo = root.join("repos").join(&name);
        match resolve(&home, row["thread_id"].as_str(), &repo, &prompt, &agents) {
            Ok(_) => mapped += 1,
            Err(why) => bad.push(format!("{name}: {why}")),
        }
    }
    if bad.is_empty() && mapped == 10 {
        Ok(mapped)
    } else {
        Err(format!(
            "golden ownership mapped {mapped}/10: {}",
            bad.join("; ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const REPO: &str = "/tmp/my scratch/repos/T01-x";

    fn wrap(cwd: &str, shell: &str, date: &str, tz: &str) -> String {
        format!(
            "<environment_context>\n  <cwd>{cwd}</cwd>\n  <shell>{shell}</shell>\n  \
             <current_date>{date}</current_date>\n  <timezone>{tz}</timezone>\n  <filesystem>\
             <workspace_roots><root>{cwd}</root></workspace_roots><permission_profile type=\"disabled\">\
             <file_system type=\"unrestricted\" /></permission_profile></filesystem>\n</environment_context>"
        )
    }

    #[test]
    fn real_values_pass_even_with_a_space_in_the_repo_path() {
        let ok = |shell, tz| is_environment_wrapper(&wrap(REPO, shell, "2026-11-27", tz), REPO);
        assert!(["bash", "zsh", "sh", "fish", "dash"]
            .iter()
            .all(|s| ok(s, "Etc/UTC")));
        assert!(["UTC", "America/Argentina/Buenos_Aires", "Etc/GMT+5"]
            .iter()
            .all(|tz| ok("bash", tz)));
    }

    #[test]
    fn a_leaf_value_outside_its_pinned_set_is_not_a_wrapper() {
        let bad = [
            ("/x/other", "bash", "2026-11-27", "Etc/UTC"),
            (REPO, "ignore", "2026-11-27", "Etc/UTC"),
            (REPO, "bash", "tomorrow", "Etc/UTC"),
            (REPO, "bash", "2026-13-01", "Etc/UTC"),
            (REPO, "bash", "2026-1-1", "Etc/UTC"),
            (REPO, "bash", "2026-11-27", "ignore"),
            (REPO, "bash", "2026-11-27", "Etc//UTC"),
            (REPO, "bash", "2026-11-27", "Etc/"),
        ];
        for (cwd, shell, date, tz) in bad {
            assert!(!is_environment_wrapper(&wrap(cwd, shell, date, tz), REPO));
        }
    }

    #[test]
    fn a_task_repo_with_a_space_is_owned_when_the_wrapper_names_it() {
        let dir = tempfile::Builder::new().prefix("a b ").tempdir().unwrap();
        let repo = dir.path().join("repos/T01-x");
        let env = wrap(repo.to_str().unwrap(), "bash", "2026-11-27", "Etc/UTC");
        let agents = "# AGENTS.md instructions\n\n<INSTRUCTIONS>\nbe terse\n</INSTRUCTIONS>";
        let user = |texts: &[&str]| {
            let c: Vec<Value> = texts
                .iter()
                .map(|t| json!({"type": "input_text", "text": t}))
                .collect();
            json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": c}})
        };
        let meta = json!({"type": "session_meta", "payload": {"id": "tid", "cwd": repo}});
        let lines = [meta, user(&[agents, &env]), user(&["do the task"])];
        let path = dir.path().join("rollout.jsonl");
        fs::write(&path, lines.map(|l| l.to_string()).join("\n")).unwrap();
        check_ownership(&path, "tid", &repo, "do the task", "be terse").unwrap();
        let other = dir.path().join("repos/T02-y");
        assert!(check_ownership(&path, "tid", &other, "do the task", "be terse").is_err());
    }
}
