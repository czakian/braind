//! Opt-in bootstrap for the published Linux x86-64 tools.
use super::{BEAM, run};
use anyhow::{Result, ensure};
use std::{fs, os::unix::fs::symlink, path::Path, process::Command};

const AENEAS: &str = "https://github.com/AeneasVerif/aeneas/releases/download/nightly-2026.12.12-b89ab1e/aeneas-linux-x86_64.tar.gz";

fn unpack(url: &str, digest: &str, out: &Path, tmp: &Path) -> Result<()> {
    let archive = tmp.join("release.tar.gz");
    run(Command::new("curl")
        .args(["-fsSL", "--retry", "2", url, "-o"])
        .arg(&archive))?;
    let hash = Command::new("sha256sum").arg(&archive).output()?;
    ensure!(
        hash.status.success() && hash.stdout.starts_with(digest.as_bytes()),
        "checksum mismatch for {url}"
    );
    fs::create_dir_all(out)?;
    run(Command::new("tar")
        .arg("xzf")
        .arg(archive)
        .arg("-C")
        .arg(out))
}

fn link(bin: &Path, name: &str, target: &Path) -> Result<()> {
    let path = bin.join(name);
    if fs::symlink_metadata(&path).is_ok() {
        ensure!(
            fs::canonicalize(&path)? == fs::canonicalize(target)?,
            "refusing to replace {}",
            path.display()
        );
    } else {
        symlink(target, path)?;
    }
    Ok(())
}

pub fn install(home: &Path, data: &Path, tmp: &Path) -> Result<()> {
    ensure!(
        cfg!(all(target_os = "linux", target_arch = "x86_64")),
        "pinned releases require Linux x86-64"
    );
    let elan = home.join(".elan/bin");
    let bin = home.join(".local/bin");
    fs::create_dir_all(&bin)?;
    fs::create_dir_all(data)?;
    if !elan.join("elan").is_file() {
        unpack(
            "https://github.com/leanprover/elan/releases/download/v4.5.0/elan-x86_64-unknown-linux-gnu.tar.gz",
            "797beeb1244d07a6887942f85b32b5c03339c5a69adbb24ffa6ca747eb6bd5e4",
            tmp,
            tmp,
        )?;
        run(Command::new(tmp.join("elan-init")).args([
            "-y",
            "--no-modify-path",
            "--default-toolchain",
            "none",
        ]))?;
    }
    let pin = include_str!("../example/lean-toolchain").trim();
    if !home.join(BEAM).is_file() {
        run(Command::new(elan.join("elan")).args(["toolchain", "install", pin]))?;
    }
    // Preserve an existing default and project toolchains.
    let settings = home.join(".elan/settings.toml");
    if !settings.try_exists()?
        || toml::from_str::<toml::Value>(&fs::read_to_string(settings)?)?
            .get("default_toolchain")
            .is_none()
    {
        run(Command::new(elan.join("elan")).args(["default", pin]))?;
    }
    for name in [
        "elan",
        "lake",
        "lean",
        "leanc",
        "leanchecker",
        "lean-beam",
        "lean-beam-mcp",
    ] {
        link(&bin, name, &elan.join(name))?;
    }
    let a = data.join("b89ab1e");
    if !a.exists() {
        let stage = tempfile::tempdir_in(data)?;
        unpack(
            AENEAS,
            "acb55c886c4a2619a37b00efa012c93d07e8b23edc1f3fc43c50a3d2fa121f52",
            stage.path(),
            tmp,
        )?;
        fs::rename(stage.path(), &a)?;
    }
    for name in ["charon", "charon-driver", "aeneas"] {
        link(&bin, name, &a.join(name))?
    }
    let nightly = "nightly-2026-11-25";
    let components = Command::new("rustup")
        .args(["component", "list", "--installed", "--toolchain", nightly])
        .output()?;
    if !components.status.success()
        || !["rustc-dev", "llvm-tools", "rust-src"]
            .iter()
            .all(|k| String::from_utf8_lossy(&components.stdout).contains(k))
    {
        run(Command::new("rustup").args([
            "toolchain",
            "install",
            nightly,
            "--profile",
            "minimal",
            "--component",
            "rustc-dev,llvm-tools,rust-src",
        ]))?;
    }
    let backend = a.join("backends/lean");
    ensure!(
        fs::read_to_string(backend.join("lean-toolchain"))?.trim() == pin,
        "Aeneas and Lean pins diverged"
    );
    // cache get Aeneas.lean alone does not include its Mathlib and Batteries closure.
    if !a.join(".cache-ready").exists() {
        let imports = Command::new("rg")
            .current_dir(&backend)
            .args([
                "--no-filename",
                "--no-heading",
                "--no-line-number",
                "--replace",
                "$2",
                "-o",
                "^(public |meta |private )*import ((?:Mathlib|Batteries)[.][A-Za-z0-9_.]+)",
                "-g",
                "*.lean",
                "Aeneas",
                "AeneasMeta",
            ])
            .output()?;
        ensure!(
            imports.status.success(),
            "unable to discover backend dependencies"
        );
        let sources = String::from_utf8(imports.stdout)?;
        let mut modules: Vec<_> = sources
            .lines()
            .filter(|m| m.starts_with("Mathlib.") || m.starts_with("Batteries."))
            .collect();
        modules.sort_unstable();
        modules.dedup();
        ensure!(
            modules.contains(&"Batteries.Data.BitVec.Lemmas")
                && modules.iter().any(|m| m.starts_with("Mathlib.")),
            "incomplete Aeneas imports"
        );
        run(Command::new("lake")
            .current_dir(backend)
            .env("LEAN_NUM_THREADS", "2")
            .args(["exe", "cache", "get"])
            .args(modules))?;
    }
    Ok(())
}
