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
mod verify;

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
            other => bail!("unknown flag {other}; use --check, --install [--no-mcp] [--no-skills] [--replace], --dry-run or --verify-braind"),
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
        return verify::verify(&data);
    }
    let skill = home.join(".agents/skills/lean4");
    let mut links = Vec::new();
    if !no_skills {
        links.push((skill.clone(), data.join("skill")));
    }
    for (client, config, dir) in CLIENTS {
        if !no_mcp {
            let installed = registered(&home.join(config), &beam)?;
            println!(
                "{client} lean4 {}",
                if installed { "registered" } else { "absent" }
            );
        }
        if !no_skills {
            links.push((home.join(dir).join("lean4"), skill.clone()));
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
            fs::create_dir_all(data.join("skill"))?;
            fs::write(data.join("skill/SKILL.md"), include_str!("../SKILL.md"))?;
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
    for (client, config, dir) in CLIENTS {
        if !no_mcp {
            let path = home.join(config);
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
                fs::read_to_string(home.join(dir).join("lean4/SKILL.md"))?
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
}
