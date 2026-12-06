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
