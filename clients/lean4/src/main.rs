use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    env, fs,
    io::ErrorKind,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Command,
};
mod setup;
mod smoke;

const BEAM: &str = ".elan/toolchains/leanprover--lean4---v4.36.0/bin/lean-beam-mcp";
const CLIENTS: [(&str, &str, &str); 4] = [
    ("codex", ".codex/config.toml", ".codex/skills"),
    (
        "agy",
        ".gemini/config/mcp_config.json",
        ".gemini/config/skills",
    ),
    ("claude", ".claude.json", ".claude/skills"),
    ("muse", ".config/muse/settings.json", ".config/muse/skills"),
];

fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd.status().with_context(|| format!("starting {cmd:?}"))?;
    ensure!(status.success(), "{cmd:?} returned {status}");
    Ok(())
}

// Read only the relevant registration. Harness CLIs own all configuration writes.
fn registered(config: &Path, expected: &Path) -> Result<bool> {
    let contents = match fs::read_to_string(config) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let (doc, key): (Value, _) = if config.extension().is_some_and(|s| s == "toml") {
        (toml::from_str(&contents)?, "mcp_servers")
    } else {
        (serde_json::from_str(&contents)?, "mcpServers")
    };
    ensure!(
        doc.is_object() && doc.get(key).is_none_or(Value::is_object),
        "invalid MCP config"
    );
    let Some(row) = doc[key].get("lean4") else {
        return Ok(false);
    };
    ensure!(
        row["command"].as_str() == expected.to_str()
            && row
                .get("args")
                .is_none_or(|a| a.as_array().is_some_and(Vec::is_empty))
            && row["disabled"] != true
            && row["enabled"] != false
            && row["url"].is_null()
            && row["serverUrl"].is_null()
            && ["env", "env_vars", "envVars"].iter().all(|key| {
                let v = &row[key];
                v.is_null()
                    || v.as_object().is_some_and(|o| o.is_empty())
                    || v.as_array().is_some_and(Vec::is_empty)
            }),
        "conflicting or disabled lean4 entry in {}. Resolve it before installing",
        config.display()
    );
    Ok(true)
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn client_paths(home: &Path, client: &str) -> (PathBuf, PathBuf) {
    match client {
        "codex" => {
            let root = non_empty_env_path("CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
            (root.join("config.toml"), root.join("skills"))
        }
        "agy" => {
            let cfg_dir =
                non_empty_env_path("AGY_CONFIG_DIR").unwrap_or_else(|| home.join(".gemini/config"));
            let skills_dir =
                non_empty_env_path("AGY_SKILLS_DIR").unwrap_or_else(|| cfg_dir.join("skills"));
            (cfg_dir.join("mcp_config.json"), skills_dir)
        }
        "claude" => (home.join(".claude.json"), home.join(".claude/skills")),
        "muse" => {
            let xdg = non_empty_env_path("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
            (xdg.join("muse/settings.json"), xdg.join("muse/skills"))
        }
        _ => unreachable!("unsupported client {client}"),
    }
}

fn check_payload(path: &Path, expected: &[u8], marker: &Path, replace: bool) -> Result<()> {
    if let Ok(mm) = fs::symlink_metadata(marker) {
        ensure!(
            mm.file_type().is_file(),
            "invalid payload marker {}",
            marker.display()
        );
    }
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if meta.is_dir() && !meta.file_type().is_symlink() {
        bail!("refusing to replace directory {}", path.display());
    }
    if meta.file_type().is_symlink() {
        ensure!(
            replace,
            "unmanaged symlinked skill payload {}",
            path.display()
        );
        return Ok(());
    }
    let current = fs::read(path)?;
    if current == expected {
        return Ok(());
    }
    if let Ok(managed) = fs::read(marker) {
        if current == managed {
            return Ok(());
        }
    }
    ensure!(
        replace,
        "unmanaged or edited lean4 skill payload at {}; pass --replace or --no-skills",
        path.display()
    );
    Ok(())
}

fn atomic_write(dest: &Path, bytes: &[u8]) -> Result<()> {
    let dir = dest.parent().context("missing parent directory")?;
    let stem = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("payload");
    let tmp = dir.join(format!(".{stem}.tmp-{}", std::process::id()));
    fs::write(&tmp, bytes)?;
    if let Err(e) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

fn write_payload(path: &Path, expected: &[u8], marker: &Path, replace: bool) -> Result<()> {
    check_payload(path, expected, marker, replace)?;
    fs::create_dir_all(path.parent().unwrap())?;
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            fs::remove_file(path)?;
        } else {
            let current = fs::read(path)?;
            let managed = fs::read(marker).ok();
            if current != expected && managed.as_deref() != Some(current.as_slice()) {
                let bak = PathBuf::from(format!("{}.bak-braind", path.display()));
                if fs::symlink_metadata(&bak).is_err() {
                    fs::copy(path, &bak)?;
                }
            }
        }
    }
    atomic_write(path, expected)?;
    atomic_write(marker, expected)?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut mode: Option<String> = None;
    let mut no_mcp = false;
    let mut no_skills = false;
    let mut replace = false;
    for arg in &args {
        match arg.as_str() {
            "--check" | "--install" | "--dry-run" | "--verify-braind" => {
                ensure!(mode.is_none(), "multiple mode flags supplied");
                mode = Some(arg.clone());
            }
            "--no-mcp" => no_mcp = true,
            "--no-skills" => no_skills = true,
            "--replace" => replace = true,
            other => bail!(
                "unknown flag {other}; use --check, --install [--no-mcp] [--no-skills] [--replace], --dry-run or --verify-braind"
            ),
        }
    }
    let mode = mode.unwrap_or_else(|| "--install".into());
    ensure!(
        mode == "--install" || (!no_mcp && !no_skills && !replace),
        "--no-mcp, --no-skills and --replace are only valid with --install"
    );
    let home = PathBuf::from(env::var_os("HOME").context("HOME required")?);
    ensure!(home.is_absolute(), "HOME must be absolute");
    let beam = home.join(BEAM);
    let data = home.join(".local/share/braind/lean4");
    if mode == "--verify-braind" {
        // Use this checkout's standalone verifier and the same closed manifest
        // as CI. A second hand-maintained list of Rust and Lean files drifted.
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        return run(Command::new("cargo").current_dir(repo).args([
            "test",
            "--locked",
            "-p",
            "brain-verify",
            "--test",
            "kernel_integrity",
            "--test",
            "repo_verification_manifest",
            "--",
            "--nocapture",
        ]));
    }
    let skill = home.join(".agents/skills/lean4");
    let payload = data.join("skill/SKILL.md");
    let payload_marker = data.join("skill/.SKILL.md.braind-managed");
    let expected_skill = include_str!("../SKILL.md").as_bytes();
    let mut links = Vec::new();
    if !no_skills {
        if mode == "--install" {
            check_payload(&payload, expected_skill, &payload_marker, replace)?;
        }
        links.push((skill.clone(), data.join("skill")));
    }
    for (client, _, _) in CLIENTS {
        let (cfg_path, skills_dir) = client_paths(&home, client);
        if !no_mcp {
            let installed = registered(&cfg_path, &beam)?;
            println!(
                "{client} lean4 {}",
                if installed { "registered" } else { "absent" }
            );
        }
        if !no_skills {
            links.push((skills_dir.join("lean4"), skill.clone()));
        }
    }
    for (path, target) in &links {
        if let Ok(meta) = fs::symlink_metadata(path) {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                bail!("refusing to replace directory {}", path.display());
            }
            if fs::read_link(path).ok().as_ref() != Some(target) && !replace {
                bail!("unmanaged skill {}", path.display());
            }
        }
    }
    if mode == "--dry-run" {
        println!("Would install pinned tools, publish lean4 skill and check 4 MCP clients");
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    if mode == "--install" {
        if !no_mcp || !no_skills {
            for (client, _, _) in CLIENTS {
                run(Command::new(client).arg("--version"))?;
            }
        }
        setup::install(&home, &data, tmp.path())?;
        if !no_skills {
            write_payload(&payload, expected_skill, &payload_marker, replace)?;
            for (path, target) in links {
                fs::create_dir_all(path.parent().unwrap())?;
                match fs::symlink_metadata(&path) {
                    Ok(meta) => {
                        if fs::read_link(&path).ok().as_ref() == Some(&target) {
                            continue;
                        }
                        ensure!(replace, "unmanaged skill {}", path.display());
                        if meta.is_dir() && !meta.file_type().is_symlink() {
                            bail!("refusing to replace directory {}", path.display());
                        }
                        if !meta.file_type().is_symlink() {
                            let bak = PathBuf::from(format!("{}.bak-braind", path.display()));
                            if fs::symlink_metadata(&bak).is_err() {
                                fs::copy(&path, &bak)?;
                            }
                        }
                        fs::remove_file(&path)?;
                        symlink(target, path)?;
                    }
                    Err(_) => symlink(target, path)?,
                }
            }
        }
        fs::create_dir_all(data.join("example"))?;
        for (name, bytes) in smoke::EXAMPLE {
            fs::write(data.join("example").join(name), bytes)?
        }
    }
    for (name, bytes) in smoke::EXAMPLE {
        ensure!(
            fs::read_to_string(data.join("example").join(name))? == bytes,
            "stale example {name}"
        );
        fs::write(tmp.path().join(name), bytes)?;
    }
    smoke::rust_proof(&data, tmp.path())?;
    if mode == "--install" {
        fs::write(data.join("b89ab1e/.cache-ready"), "within_spec\n")?;
    }
    for (client, _, _) in CLIENTS {
        let (path, skills_dir) = client_paths(&home, client);
        if !no_mcp {
            if !registered(&path, &beam)? && mode == "--install" {
                let mut cmd = Command::new(client);
                cmd.args(["mcp", "add"]);
                match client {
                    "codex" => cmd.args(["lean4", "--"]),
                    "agy" => cmd.arg("lean4"),
                    "claude" => cmd.args(["-s", "user", "lean4", "--"]),
                    "muse" => cmd.args(["lean4", "--user", "--"]),
                    _ => bail!("unsupported client"),
                };
                run(cmd.arg(&beam))?;
            }
            ensure!(registered(&path, &beam)?, "{client} registration missing");
        }
        if !no_skills {
            ensure!(
                fs::read_to_string(skills_dir.join("lean4/SKILL.md"))?
                    == include_str!("../SKILL.md"),
                "{client} skill missing or stale"
            );
        }
        if !no_mcp {
            smoke::mcp(client, &beam, tmp.path()).with_context(|| format!("{client} failed"))?;
            println!("{client} configuration, skill and Beam proof check passed");
        }
    }
    if no_mcp {
        smoke::mcp("tools", &beam, tmp.path()).context("lean-beam-mcp check failed")?;
        println!("lean4 tools and Beam proof check passed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn check_config_without_replacing_existing_entries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cmd = Path::new("/beam");
        let path = dir.path().join("config.toml");
        assert!(!registered(&path, cmd)?);
        fs::write(&path, "[mcp_servers.lean4]\ncommand='/beam'")?;
        assert!(registered(&path, cmd)?);
        fs::write(&path, "[mcp_servers.lean4]\ncommand='/other'")?;
        assert!(registered(&path, cmd).is_err());
        let path = dir.path().join("settings.json");
        for row in [
            r#"{"command":"/beam","disabled":true}"#,
            r#"{"command":"/beam","args":["other"]}"#,
            r#"{"command":"/beam","args":null}"#,
            r#"{"command":"/beam","env":{"X":"override"}}"#,
        ] {
            fs::write(&path, format!(r#"{{"mcpServers":{{"lean4":{row}}}}}"#))?;
            assert!(registered(&path, cmd).is_err());
        }
        fs::write(
            &path,
            r#"{"mcpServers":{"lean4":{"command":"/beam","args":[]}}}"#,
        )?;
        assert!(registered(&path, cmd)?);
        Ok(())
    }

    #[test]
    fn shared_skill_payload_preserves_edits_and_refuses_symlinks_without_replace() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let payload = dir.path().join("skill/SKILL.md");
        let marker = dir.path().join("skill/.SKILL.md.braind-managed");
        let bak = dir.path().join("skill/SKILL.md.bak-braind");

        // Fresh install writes payload and managed baseline.
        write_payload(&payload, b"v1", &marker, false)?;
        assert_eq!(fs::read(&payload)?, b"v1");
        assert_eq!(fs::read(&marker)?, b"v1");

        // Managed update succeeds without --replace.
        write_payload(&payload, b"v2", &marker, false)?;
        assert_eq!(fs::read(&payload)?, b"v2");

        // Local edit refuses without --replace, preserves edit, then backs up once on --replace.
        fs::write(&payload, b"local-edit")?;
        assert!(check_payload(&payload, b"v3", &marker, false).is_err());
        assert_eq!(fs::read(&payload)?, b"local-edit");
        write_payload(&payload, b"v3", &marker, true)?;
        assert_eq!(fs::read(&payload)?, b"v3");
        assert_eq!(fs::read(&bak)?, b"local-edit");

        // Symlinked payload refuses without --replace and never writes through target on --replace.
        let target = dir.path().join("outside.md");
        fs::write(&target, b"keep-me")?;
        fs::remove_file(&payload)?;
        symlink(&target, &payload)?;
        assert!(check_payload(&payload, b"v4", &marker, false).is_err());
        write_payload(&payload, b"v4", &marker, true)?;
        assert!(!fs::symlink_metadata(&payload)?.file_type().is_symlink());
        assert_eq!(fs::read(&payload)?, b"v4");
        assert_eq!(fs::read(&target)?, b"keep-me");

        // Symlinked marker is always refused (even with --replace).
        let marker_target = dir.path().join("marker-outside");
        fs::write(&marker_target, b"victim")?;
        fs::remove_file(&marker)?;
        symlink(&marker_target, &marker)?;
        assert!(check_payload(&payload, b"v5", &marker, false).is_err());
        assert!(write_payload(&payload, b"v5", &marker, true).is_err());
        assert_eq!(fs::read(&marker_target)?, b"victim");
        Ok(())
    }
}
