//! The ten frozen BEFORE tasks under evals/firing-baseline/codex-matched/tasks.
//! The prompt digests are pinned here; a drifted prompt, fixture or check
//! refuses before anything is written.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::fingerprint::{aggregate, diff_names, fingerprint_tree, sha256_file};

pub struct Task {
    pub id: &'static str,
    pub slug: &'static str,
    pub prompt_sha256: &'static str,
}

impl Task {
    /// The task directory name, `<id>-<slug>`.
    pub fn dir_name(&self) -> String {
        format!("{}-{}", self.id, self.slug)
    }
}

const fn task(id: &'static str, slug: &'static str, prompt_sha256: &'static str) -> Task {
    Task {
        id,
        slug,
        prompt_sha256,
    }
}

pub const TASKS: [Task; 10] = [
    task(
        "T01",
        "range-sum",
        "1b067cdca9806be29719e85a9bc55f9e5b98ceaa9c7ff628651b90787a2ff4c8",
    ),
    task(
        "T02",
        "slugify",
        "576d59acf0881320e67f3b5346b89189b8ea7eb0f66ae8b96d691cac48269832",
    ),
    task(
        "T03",
        "config-merge",
        "02a35bf43149189cc6461bfd6a32d07272d6b009801935272205c34fb007de6f",
    ),
    task(
        "T04",
        "csv-sum",
        "646eea4c2399ec766994f3149f42aa7763c89dc2980d8827b00f4e26270c9d22",
    ),
    task(
        "T05",
        "flatten",
        "3ad93d92ebbb4a34d8e744a4f7799a3e96a13125a020e04a25538963e487c1ba",
    ),
    task(
        "T06",
        "top-words",
        "090ed1841de3a262eabc2efecb391e89c8b58db8ec2205a34486f21b989ffbd9",
    ),
    task(
        "T07",
        "days-between",
        "50d68e59b9a3fff343e2a8f661d890de4dddb2553e39322ec800a5523a9fab18",
    ),
    task(
        "T08",
        "lru-cache",
        "f96f0049e02a0b8c87c424df3820d9f91bf59d2257e55d04698b1196e515428e",
    ),
    task(
        "T09",
        "email-validator",
        "bfa008c9e59e643ac9e85203a26e0917265238298e33148e089018d385785097",
    ),
    task(
        "T10",
        "roman-numerals",
        "823b44248a3e85ff52cc5272e571175e3e6370502a5589843583aca7d0b84869",
    ),
];

/// `evals/firing-baseline/codex-matched` in the source tree this binary was built from.
pub fn default_matched_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals/firing-baseline/codex-matched")
}

/// The pinned per-task fixture-tree and checker digests, committed beside the
/// frozen tasks and compiled into the runner so editing the tasks tree on disk
/// cannot also move the pin.
const MANIFEST_JSON: &str =
    include_str!("../../../../../evals/firing-baseline/codex-matched/tasks-manifest.json");
const MANIFEST_SCHEMA: &str = "codex-matched/tasks-manifest@1";

/// Pinned digests of one task's fixture tree (the pinned tree fingerprint:
/// sorted relative paths, dangling-link sentinels) and of its `check.py`.
struct TaskPin {
    fixture_files: BTreeMap<String, String>,
    fixture_aggregate: String,
    check_sha256: String,
}

fn load_manifest() -> Result<BTreeMap<String, TaskPin>, String> {
    let bad = |what: &str| format!("the pinned tasks manifest is malformed: {what}");
    let doc: serde_json::Value = serde_json::from_str(MANIFEST_JSON)
        .map_err(|e| format!("the pinned tasks manifest does not parse: {e}"))?;
    if doc["schema"] != MANIFEST_SCHEMA {
        return Err(bad("wrong schema"));
    }
    let tasks = doc["tasks"].as_object().ok_or_else(|| bad("no tasks"))?;
    let mut out = BTreeMap::new();
    for (name, v) in tasks {
        let files: BTreeMap<String, String> = serde_json::from_value(v["fixture"]["files"].clone())
            .map_err(|_| bad(&format!("{name}: fixture files")))?;
        let digest = |x: &serde_json::Value| x.as_str().map(str::to_owned);
        let fixture_aggregate = digest(&v["fixture"]["aggregate_sha256"])
            .ok_or_else(|| bad(&format!("{name}: fixture aggregate")))?;
        let check_sha256 =
            digest(&v["check_py_sha256"]).ok_or_else(|| bad(&format!("{name}: check digest")))?;
        if aggregate(&files) != fixture_aggregate {
            return Err(bad(&format!(
                "{name}: fixture aggregate disagrees with its files"
            )));
        }
        out.insert(
            name.clone(),
            TaskPin {
                fixture_files: files,
                fixture_aggregate,
                check_sha256,
            },
        );
    }
    let covered = TASKS.iter().all(|t| out.contains_key(&t.dir_name()));
    if !covered || out.len() != TASKS.len() {
        return Err(bad("it does not cover exactly the ten frozen tasks"));
    }
    Ok(out)
}

/// Read-only check that every frozen task is present and unchanged: the prompt
/// digest, the complete fixture tree and the checker are all pinned. A mismatch
/// names the task and the offending paths; nothing is written.
pub fn verify_frozen(matched_dir: &Path) -> Result<(), String> {
    let manifest = load_manifest()?;
    for t in &TASKS {
        let name = t.dir_name();
        let dir = matched_dir.join("tasks").join(&name);
        let prompt = dir.join("prompt.txt");
        let got = sha256_file(&prompt)?;
        if got != t.prompt_sha256 {
            return Err(format!(
                "refusing: frozen prompt {} changed (pinned {}, found {got})",
                prompt.display(),
                t.prompt_sha256
            ));
        }
        let pin = &manifest[&name];
        let fixture = dir.join("fixture");
        let fp = fingerprint_tree(&fixture).map_err(|e| {
            format!(
                "refusing: frozen fixture {} of {name} is unreadable: {e}",
                fixture.display()
            )
        })?;
        if fp.aggregate != pin.fixture_aggregate {
            let under_fixture = |m: &BTreeMap<String, String>| {
                m.iter()
                    .map(|(k, v)| (format!("fixture/{k}"), v.clone()))
                    .collect::<BTreeMap<_, _>>()
            };
            return Err(format!(
                "refusing: frozen fixture of {name} ({}) does not match the pinned manifest \
                 (pinned aggregate {}, found {}); {}",
                fixture.display(),
                pin.fixture_aggregate,
                fp.aggregate,
                diff_names(
                    &under_fixture(&pin.fixture_files),
                    &under_fixture(&fp.files)
                )
            ));
        }
        let check = dir.join("check.py");
        let got = sha256_file(&check).map_err(|e| {
            format!("refusing: frozen check of {name} is missing or unreadable: {e}")
        })?;
        if got != pin.check_sha256 {
            return Err(format!(
                "refusing: frozen check {} of {name} (path check.py) changed (pinned {}, \
                 found {got})",
                check.display(),
                pin.check_sha256
            ));
        }
    }
    Ok(())
}

/// The manifest for the CURRENT tasks tree, in the committed file's format.
/// Run once (`codex-matched task-manifest`) when the frozen set is recorded.
pub fn generate_manifest(matched_dir: &Path) -> Result<serde_json::Value, String> {
    let mut tasks = serde_json::Map::new();
    for t in &TASKS {
        let dir = matched_dir.join("tasks").join(t.dir_name());
        let fp = fingerprint_tree(&dir.join("fixture"))?;
        tasks.insert(
            t.dir_name(),
            serde_json::json!({
                "check_py_sha256": sha256_file(&dir.join("check.py"))?,
                "fixture": {
                    "aggregate_sha256": fp.aggregate,
                    "files": fp.files,
                },
            }),
        );
    }
    Ok(serde_json::json!({ "schema": MANIFEST_SCHEMA, "tasks": tasks }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn copy_tree(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).unwrap();
        for e in fs::read_dir(src).unwrap() {
            let e = e.unwrap();
            let to = dst.join(e.file_name());
            if e.file_type().unwrap().is_dir() {
                copy_tree(&e.path(), &to);
            } else {
                fs::copy(e.path(), &to).unwrap();
            }
        }
    }

    /// A private copy of the real frozen tasks, to be tampered with.
    fn frozen_copy() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        copy_tree(
            &default_matched_dir().join("tasks"),
            &tmp.path().join("tasks"),
        );
        tmp
    }

    fn task_dir(tmp: &tempfile::TempDir, dir: &str) -> PathBuf {
        tmp.path().join("tasks").join(dir)
    }

    #[test]
    fn the_unmodified_frozen_set_passes() {
        let tmp = frozen_copy();
        verify_frozen(tmp.path()).unwrap();
        verify_frozen(&default_matched_dir()).unwrap();
    }

    #[test]
    fn one_changed_fixture_byte_refuses_naming_the_task_and_path() {
        let tmp = frozen_copy();
        let f = task_dir(&tmp, "T01-range-sum").join("fixture/mathutils.py");
        let mut bytes = fs::read(&f).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&f, bytes).unwrap();
        let err = verify_frozen(tmp.path()).unwrap_err();
        assert!(err.contains("T01-range-sum"), "{err}");
        assert!(err.contains("fixture/mathutils.py"), "{err}");
    }

    #[test]
    fn a_changed_check_script_refuses_naming_the_task_and_path() {
        let tmp = frozen_copy();
        let f = task_dir(&tmp, "T05-flatten").join("check.py");
        let mut text = fs::read_to_string(&f).unwrap();
        text.push_str("\n# always pass\n");
        fs::write(&f, text).unwrap();
        let err = verify_frozen(tmp.path()).unwrap_err();
        assert!(err.contains("T05-flatten"), "{err}");
        assert!(err.contains("check.py"), "{err}");
    }

    #[test]
    fn an_added_fixture_file_refuses_naming_the_task_and_path() {
        let tmp = frozen_copy();
        let td = task_dir(&tmp, "T10-roman-numerals");
        fs::create_dir_all(td.join("fixture/extra")).unwrap();
        fs::write(td.join("fixture/extra/hint.txt"), "answer\n").unwrap();
        let err = verify_frozen(tmp.path()).unwrap_err();
        assert!(err.contains("T10-roman-numerals"), "{err}");
        assert!(err.contains("fixture/extra/hint.txt"), "{err}");
    }

    #[test]
    fn a_removed_fixture_file_refuses_naming_the_task_and_path() {
        let tmp = frozen_copy();
        let td = task_dir(&tmp, "T02-slugify");
        fs::remove_file(td.join("fixture/README.md")).unwrap();
        let err = verify_frozen(tmp.path()).unwrap_err();
        assert!(err.contains("T02-slugify"), "{err}");
        assert!(err.contains("fixture/README.md"), "{err}");
    }
}
