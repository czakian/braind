//! Unit tests for the stage-2 planner (hooks item 79). They live beside, not
//! inside, hooks.rs so the install line budget counts only shipped code.

use super::*;
use crate::install::codex::sha;
use serde_json::json;

const M: &str = "/opt/braind hook session-start --harness codex";

fn home() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

/// hooks.json as the installer writes it, plus `extra` user groups after the owned one.
fn scaffold(extra: usize) -> String {
    let mut groups = vec![json!({"hooks":[{"type":"command","command":M}]})];
    groups.extend((0..extra).map(|_| json!({"hooks":[]})));
    let doc = json!({"description": DESCRIPTION_7E4F223, "hooks": {"SessionStart": groups}});
    serde_json::to_string_pretty(&doc).unwrap() + "\n"
}

fn put(home: &Path, name: &str, text: &str) {
    fs::write(home.join(name), text).unwrap();
}

/// The live shape: a created hooks.json and a v3 record vouching for its bytes.
fn live(home: &Path, state_sha: Option<&str>) -> String {
    let text = scaffold(0);
    put(home, "hooks.json", &text);
    let mut state = json!({"version":3,"created_hooks_json":true,"commands":[M]});
    if let Some(s) = state_sha {
        state["installed_sha256"] = s.into();
    }
    put(home, STATE, &state.to_string());
    text
}

fn write_text<'a>(p: Planned<'a>) -> &'a str {
    match p {
        Planned::Write(t) => t,
        _ => panic!("expected Write"),
    }
}

fn state_json(plan: &Plan) -> Value {
    serde_json::from_str(write_text(plan.planned_state())).unwrap()
}

fn groups(text: &str) -> Vec<Value> {
    let v: Value = serde_json::from_str(text).unwrap();
    v["hooks"]["SessionStart"].as_array().unwrap().clone()
}

#[test]
fn install_on_a_fresh_home_plans_the_file_and_a_state_vouching_for_its_bytes() {
    let h = home();
    let plan = plan_install(h.path(), M).unwrap_or_else(|e| panic!("{e}"));
    let text = write_text(plan.planned_file());
    let st = state_json(&plan);
    assert_eq!(st["created_hooks_json"], true);
    assert_eq!(st["commands"], json!([M]));
    assert_eq!(st["installed_sha256"], sha(text.as_bytes()));
    assert_eq!(plan.target(), h.path().join("hooks.json"));
    assert_eq!(plan.state_path(), h.path().join(STATE));
}

#[test]
fn rerunning_after_only_the_file_landed_would_flip_created_so_settle_reads_the_plan() {
    // HAZARD PIN: `apply` publishes hooks.json before the state file. A crash
    // between the two makes a re-plan see an existing file and record
    // created_hooks_json=false, where the uninterrupted run wrote true. That is
    // why item 64 settles from the begun row's `forward` text, never by re-planning.
    let h = home();
    let first = plan_install(h.path(), M).unwrap_or_else(|e| panic!("{e}"));
    put(h.path(), "hooks.json", write_text(first.planned_file()));
    let again = plan_install(h.path(), M).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(state_json(&again)["created_hooks_json"], false);
}

#[test]
fn uninstall_of_the_proven_live_shape_removes_the_file_and_the_record() {
    let h = home();
    live(h.path(), Some(&sha(scaffold(0).as_bytes())));
    let plan = plan_uninstall(h.path(), M).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(plan.planned_file(), Planned::Remove));
    assert!(matches!(plan.planned_state(), Planned::Remove));
}

#[test]
fn a_user_added_empty_group_is_kept_even_though_only_empties_remain() {
    let h = home();
    let proven = sha(scaffold(0).as_bytes());
    live(h.path(), Some(&proven));
    put(h.path(), "hooks.json", &scaffold(1)); // user appended `{"hooks":[]}`
    let plan = plan_uninstall(h.path(), M).unwrap_or_else(|e| panic!("{e}"));
    let kept = groups(write_text(plan.planned_file()));
    assert_eq!(kept, vec![json!({"hooks":[]}), json!({"hooks":[]})]);
    assert!(matches!(plan.planned_state(), Planned::Remove));
}

#[test]
fn a_user_replaced_scaffolding_shaped_file_is_kept() {
    let h = home();
    let proven = sha(scaffold(0).as_bytes());
    live(h.path(), Some(&proven));
    // Same document, different bytes: the user reformatted it.
    let doc: Value = serde_json::from_str(&scaffold(0)).unwrap();
    put(
        h.path(),
        "hooks.json",
        &serde_json::to_string(&doc).unwrap(),
    );
    let plan = plan_uninstall(h.path(), M).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(plan.planned_file(), Planned::Write(_)));
}

#[test]
fn a_record_without_installed_sha256_has_no_continuity_and_keeps_the_file() {
    let h = home();
    live(h.path(), None);
    let plan = plan_uninstall(h.path(), M).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(plan.planned_file(), Planned::Write(_)));
}

#[test]
fn keeping_the_file_carries_the_prior_continuity_instead_of_restamping() {
    let h = home();
    let first = plan_install(h.path(), M).unwrap_or_else(|e| panic!("{e}"));
    first.apply(false).unwrap();

    let second = plan_install(h.path(), M).unwrap_or_else(|e| panic!("{e}"));
    assert!(
        matches!(second.planned_file(), Planned::Keep),
        "already current"
    );
    assert!(
        matches!(second.planned_state(), Planned::Keep),
        "stamp unchanged"
    );

    // The user appends an empty group: still scaffolding-shaped, but unproven.
    let mut doc: Value =
        serde_json::from_slice(&fs::read(h.path().join("hooks.json")).unwrap()).unwrap();
    doc["hooks"]["SessionStart"]
        .as_array_mut()
        .unwrap()
        .push(json!({"hooks":[]}));
    put(
        h.path(),
        "hooks.json",
        &(serde_json::to_string_pretty(&doc).unwrap() + "\n"),
    );
    let third = plan_install(h.path(), M).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(third.planned_file(), Planned::Keep));
    assert!(
        matches!(third.planned_state(), Planned::Keep),
        "prior value carried"
    );
    let un = plan_uninstall(h.path(), M).unwrap_or_else(|e| panic!("{e}"));
    let kept = groups(write_text(un.planned_file()));
    assert_eq!(kept.len(), 2, "the user's group survives");
}

#[test]
fn an_unsettled_legacy_record_is_an_interrupted_shell_install_and_refuses() {
    let h = home();
    let text = live(h.path(), None);
    let legacy = |settled: Option<bool>| {
        let mut v = json!({"version":2,"created_hooks_json":true,
            "installed_sha256":sha(text.as_bytes()),
            "installed":[{"command":M}]});
        if let Some(s) = settled {
            v["settled"] = s.into();
        }
        v.to_string()
    };
    for unsettled in [Some(false), None] {
        put(h.path(), STATE, &legacy(unsettled));
        for e in [
            plan_install(h.path(), M).err(),
            plan_uninstall(h.path(), M).err(),
        ] {
            let e = e.expect("an unsettled v2 record refuses");
            assert!(e.contains("interrupted shell install"), "{e}");
            assert!(e.contains(&format!("entries that run `{M}`")), "{e}");
            assert!(e.contains("aside, then rerun"), "{e}");
            assert!(!e.contains("install.sh"), "{e}");
        }
    }
    put(h.path(), STATE, &legacy(Some(true)));
    assert!(
        plan_install(h.path(), M).is_ok(),
        "the settled record adopts"
    );
    assert!(
        matches!(
            plan_uninstall(h.path(), M).map(|p| matches!(p.planned_file(), Planned::Remove)),
            Ok(true)
        ),
        "and its installed_sha256 gives continuity"
    );
}

#[test]
fn rewriting_a_user_edited_file_does_not_restamp_and_keeps_user_empty_group() {
    const M2: &str = "/opt/braind-v2 hook session-start --harness codex";
    let h = home();
    plan_install(h.path(), M).unwrap().apply(false).unwrap();
    let orig_sha = sha(&fs::read(h.path().join("hooks.json")).unwrap());

    // User appends an empty SessionStart group `{"hooks":[]}`.
    let mut doc: Value =
        serde_json::from_slice(&fs::read(h.path().join("hooks.json")).unwrap()).unwrap();
    doc["hooks"]["SessionStart"]
        .as_array_mut()
        .unwrap()
        .push(json!({"hooks":[]}));
    put(
        h.path(),
        "hooks.json",
        &(serde_json::to_string_pretty(&doc).unwrap() + "\n"),
    );

    // Re-install with a relocated binary (M2) rewrites hooks.json, but must NOT
    // re-stamp installed_sha256 over the user-edited file.
    let re = plan_install(h.path(), M2).unwrap();
    let rewritten = write_text(re.planned_file());
    let st = state_json(&re);
    assert_eq!(st["installed_sha256"], orig_sha, "must keep prior stamp");
    assert_ne!(
        st["installed_sha256"],
        sha(rewritten.as_bytes()),
        "must not vouch for user-added empty group"
    );
    re.apply(false).unwrap();

    // Uninstall must keep hooks.json and the user's empty group.
    let un = plan_uninstall(h.path(), M2).unwrap();
    let kept = groups(write_text(un.planned_file()));
    assert_eq!(kept, vec![json!({"hooks":[]}), json!({"hooks":[]})]);
    assert!(matches!(un.planned_state(), Planned::Remove));
}

#[test]
fn rewriting_with_extra_event_or_reformatted_file_never_restamps_but_clean_relocation_does() {
    const M2: &str = "/opt/braind-v2 hook session-start --harness codex";

    // Case 1: user adds an empty Stop event array, then binary relocates -> uninstall keeps file.
    let h1 = home();
    plan_install(h1.path(), M).unwrap().apply(false).unwrap();
    let mut doc: Value =
        serde_json::from_slice(&fs::read(h1.path().join("hooks.json")).unwrap()).unwrap();
    doc["hooks"]["Stop"] = json!([]);
    put(
        h1.path(),
        "hooks.json",
        &(serde_json::to_string_pretty(&doc).unwrap() + "\n"),
    );
    plan_install(h1.path(), M2).unwrap().apply(false).unwrap();
    let un1 = plan_uninstall(h1.path(), M2).unwrap();
    assert!(
        matches!(un1.planned_file(), Planned::Write(_)),
        "extra Stop event must survive relocation + uninstall"
    );

    // Case 2: user reformats hooks.json (breaks continuity), then binary relocates -> uninstall keeps file.
    let h2 = home();
    plan_install(h2.path(), M).unwrap().apply(false).unwrap();
    let doc: Value =
        serde_json::from_slice(&fs::read(h2.path().join("hooks.json")).unwrap()).unwrap();
    put(
        h2.path(),
        "hooks.json",
        &serde_json::to_string(&doc).unwrap(),
    );
    plan_install(h2.path(), M2).unwrap().apply(false).unwrap();
    let un2 = plan_uninstall(h2.path(), M2).unwrap();
    assert!(
        matches!(un2.planned_file(), Planned::Write(_)),
        "user-reformatted file must survive relocation + uninstall"
    );

    // Case 3: untouched braind-created file relocates to M2 -> continuity continues -> uninstall removes file.
    let h3 = home();
    plan_install(h3.path(), M).unwrap().apply(false).unwrap();
    plan_install(h3.path(), M2).unwrap().apply(false).unwrap();
    let un3 = plan_uninstall(h3.path(), M2).unwrap();
    assert!(
        matches!(un3.planned_file(), Planned::Remove),
        "untouched installer-created file still removes cleanly after relocation"
    );
}

#[test]
fn stage3_continuity_survives_stage3_then_stage2_uninstall_and_v3_without_stop_commands_loads() {
    const M_STOP: &str = "/opt/braind hook stop --harness codex";
    let h = home();
    // Existing v3 state without `stop_commands` loads cleanly.
    live(h.path(), Some(&sha(scaffold(0).as_bytes())));
    let st = load_state(h.path()).unwrap();
    assert_eq!(st.commands, vec![M]);
    assert!(st.stop_commands.is_empty());

    // Install stage 3 on stage-2 created home -> continuity updates.
    let p_add = plan_install_cmds(
        h.path(),
        &[
            (HookEvent::SessionStart, M.into()),
            (HookEvent::Stop, M_STOP.into()),
        ],
    )
    .unwrap();
    let st_add = state_json(&p_add);
    assert_eq!(st_add["commands"], json!([M]));
    assert_eq!(st_add["stop_commands"], json!([M_STOP]));
    assert_eq!(
        st_add["installed_sha256"],
        sha(write_text(p_add.planned_file()).as_bytes())
    );
    p_add.apply(false).unwrap();

    // Uninstall stage 3 only -> keeps hooks.json & SessionStart, updates continuity, drops stop_commands.
    let p_u3 = plan_uninstall_cmds(h.path(), &[(HookEvent::Stop, M_STOP.into())]).unwrap();
    assert!(matches!(p_u3.planned_file(), Planned::Write(_)));
    let st_u3 = state_json(&p_u3);
    assert_eq!(st_u3["commands"], json!([M]));
    assert!(st_u3.get("stop_commands").is_none());
    p_u3.apply(false).unwrap();

    // Subsequent uninstall stage 2 still has continuity and removes hooks.json + state.
    let p_u2 = plan_uninstall(h.path(), M).unwrap();
    assert!(matches!(p_u2.planned_file(), Planned::Remove));
    assert!(matches!(p_u2.planned_state(), Planned::Remove));
}

#[test]
fn apply_refuses_to_overwrite_a_file_changed_since_the_plan() {
    let h = home();
    let plan = plan_install(h.path(), M).unwrap_or_else(|e| panic!("{e}"));
    let theirs = scaffold(1);
    put(h.path(), "hooks.json", &theirs);
    let e = plan.apply(false).unwrap_err();
    assert!(e.contains("changed after it was read"), "{e}");
    assert_eq!(
        fs::read_to_string(h.path().join("hooks.json")).unwrap(),
        theirs
    );
    assert!(!h.path().join(STATE).exists());
}
