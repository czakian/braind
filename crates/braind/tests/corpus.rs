//! `braind corpus import` (DESIGN-v1 §11 P6) in-process: seed files land
//! strict, a long file becomes the blueprint's two layers (source +
//! grounded summary), a rerun skips, `update` revises.

use std::path::Path;
use std::sync::Arc;

use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::config::Config;
use braind::corpus::{collect, import, parse_seed, ImportOptions, InProcess};
use braind::state::AppState;
use serde_json::{json, Value};

fn state(home: &Path) -> Arc<AppState> {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    let e = Arc::new(HashEmbedder::new(64));
    AppState::open(BraindHome::new(home), config, e.clone(), e).unwrap()
}

fn write(dir: &Path, name: &str, text: &str) {
    std::fs::write(dir.join(name), text).unwrap();
}

const SKILL: &str = "---\ntitle: Attach a brain\nkind: skill\ntopics: [\"skills/braind\"]\nevidence: [{\"type\": \"command\", \"ref\": \"braind:attach {brains: [<name>]}\"}]\n---\n\nCall attach with the brain's name; pass create to make it.\n";

#[tokio::test]
async fn seeds_import_strict_with_a_summary_layer_for_long_files() {
    let seeds = tempfile::tempdir().unwrap();
    write(seeds.path(), "attach.md", SKILL);
    let long_body =
        "## Mandate\n\nOwn the design. ".to_string() + &"Constraints and focus. ".repeat(160);
    write(
        seeds.path(),
        "architect.md",
        &format!(
            "---\ntitle: Architect\nkind: persona\nsummary: \"The architect turns a problem into a design and a plan, and owns the contracts.\"\n---\n\n{long_body}\n"
        ),
    );
    write(seeds.path(), "README.md", "not a seed");
    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    let files = collect(&[seeds.path().to_path_buf()]).unwrap();
    assert_eq!(files.len(), 2, "README is not a seed");
    let parsed: Vec<_> = files
        .iter()
        .map(|f| parse_seed(f, seeds.path()).unwrap())
        .collect();
    let mut caller = InProcess {
        state: &s,
        session: "seed".into(),
    };
    let opts = ImportOptions {
        brain: "skills/braind".into(),
        create: true,
        description: Some("how to use braind".into()),
        update: false,
    };
    let reports = import(&mut caller, &parsed, &opts).await.unwrap();
    let outcomes: Vec<(&str, &str)> = reports
        .iter()
        .map(|r| (r.file.as_str(), r.outcome))
        .collect();
    assert_eq!(
        outcomes,
        [("architect.md", "layered"), ("attach.md", "learned")]
    );

    // The summary is the persona record, grounded in its whole source.
    let architect = &reports[0];
    let (src, summary) = (&architect.refs[0], &architect.refs[1]);
    let rec = braind::tools::dispatch(
        &s,
        "seed",
        "think",
        json!({ "ref": summary, "view": "evidence" }),
    )
    .await
    .unwrap();
    assert_eq!(rec["kind"], "persona");
    assert_eq!(rec["needs_evidence"], false);
    let ev: Vec<&Value> = rec["evidence"].as_array().unwrap().iter().collect();
    assert!(ev[0]["ref"]
        .as_str()
        .unwrap()
        .starts_with(&format!("tester/testhost/{src}#0-")));
    let src_rec =
        braind::tools::dispatch(&s, "seed", "think", json!({ "ref": src, "view": "record" }))
            .await
            .unwrap();
    assert_eq!(src_rec["kind"], "source");
    assert!(src_rec["evidence"][0]["ref"]
        .as_str()
        .unwrap()
        .starts_with("architect.md@"));
    // Seeds are seed tier.
    assert_eq!(src_rec["tier"], "seed");

    // A rerun skips what exists; an edited file revises under `update`.
    let again = import(&mut caller, &parsed, &opts).await.unwrap();
    assert!(again.iter().all(|r| r.outcome == "exists"), "{again:?}");
    write(
        seeds.path(),
        "attach.md",
        &SKILL.replace("pass create to make it", "pass create: true to make it"),
    );
    let edited = parse_seed(&seeds.path().join("attach.md"), seeds.path()).unwrap();
    let updated = import(
        &mut caller,
        std::slice::from_ref(&edited),
        &ImportOptions {
            update: true,
            ..opts.clone()
        },
    )
    .await
    .unwrap();
    assert_eq!(updated[0].outcome, "updated");
    let chain = braind::tools::dispatch(
        &s,
        "seed",
        "think",
        json!({ "ref": updated[0].refs[0], "view": "chain" }),
    )
    .await
    .unwrap();
    assert_eq!(chain["current_rev"], 2);
}

#[tokio::test]
async fn long_files_need_a_summary_and_seeds_are_strict() {
    let seeds = tempfile::tempdir().unwrap();
    write(
        seeds.path(),
        "long.md",
        &format!(
            "---\ntitle: Long\nkind: persona\n---\n\n{}\n",
            "word ".repeat(1000)
        ),
    );
    write(
        seeds.path(),
        "bare-skill.md",
        "---\ntitle: Bare\nkind: skill\n---\n\nno runnable command\n",
    );
    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    let mut caller = InProcess {
        state: &s,
        session: "seed".into(),
    };
    let opts = ImportOptions {
        brain: "p".into(),
        create: true,
        ..Default::default()
    };
    let long = parse_seed(&seeds.path().join("long.md"), seeds.path()).unwrap();
    let err = import(&mut caller, &[long], &opts).await.unwrap_err();
    assert!(err.contains("long.md") && err.contains("summary"), "{err}");
    // Strict: a skill owes a runnable command (§8.4) — the file evidence
    // alone does not satisfy its contract.
    let bare = parse_seed(&seeds.path().join("bare-skill.md"), seeds.path()).unwrap();
    let err = import(&mut caller, &[bare], &opts).await.unwrap_err();
    assert!(err.contains("evidence contract unmet"), "{err}");
}

/// The shipped seeds import strict, and the system describes itself
/// (§8.1 self-test): asking how to create a brain returns the procedure.
#[tokio::test]
async fn the_shipped_braind_seeds_import_and_answer_the_self_test() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let files = collect(&[root.join("seeds/braind")]).unwrap();
    assert_eq!(files.len(), 9, "one procedure per user-facing skill");
    let seeds: Vec<_> = files
        .iter()
        .map(|f| parse_seed(f, &root).unwrap())
        .collect();
    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    let mut caller = InProcess {
        state: &s,
        session: "seed".into(),
    };
    let reports = import(
        &mut caller,
        &seeds,
        &ImportOptions {
            brain: "skills/braind".into(),
            create: true,
            description: Some("how to use braind".into()),
            update: false,
        },
    )
    .await
    .unwrap();
    assert!(
        reports.iter().all(|r| r.outcome == "learned"),
        "{reports:?}"
    );
    for (question, title) in [
        ("how do I create a brain", "Procedure — create a brain"),
        ("how do I forget a false record", "Procedure — forget"),
        ("how do I scheme a plan bundle", "Procedure — scheme a plan"),
    ] {
        let page = braind::tools::dispatch(
            &s,
            "seed",
            "think",
            json!({ "query": question, "brains": ["skills/braind"] }),
        )
        .await
        .unwrap();
        // The answer within the top three, as the routing suite grades:
        // the hash geometry matches words, not intent.
        let top: Vec<&str> = page["results"]
            .as_array()
            .unwrap()
            .iter()
            .take(3)
            .map(|e| e["title"].as_str().unwrap())
            .collect();
        assert!(top.contains(&title), "{question}: {top:?}");
    }
}

/// The shipped personas import strict through the blueprint: each one a
/// `persona` record (the summary for a long file, grounded on its source).
#[tokio::test]
async fn the_shipped_personas_import_through_the_blueprint() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let files = collect(&[root.join("personas")]).unwrap();
    assert_eq!(files.len(), 9);
    let seeds: Vec<_> = files
        .iter()
        .map(|f| parse_seed(f, &root).unwrap_or_else(|e| panic!("{e}")))
        .collect();
    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    let mut caller = InProcess {
        state: &s,
        session: "seed".into(),
    };
    let reports = import(
        &mut caller,
        &seeds,
        &ImportOptions {
            brain: "personas".into(),
            create: true,
            description: Some("agent roles".into()),
            update: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(reports.len(), 9);
    for r in &reports {
        assert!(matches!(r.outcome, "learned" | "layered"), "{r:?}");
        let persona = r.refs.last().unwrap();
        let rec = braind::tools::dispatch(
            &s,
            "seed",
            "think",
            json!({ "ref": persona, "view": "record" }),
        )
        .await
        .unwrap();
        assert_eq!(rec["kind"], "persona", "{r:?}");
    }
    // An agent finds its role by title.
    let page = braind::tools::dispatch(
        &s,
        "seed",
        "think",
        json!({ "query": "Architect", "brains": ["personas"], "filter": { "kind": "persona" } }),
    )
    .await
    .unwrap();
    assert_eq!(page["results"][0]["title"], "Architect", "{page}");
}

/// `--update` revises exactly the record the duplicate refusal names, and
/// carries every declared field — confidence included.
#[tokio::test]
async fn update_resolves_the_holder_exactly_and_carries_confidence() {
    let seeds = tempfile::tempdir().unwrap();
    let file = |confidence: &str| {
        format!(
            "---\ntitle: Pinned fact\nkind: fact\ntier: learned\nconfidence: {confidence}\n---\n\nThe exporter frames with a length prefix.\n"
        )
    };
    write(seeds.path(), "f.md", &file("0.6"));
    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    let mut caller = InProcess {
        state: &s,
        session: "seed".into(),
    };
    let opts = ImportOptions {
        brain: "facts".into(),
        create: true,
        ..Default::default()
    };
    let seed = |dir: &Path| parse_seed(&dir.join("f.md"), dir).unwrap();
    let first = import(&mut caller, &[seed(seeds.path())], &opts)
        .await
        .unwrap();
    // The refusal names the holder, so even a skip reports its pointer.
    let again = import(&mut caller, &[seed(seeds.path())], &opts)
        .await
        .unwrap();
    assert_eq!(again[0].outcome, "exists");
    assert_eq!(again[0].refs, first[0].refs);
    write(seeds.path(), "f.md", &file("0.9"));
    let updated = import(
        &mut caller,
        &[seed(seeds.path())],
        &ImportOptions {
            update: true,
            ..opts.clone()
        },
    )
    .await
    .unwrap();
    assert_eq!(updated[0].outcome, "updated");
    let rec = braind::tools::dispatch(
        &s,
        "seed",
        "think",
        json!({ "ref": updated[0].refs[0], "view": "record" }),
    )
    .await
    .unwrap();
    assert!(
        (rec["confidence"].as_f64().unwrap() - 0.9).abs() < 1e-6,
        "{rec}"
    );
}
