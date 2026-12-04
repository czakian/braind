//! The ten frozen BEFORE tasks under evals/firing-baseline/codex-matched/tasks.
//! The prompt digests are pinned here; a drifted prompt, fixture or check
//! refuses before anything is written.

use std::path::{Path, PathBuf};

use crate::fingerprint::sha256_file;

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

/// Read-only check that every frozen task is present and unchanged.
pub fn verify_frozen(matched_dir: &Path) -> Result<(), String> {
    for t in &TASKS {
        let dir = matched_dir.join("tasks").join(t.dir_name());
        let prompt = dir.join("prompt.txt");
        let got = sha256_file(&prompt)?;
        if got != t.prompt_sha256 {
            return Err(format!(
                "refusing: frozen prompt {} changed (pinned {}, found {got})",
                prompt.display(),
                t.prompt_sha256
            ));
        }
        let fixture = dir.join("fixture");
        if !std::fs::read_dir(&fixture).is_ok_and(|mut d| d.next().is_some()) {
            return Err(format!(
                "refusing: frozen fixture {} is missing or empty",
                fixture.display()
            ));
        }
        if !dir.join("check.py").is_file() {
            return Err(format!(
                "refusing: frozen check {} is missing",
                dir.join("check.py").display()
            ));
        }
    }
    Ok(())
}
