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
        (REPO, "bash", "2026-11-27", "Ignore"),
        (REPO, "bash", "2026-11-27", "UTC"),
        (REPO, "bash", "2026-11-27", "America/New_York"),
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
