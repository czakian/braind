//! `codex-matched prepare`: build a fresh, pin-verified scratch CODEX_HOME arm
//! outside the live ~/.codex, in two phases.
//!
//! Phase 1 ([`verify`]) is WRITE-FREE: every refusal happens here, with the
//! scratch still absent and every input untouched (A9.5). Phase 2
//! ([`write_layout`]) creates the layout and writes `prepared.json` LAST, so a
//! phase-2 failure leaves a scratch that `execute` refuses.

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::fingerprint::{
    aggregate, diff_names, fingerprint_tree, sha256_hex, walk_followed, Kind,
};
use crate::pin::{self, Pin};
use crate::tasks;

pub struct Env {
    /// The live ~/.codex: a read-only input, never a write destination.
    pub live_codex: PathBuf,
    pub braind_home: PathBuf,
    pub braind_bin: PathBuf,
}

impl Env {
    pub fn from_process() -> Result<Env, String> {
        let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?);
        Ok(Env {
            live_codex: home.join(".codex"),
            braind_home: std::env::var_os("BRAIND_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".braind")),
            braind_bin: home.join(".local/bin/braind"),
        })
    }
}

#[derive(Default)]
pub struct Args {
    pub scratch: PathBuf,
    pub pin: Option<PathBuf>,
    pub agents_file: Option<PathBuf>,
    pub skills_dir: Option<PathBuf>,
    pub extra_config: Vec<PathBuf>,
    pub arm: Option<String>,
}

/// Everything phase 1 verified; phase 2 only writes it.
struct Plan {
    scratch: PathBuf,
    arm: String,
    pin: Pin,
    agents_bytes: Vec<u8>,
    skills_src: PathBuf,
    config_text: String,
    extra_sha256: Vec<String>,
    auth_bytes: Option<Vec<u8>>,
    plugins_src: PathBuf,
    plugins_aggregate: String,
}

pub fn run(args: &Args, env: &Env, matched_dir: &Path) -> Result<PathBuf, String> {
    let plan = verify(args, env, matched_dir)?;
    write_layout(&plan)?;
    Ok(plan.scratch.join("home/.codex"))
}

// ---------------------------------------------------------------- phase 1

fn verify(args: &Args, env: &Env, matched_dir: &Path) -> Result<Plan, String> {
    tasks::verify_frozen(matched_dir)?;
    let scratch = guard_scratch(&args.scratch, &env.live_codex)?;
    let pin_path = args
        .pin
        .clone()
        .unwrap_or_else(|| matched_dir.join("pinned-before-inputs.json"));
    let pin = pin::load(&pin_path)?;

    let agents_src = args
        .agents_file
        .clone()
        .unwrap_or_else(|| env.live_codex.join("AGENTS.md"));
    let skills_src = args
        .skills_dir
        .clone()
        .unwrap_or_else(|| env.live_codex.join("skills"));
    let agents_bytes = verify_pinned_sources(&pin, &agents_src, &skills_src)?;

    let (config_text, extra_sha256) = assemble_config(&pin, args, env)?;

    // The live plugin source is fingerprinted read-only; only a genuinely
    // absent tree is empty.
    let plugins_src = env.live_codex.join("plugins");
    let plugins_aggregate = match live_plugins_state(&plugins_src)? {
        PluginsSource::Tree => fingerprint_tree(&plugins_src)?.aggregate,
        PluginsSource::Absent => aggregate(&Default::default()),
    };
    let auth_bytes = read_live_auth(&env.live_codex.join("auth.json"))?;

    Ok(Plan {
        scratch,
        arm: args.arm.clone().unwrap_or_else(|| "before".into()),
        pin,
        agents_bytes,
        skills_src,
        config_text,
        extra_sha256,
        auth_bytes,
        plugins_src,
        plugins_aggregate,
    })
}

/// Only genuine absence (`symlink_metadata` NotFound) skips auth.json. A
/// dangling symlink, non-regular file, or unreadable entry refuses loudly.
fn read_live_auth(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "refusing: live auth.json {} cannot be inspected ({e})",
                path.display()
            ))
        }
        Ok(_) => {}
    }
    match fs::metadata(path) {
        Ok(m) if m.is_file() => fs::read(path).map(Some).map_err(|e| {
            format!(
                "refusing: live auth.json {} cannot be read ({e})",
                path.display()
            )
        }),
        Ok(_) => Err(format!(
            "refusing: live auth.json {} is not a regular file",
            path.display()
        )),
        Err(e) => Err(format!(
            "refusing: live auth.json {} is a dangling symlink or unreadable ({e})",
            path.display()
        )),
    }
}

enum PluginsSource {
    Tree,
    Absent,
}

/// Only a path that genuinely does not exist (`symlink_metadata` NotFound) is
/// an empty plugin cache. A permission or other IO error, a path through a
/// file, a non-directory, or a dangling link all refuse: preparing an empty
/// cache from them would silently measure a different arm.
fn live_plugins_state(path: &Path) -> Result<PluginsSource, String> {
    let refuse = |why: String| {
        format!(
            "refusing: the live plugin path {} {why}; it is neither a readable directory nor \
             absent, so the plugin cache cannot be frozen faithfully",
            path.display()
        )
    };
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // NotFound is also what a dangling live codex home reports for
            // every path beneath it; only a real parent makes it genuine.
            let home = path.parent().unwrap_or(path);
            return match fs::metadata(home) {
                Ok(m) if m.is_dir() => Ok(PluginsSource::Absent),
                _ => Err(format!(
                    "refusing: the live codex home {} is not a readable directory (dangling \
                     link or missing), so the absence of {} proves nothing about the plugin \
                     cache",
                    home.display(),
                    path.display()
                )),
            };
        }
        Err(e) => return Err(refuse(format!("cannot be inspected ({e})"))),
        Ok(_) => {}
    }
    // Followed, so a link to a real directory is the directory it names.
    match fs::metadata(path) {
        Ok(m) if m.is_dir() => Ok(PluginsSource::Tree),
        Ok(_) => Err(refuse("is not a directory".into())),
        Err(e) => Err(refuse(format!("cannot be read ({e})"))),
    }
}

/// DIR must not exist and, resolved through every existing ancestor, must lie
/// outside the live ~/.codex (cf. run_arm.py assert_scratch_outside_live).
fn guard_scratch(scratch: &Path, live_codex: &Path) -> Result<PathBuf, String> {
    let abs = std::path::absolute(scratch)
        .map_err(|e| format!("cannot resolve --scratch {}: {e}", scratch.display()))?;
    if fs::symlink_metadata(&abs).is_ok() {
        return Err(format!(
            "refusing: scratch {} already exists; prepare requires a fresh scratch. Use a new \
             --scratch or remove the old tree yourself",
            abs.display()
        ));
    }
    let resolved = resolve_path(&abs)?;
    if resolved != abs && fs::symlink_metadata(&resolved).is_ok() {
        return Err(format!(
            "refusing: scratch {} (resolving to {}) already exists; prepare requires a fresh \
             scratch",
            abs.display(),
            resolved.display()
        ));
    }
    let live = resolve_path(live_codex)
        .or_else(|_| std::path::absolute(live_codex))
        .map_err(|e| {
            format!(
                "cannot resolve the live codex home {}: {e}",
                live_codex.display()
            )
        })?;
    if resolved.starts_with(&live) {
        return Err(format!(
            "refusing: scratch {} is inside the live codex home {}; a measured arm must never \
             write into the live tree",
            resolved.display(),
            live.display()
        ));
    }
    Ok(resolved)
}

/// `path` with every existing component resolved through the filesystem
/// (symlinks followed) and the not-yet-existing tail joined on, `.` and `..`
/// resolved LEXICALLY against the path built so far. Because `cur` is already
/// symlink-free when a `..` pops it, the result is what the kernel would
/// create, and a `..` can never survive into the containment check.
pub(crate) fn resolve_path(path: &Path) -> Result<PathBuf, String> {
    use std::path::Component;
    let mut cur = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => cur.push(c.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                cur.pop();
            }
            Component::Normal(n) => {
                cur.push(n);
                match fs::symlink_metadata(&cur) {
                    Ok(_) => {
                        cur = fs::canonicalize(&cur)
                            .map_err(|e| format!("cannot resolve {}: {e}", cur.display()))?;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("cannot inspect {}: {e}", cur.display())),
                }
            }
        }
    }
    Ok(cur)
}

/// AGENTS sha256 and the skills aggregate must equal the pin (A2). Mismatches
/// are collected so the refusal names every offending path. Returns the AGENTS
/// bytes that were verified.
fn verify_pinned_sources(
    pin: &Pin,
    agents_src: &Path,
    skills_src: &Path,
) -> Result<Vec<u8>, String> {
    let mut problems = Vec::new();
    let agents_bytes = match fs::read(agents_src) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            problems.push(format!(
                "pinned AGENTS.md input {} is missing (pin requires sha256 {})",
                agents_src.display(),
                pin.agents_sha256
            ));
            None
        }
        Err(e) => return Err(format!("cannot read {}: {e}", agents_src.display())),
    };
    if let Some(b) = &agents_bytes {
        let got = sha256_hex(b);
        if got != pin.agents_sha256 {
            problems.push(format!(
                "AGENTS.md {} does not match the pin (pinned sha256 {}, source sha256 {got})",
                agents_src.display(),
                pin.agents_sha256
            ));
        }
    }
    if !fs::metadata(skills_src).is_ok_and(|m| m.is_dir()) {
        problems.push(format!(
            "pinned skills input {} is missing (pin requires aggregate {})",
            skills_src.display(),
            pin.skills_aggregate
        ));
    } else {
        let fp = fingerprint_tree(skills_src)?;
        if fp.aggregate != pin.skills_aggregate {
            problems.push(format!(
                "skills {} do not match the pin (pinned aggregate {}, source aggregate {}; {})",
                skills_src.display(),
                pin.skills_aggregate,
                fp.aggregate,
                diff_names(&pin.skills_files, &fp.files)
            ));
        }
    }
    if problems.is_empty() {
        Ok(agents_bytes.unwrap_or_default())
    } else {
        Err(format!(
            "refusing: inputs differ from the pinned BEFORE inputs, so the arm would not be \
             comparable to BEFORE: {}. Supply the pinned inputs via --agents-file/--skills-dir or \
             record a new matched control",
            problems.join("; ")
        ))
    }
}

fn toml_str(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

/// config.toml assembled IN MEMORY (run_arm.py prepare_home 4745-4771, with the
/// resolve_prepare_inputs 4280-4286 extra-config reads): model and effort from
/// the pin, approval_policy="never" and sandbox_mode="danger-full-access" (A1,
/// live value: workspace-write makes MCP calls need approval, which
/// approval_policy=never then blocks), the brains MCP via `braind connect`,
/// then each --extra-config. Parsed and checked against the pin before any write.
fn assemble_config(pin: &Pin, args: &Args, env: &Env) -> Result<(String, Vec<String>), String> {
    let mut text = format!(
        "model = {}\nmodel_reasoning_effort = {}\napproval_policy = \"never\"\n\
         sandbox_mode = \"danger-full-access\"\n\n[mcp_servers.brains]\ncommand = {}\n\
         args = [\"connect\"]\n\n[mcp_servers.brains.env]\nBRAIND_HOME = {}\n",
        toml_str(&pin.model),
        toml_str(&pin.effort),
        toml_str(&env.braind_bin.to_string_lossy()),
        toml_str(&env.braind_home.to_string_lossy()),
    );
    let mut extra_sha256 = Vec::new();
    for path in &args.extra_config {
        let bytes = fs::read(path)
            .map_err(|e| format!("cannot read --extra-config {}: {e}", path.display()))?;
        let frag = String::from_utf8(bytes.clone())
            .map_err(|_| format!("--extra-config {} is not UTF-8", path.display()))?;
        // Appended after the brains tables, a top-level key would silently land
        // inside them, so a fragment is also checked on its own.
        let table: toml::Table = frag.parse().map_err(|e| {
            format!(
                "refusing: --extra-config {} does not parse as TOML ({e})",
                path.display()
            )
        })?;
        check_pinned_settings(
            &table,
            pin,
            &format!("--extra-config {}", path.display()),
            false,
        )?;
        let shown = std::path::absolute(path).unwrap_or_else(|_| path.clone());
        text.push_str(&format!("\n# --extra-config {}\n{frag}", shown.display()));
        if !text.ends_with('\n') {
            text.push('\n');
        }
        extra_sha256.push(sha256_hex(&bytes));
    }
    let table: toml::Table = text
        .parse()
        .map_err(|e| format!("refusing: the assembled config.toml does not parse as TOML ({e})"))?;
    check_pinned_settings(&table, pin, "the assembled config.toml", true)?;
    Ok((text, extra_sha256))
}

fn check_pinned_settings(
    table: &toml::Table,
    pin: &Pin,
    what: &str,
    required: bool,
) -> Result<(), String> {
    for (key, want) in [
        ("approval_policy", &pin.approval_policy),
        ("sandbox_mode", &pin.sandbox_mode),
    ] {
        match table.get(key) {
            Some(v) if v.as_str() == Some(want) => {}
            Some(v) => {
                return Err(format!(
                    "refusing: {what} sets {key} = {v}, but the pin requires {key} = \"{want}\"; \
                     a measured arm must run the pinned settings"
                ))
            }
            None if required => {
                return Err(format!(
                    "refusing: {what} lacks {key} (pin requires \"{want}\")"
                ))
            }
            None => {}
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- phase 2

fn write_layout(plan: &Plan) -> Result<(), String> {
    let io = |what: &str, e: std::io::Error| format!("{what}: {e}");
    let scratch = &plan.scratch;
    let codex = scratch.join("home/.codex");
    if let Some(parent) = scratch.parent() {
        fs::create_dir_all(parent).map_err(|e| io("create scratch parent", e))?;
    }
    fs::create_dir(scratch).map_err(|e| io("create scratch (it must not exist)", e))?;
    fs::create_dir_all(&codex).map_err(|e| io("create CODEX_HOME", e))?;
    set_mode(&codex, 0o700)?;

    if let Some(bytes) = &plan.auth_bytes {
        let dst = codex.join("auth.json");
        fs::write(&dst, bytes).map_err(|e| io("write auth.json", e))?;
        set_mode(&dst, 0o600)?;
    }
    fs::write(codex.join("AGENTS.md"), &plan.agents_bytes).map_err(|e| io("write AGENTS.md", e))?;

    let skills = codex.join("skills");
    copy_dereferenced(&plan.skills_src, &skills)?;
    let got = fingerprint_tree(&skills)?.aggregate;
    if got != plan.pin.skills_aggregate {
        return Err(format!(
            "refusing: the copied skills tree {} (aggregate {got}) does not reproduce the pin \
             ({}); the source changed during prepare",
            skills.display(),
            plan.pin.skills_aggregate
        ));
    }

    freeze_plugins(plan, &codex.join("plugins"))?;

    let home_skills = scratch.join("home/.agents/skills");
    fs::create_dir_all(&home_skills).map_err(|e| io("create HOME-level skills dir", e))?;
    set_mode(&home_skills, 0o555)?;

    let config_path = codex.join("config.toml");
    fs::write(&config_path, &plan.config_text).map_err(|e| io("write config.toml", e))?;

    let empty = aggregate(&Default::default());
    let rows = [
        ("config.toml", sha256_hex(plan.config_text.as_bytes())),
        ("AGENTS.md", sha256_hex(&plan.agents_bytes)),
        ("skills", plan.pin.skills_aggregate.clone()),
        ("plugins", plan.plugins_aggregate.clone()),
        ("home-skills", empty.clone()),
    ];
    let inputs_fingerprint = sha256_hex(
        rows.iter()
            .map(|(k, v)| format!("{k}\0{v}"))
            .collect::<Vec<_>>()
            .join("\n")
            .as_bytes(),
    );
    let prepared = json!({
        "schema": "codex-matched/prepared@1",
        "arm": plan.arm,
        "pin_sha256": plan.pin.sha256,
        "model": plan.pin.model,
        "effort": plan.pin.effort,
        "inputs_fingerprint": inputs_fingerprint,
        "plugins_aggregate": plan.plugins_aggregate,
        "home_skills_aggregate": empty,
        "extra_config_sha256": plan.extra_sha256,
    });
    // prepared.json LAST, and atomically: without it the scratch is unusable.
    let tmp = scratch.join("prepared.json.tmp");
    let body = serde_json::to_vec_pretty(&prepared).map_err(|e| e.to_string())?;
    fs::write(&tmp, body).map_err(|e| io("write prepared.json", e))?;
    fs::rename(&tmp, scratch.join("prepared.json")).map_err(|e| io("publish prepared.json", e))
}

/// Freeze the plugin skill roots before the first measured task (run_arm.py
/// freeze_plugin_skill_roots 4603-4687: genuine BEFORE T01 saw zero plugin
/// roots and T02-T10 five because Codex populated plugins/cache during T01).
/// The live tree is copied with links dereferenced, verified against the
/// phase-1 fingerprint, then every directory (0555) and
/// regular file loses its write bits (mode & !0o222, so 0755 -> 0555). An absent live
/// tree freezes as an empty read-only directory.
fn freeze_plugins(plan: &Plan, dst: &Path) -> Result<(), String> {
    match live_plugins_state(&plan.plugins_src)? {
        PluginsSource::Tree => copy_dereferenced(&plan.plugins_src, dst)?,
        PluginsSource::Absent => {
            fs::create_dir(dst).map_err(|e| format!("create {}: {e}", dst.display()))?
        }
    }
    let got = fingerprint_tree(dst)?.aggregate;
    if got != plan.plugins_aggregate {
        return Err(format!(
            "refusing: the frozen plugin copy {} (aggregate {got}) does not reproduce the live \
             tree fingerprinted in phase 1 ({}); the live plugin tree changed during prepare",
            dst.display(),
            plan.plugins_aggregate
        ));
    }
    let mut dirs = vec![dst.to_path_buf()];
    let mut files = Vec::new();
    walk_followed(dst, &mut |e| {
        match e.kind {
            Kind::Dir => dirs.push(e.path.clone()),
            Kind::File => files.push(e.path.clone()),
            // A dangling link has no mode of its own to freeze.
            Kind::Dangling => {}
        }
        Ok(())
    })?;
    // Only the write bits go: an executable plugin hook or helper must still run.
    for f in &files {
        let mode = fs::metadata(f)
            .map_err(|e| e.to_string())?
            .permissions()
            .mode();
        set_mode(f, mode & 0o7777 & !0o222)?;
    }
    // Deepest first, so a directory is frozen only after its children.
    for d in dirs.iter().rev() {
        set_mode(d, 0o555)?;
    }
    for f in &files {
        if fs::metadata(f)
            .map_err(|e| e.to_string())?
            .permissions()
            .mode()
            & 0o222
            != 0
        {
            return Err(format!(
                "refusing: {} could not be made read-only",
                f.display()
            ));
        }
    }
    for d in &dirs {
        if fs::metadata(d)
            .map_err(|e| e.to_string())?
            .permissions()
            .mode()
            & 0o222
            != 0
        {
            return Err(format!(
                "refusing: {} could not be made read-only",
                d.display()
            ));
        }
    }
    Ok(())
}

fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|e| format!("chmod {}: {e}", path.display()))
}

/// Copy `src` to `dst` following links, so later changes to a link target
/// cannot move the copied bytes; a dangling link is recreated as a link, so the
/// copy fingerprints exactly like its source (sentinel rows included).
pub(crate) fn copy_dereferenced(src: &Path, dst: &Path) -> Result<(), String> {
    let err = |what: &str, p: &Path, e: std::io::Error| format!("{what} {}: {e}", p.display());
    fs::create_dir(dst).map_err(|e| err("create", dst, e))?;
    walk_followed(src, &mut |e| {
        let to = dst.join(&e.rel);
        match e.kind {
            Kind::Dir => fs::create_dir(&to).map_err(|x| err("create", &to, x)),
            Kind::File => fs::copy(&e.path, &to)
                .map(|_| ())
                .map_err(|x| err("copy to", &to, x)),
            Kind::Dangling => {
                let target = fs::read_link(&e.path).map_err(|x| err("read link", &e.path, x))?;
                symlink(target, &to).map_err(|x| err("link", &to, x))
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A phase-2 failure (the live plugin tree moved after phase 1) must leave
    /// the scratch without prepared.json.
    #[test]
    fn a_plugin_tree_that_moves_between_phases_never_yields_prepared_json() {
        let tmp = tempfile::tempdir().unwrap();
        let skills = tmp.path().join("skills");
        fs::create_dir_all(&skills).unwrap();
        fs::write(skills.join("s.md"), "s\n").unwrap();
        let fp = fingerprint_tree(&skills).unwrap();
        let plugins = tmp.path().join("plugins");
        fs::create_dir_all(&plugins).unwrap();
        fs::write(plugins.join("p.md"), "before\n").unwrap();
        let plan = Plan {
            scratch: tmp.path().join("scratch"),
            arm: "before".into(),
            pin: Pin {
                sha256: String::new(),
                agents_sha256: String::new(),
                model: "m".into(),
                effort: "e".into(),
                approval_policy: "never".into(),
                sandbox_mode: "danger-full-access".into(),
                skills_files: fp.files,
                skills_aggregate: fp.aggregate,
            },
            agents_bytes: b"a".to_vec(),
            skills_src: skills,
            config_text: String::new(),
            extra_sha256: vec![],
            auth_bytes: None,
            plugins_aggregate: fingerprint_tree(&plugins).unwrap().aggregate,
            plugins_src: plugins.clone(),
        };
        fs::write(plugins.join("p.md"), "after\n").unwrap();
        let err = write_layout(&plan).unwrap_err();
        assert!(err.contains("changed during prepare"), "{err}");
        assert!(!plan.scratch.join("prepared.json").exists());
        assert!(!plan.scratch.join("prepared.json.tmp").exists());
        for d in [
            plan.scratch.join("home/.codex/plugins"),
            plan.scratch.join("home/.codex/skills"),
        ] {
            let _ = fs::set_permissions(&d, fs::Permissions::from_mode(0o755));
        }
    }
}
