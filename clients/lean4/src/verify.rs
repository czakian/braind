//! Replay the daemon's local proofs against the current Rust sources.
use super::{run, smoke};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{env, fs, path::Path, process::Command};

pub(super) fn verify(data: &Path) -> Result<()> {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let build = tempfile::Builder::new()
        .prefix("braind-proof-")
        .tempdir_in(env::var_os("TMPDIR").unwrap_or_else(|| "/var/tmp".into()))?;
    let tmp = build.path().join("verification");
    fs::create_dir(&tmp)?;
    // Copy only source inputs. No stale .olean or .llbc can satisfy this check.
    for file in [
        "crates/brain-decide/src/budget_kernel.rs",
        "crates/brain-decide/src/consensus_kernel.rs",
        "crates/brain-embed/src/maxsim.rs",
        "crates/brain-search/src/think/page.rs",
        "crates/brain-store/src/bus/advance.rs",
        "crates/brain-verify/src/freshness_kernel.rs",
        "crates/brain-verify/src/triage_kernel.rs",
        "verification/lean-toolchain",
        "verification/kernels.rs",
        "verification/Controls.lean",
        "verification/Partitions.lean",
        "verification/MaxSim.lean",
        "verification/DecideVerify.lean",
        "verification/Audit.lean",
    ] {
        let dest = build.path().join(file);
        fs::create_dir_all(dest.parent().unwrap())?;
        fs::copy(repo.join(file), dest).with_context(|| format!("copy {file}"))?;
    }
    fs::copy(
        repo.join("clients/lean4/example/ProofIndex.lean"),
        tmp.join("ProofIndex.lean"),
    )?;

    let toolchain = data.join("b89ab1e");
    let lean_path = smoke::lean_path(data, &tmp)?;
    run(Command::new(toolchain.join("charon"))
        .current_dir(&tmp)
        .env("TMPDIR", &tmp)
        .args([
            "rustc",
            "--preset=aeneas",
            "--sysroot",
            "default",
            "--",
            "--crate-type=lib",
            "--edition=2021",
            "kernels.rs",
        ]))?;
    smoke::check_llbc(&tmp.join("kernels.llbc"))?;
    run(Command::new(toolchain.join("aeneas"))
        .current_dir(&tmp)
        .args(["-backend", "lean", "kernels.llbc"]))?;

    for module in [
        "Kernels",
        "Controls",
        "Partitions",
        "MaxSim",
        "DecideVerify",
        "ProofIndex",
        "Audit",
    ] {
        println!("Checking {module}.lean");
        let mut lean = Command::new("lean");
        lean.current_dir(&tmp)
            .env("TMPDIR", &tmp)
            .env("LEAN_PATH", &lean_path)
            .args(["-j1", "-M4200", "-DwarningAsError=true"]);
        if module != "Audit" {
            lean.arg("-o").arg(format!("{module}.olean"));
        }
        let output = lean.arg(format!("{module}.lean")).output()?;
        ensure!(
            output.status.success(),
            "{module} failed ({})\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if module == "Audit" {
            let checked: Value = serde_json::from_slice(&output.stdout)?;
            let expected: Value =
                serde_json::from_slice(&fs::read(repo.join("verification/index.json"))?)?;
            ensure!(
                checked == expected,
                "Review the changed claims, dependencies and axioms before updating verification/index.json. Actual index\n{checked:#}"
            );
            println!(
                "Braind verified {} claims against freshly extracted Rust (Lean {})",
                checked["claims"].as_array().context("claims array")?.len(),
                checked["lean"]
            );
        }
    }
    Ok(())
}
