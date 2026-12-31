//! M11 adoption surface (`braind markdown export|import|extract`)
//! wired through the portability fixture cases: round-trip through
//! the NEW surface (standalone export + daemon import via
//! learn/relearn), conflict and tombstone refusal naming the ref,
//! strict/dangling parity, and extraction off-by-default.

use std::path::Path;
use std::sync::Arc;

use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::config::Config;
use braind::corpus::InProcess;
use braind::markdown::{export_at, export_files, import_markdown, MarkdownImportOptions};
use braind::state::AppState;
use serde_json::{json, Value};

fn state(home: &Path) -> Arc<AppState> {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    let e = Arc::new(HashEmbedder::new(64));
    AppState::open(BraindHome::new(home), config, e.clone(), e).unwrap()
}

async fn call(s: &AppState, tool: &str, args: Value) -> Value {
    braind::tools::dispatch(s, "md", tool, args).await.unwrap()
}

fn fixture_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../brain-evals/fixtures/portability")
}

struct Case {
    title: String,
    body: String,
    query: String,
    marker: String,
    topic: String,
}

fn cases() -> Vec<Case> {
    let text = std::fs::read_to_string(fixture_dir().join("cases.jsonl")).unwrap();
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let v: Value = serde_json::from_str(l).unwrap();
            Case {
                title: v["title"].as_str().unwrap().into(),
                body: v["body"].as_str().unwrap().into(),
                query: v["query"].as_str().unwrap().into(),
                marker: v["marker"].as_str().unwrap().into(),
                topic: v["topic"].as_str().unwrap().into(),
            }
        })
        .collect()
}

fn excerpt_has(page: &Value, marker: &str) -> bool {
    page["results"].as_array().is_some_and(|rs| {
        rs.iter()
            .any(|e| e["excerpt"].as_str().unwrap_or("").contains(marker))
    })
}

#[tokio::test]
async fn markdown_surface_round_trip_conflict_tombstone_and_standards() {
    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    let cases = cases();
    call(
        &s,
        "attach",
        json!({ "brains": ["porta"], "create": true, "write": "porta",
                "description": "portability fixture" }),
    )
    .await;
    for c in &cases {
        call(
            &s,
            "learn",
            json!({ "title": c.title, "kind": "fact", "body": c.body,
                    "topics": [c.topic] }),
        )
        .await;
    }

    // Export shape through the NEW surface's record conversion (the
    // standalone on-disk reader is covered separately below: a live
    // Lance dataset cannot be re-opened in the same process).
    let name = brain_core::BrainName::parse("porta").unwrap();
    let brain = s.brain(&name).await.unwrap();
    let rows = brain.knowledge.scan_records().await.unwrap();
    let records = braind::markdown::current_records("porta", rows, &s.origin);
    assert_eq!(records.len(), cases.len());
    assert!(records.iter().all(|r| r
        .source_ref
        .as_deref()
        .is_some_and(|x| x.starts_with("porta:"))));
    let subset: Vec<_> = brain_core::filter_subset_window(&records, Some("ops/cache"), None)
        .into_iter()
        .cloned()
        .collect();
    assert_eq!(subset.len(), 1);
    assert_eq!(subset[0].title, "cache ttl note");
    let files = export_files(&records);
    let texts: Vec<(String, String)> = files.iter().map(|(f, t)| (f.clone(), t.clone())).collect();

    // NEW surface: import into a fresh brain through learn.
    let mut caller = InProcess {
        state: &s,
        session: "md".into(),
    };
    let reports = import_markdown(
        &mut caller,
        &texts,
        &MarkdownImportOptions {
            brain: "portb".into(),
            create: true,
            description: Some("portability fresh".into()),
            strict: false,
        },
    )
    .await
    .unwrap();
    assert!(
        reports.iter().all(|r| r.outcome == "learned"),
        "{reports:?}"
    );
    // A rerun into the same fresh brain is Unchanged (hash-planned
    // against the duplicate-title holder), never a duplicate learn.
    let rerun = import_markdown(
        &mut caller,
        &texts,
        &MarkdownImportOptions {
            brain: "portb".into(),
            create: false,
            description: None,
            strict: false,
        },
    )
    .await
    .unwrap();
    assert!(rerun.iter().all(|r| r.outcome == "unchanged"), "{rerun:?}");
    for c in &cases {
        let page = call(
            &s,
            "think",
            json!({ "query": c.query, "n": 5, "brains": ["portb"] }),
        )
        .await;
        assert!(excerpt_has(&page, &c.marker), "{}: {page}", c.title);
    }

    // Edit one file in serialized text -> import into source updates
    // exactly that record (rev 2); the others stay at rev 1.
    let edited_text = texts[0].1.replace(
        "backup window is bright cedar dawn daily",
        "the edited record body is gamma revised entirely",
    );
    assert!(edited_text.contains("gamma revised"), "edit must apply");
    let edited_ref = records[0].source_ref.clone().unwrap();
    let upd = import_markdown(
        &mut caller,
        &[("edited.md".into(), edited_text.clone())],
        &MarkdownImportOptions {
            brain: "porta".into(),
            create: false,
            description: None,
            strict: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(upd[0].outcome, "updated");
    let chain = call(&s, "think", json!({ "ref": edited_ref, "view": "chain" })).await;
    assert_eq!(chain["versions"].as_array().unwrap().len(), 2);
    // The stale original now conflicts, naming the ref, and writes
    // nothing. (Re-importing the edited file also refuses: its
    // recorded hash predates the update it caused — the core's
    // loud-refusal contract, never last-write-wins.)
    let err = import_markdown(
        &mut caller,
        &[("stale.md".into(), texts[0].1.clone())],
        &MarkdownImportOptions {
            brain: "porta".into(),
            create: false,
            description: None,
            strict: false,
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains(&edited_ref), "{err}");
    assert!(err.contains("conflict"), "{err}");
    let chain = call(&s, "think", json!({ "ref": edited_ref, "view": "chain" })).await;
    assert_eq!(chain["versions"].as_array().unwrap().len(), 2);

    // Tombstone: forget, then re-import into the same brain refuses.
    call(
        &s,
        "forget",
        json!({ "ref": edited_ref, "reason": "markdown tombstone probe" }),
    )
    .await;
    let err = import_markdown(
        &mut caller,
        &[("stale.md".into(), texts[0].1.clone())],
        &MarkdownImportOptions {
            brain: "porta".into(),
            create: false,
            description: None,
            strict: false,
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains(&edited_ref), "{err}");

    // Standards parity through the NEW surface: strict refuses an
    // unevidenced fact; dangling record evidence re-resolution fails
    // at the daemon — pointer-like body text forges nothing.
    let strict_md = "---\ntitle: \"strict import probe\"\nkind: \"fact\"\n---\nstrict probe body\n";
    let err = import_markdown(
        &mut caller,
        &[("strict.md".into(), strict_md.into())],
        &MarkdownImportOptions {
            brain: "portb".into(),
            create: false,
            description: None,
            strict: true,
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("strict.md"), "{err}");
    let dangling_md = "---\ntitle: \"dangling citation probe\"\nkind: \"fact\"\nevidence: [{\"type\":\"record\",\"ref\":\"portb:01ARZ3NDEKTSV4RRFFQ69G5FAV\"}]\n---\nsee portb:01ARZ3NDEKTSV4RRFFQ69G5FAV for proof\n";
    let err = import_markdown(
        &mut caller,
        &[("dangling.md".into(), dangling_md.into())],
        &MarkdownImportOptions {
            brain: "portb".into(),
            create: false,
            description: None,
            strict: false,
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("dangling.md"), "{err}");
}

/// The standalone on-disk exporter (`braind markdown export`):
/// reads a stopped brain's partition directly, subsets included.
#[tokio::test]
async fn markdown_export_at_reads_a_stopped_brain() {
    let home = tempfile::tempdir().unwrap();
    let cases = cases();
    {
        let s = state(home.path());
        call(
            &s,
            "attach",
            json!({ "brains": ["porta"], "create": true, "write": "porta",
                    "description": "portability fixture" }),
        )
        .await;
        for c in &cases {
            call(
                &s,
                "learn",
                json!({ "title": c.title, "kind": "fact", "body": c.body,
                        "topics": [c.topic] }),
            )
            .await;
        }
        // A Kind::View record whose stored query names the brain
        // canonically: export must localize it through BrainName.
        call(
            &s,
            "learn",
            json!({ "title": "porta view", "kind": "view", "body": "all porta items",
                    "query": { "brain": "tester/testhost/porta",
                               "sql": "SELECT title FROM items", "params": [] } }),
        )
        .await;
    } // state dropped: the brain is stopped, as for reembed/index.
      // export_at resolves origin from the on-disk config, so write the
      // test origin there (the in-memory AppState config is not visible).
    std::fs::write(
        home.path().join("config.toml"),
        "[origin]\nuser = \"tester\"\nhost = \"testhost\"\n",
    )
    .unwrap();
    let bh = BraindHome::new(home.path());
    let name = brain_core::BrainName::parse("porta").unwrap();
    let all = export_at(&bh, &name, None, None).await.unwrap();
    assert_eq!(all.len(), cases.len() + 1);
    let view = all.iter().find(|r| r.title == "porta view").unwrap();
    let q: Value = serde_json::from_str(view.query.as_deref().unwrap()).unwrap();
    assert_eq!(q["brain"], "porta", "view query brain must localize: {q}");
    let subset = export_at(&bh, &name, Some("ops/cache"), None)
        .await
        .unwrap();
    assert_eq!(subset.len(), 1);
    assert_eq!(subset[0].title, "cache ttl note");
    let missing = export_at(
        &bh,
        &brain_core::BrainName::parse("nope").unwrap(),
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(missing.contains("nope"), "{missing}");
}

/// A brain with no Lance store yet exports empty and export_at must
/// not create knowledge.lance/ as a side effect (review bfa9 high).
#[tokio::test]
async fn markdown_export_at_without_lance_store_creates_nothing() {
    let home = tempfile::tempdir().unwrap();
    {
        let s = state(home.path());
        call(
            &s,
            "attach",
            json!({ "brains": ["emptyb"], "create": true,
                    "description": "no records yet" }),
        )
        .await;
    }
    let bh = BraindHome::new(home.path());
    let name = brain_core::BrainName::parse("emptyb").unwrap();
    let lance = home.path().join("brains/emptyb/knowledge.lance");
    // Guarantee the precondition (attach may or may not have created
    // the store); the assertion below is only meaningful from absent.
    if lance.exists() {
        std::fs::remove_dir_all(&lance).unwrap();
    }
    assert!(!lance.exists());
    let out = export_at(&bh, &name, None, None).await.unwrap();
    assert!(out.is_empty(), "{out:?}");
    assert!(!lance.exists(), "export_at must not create the Lance store");
}

/// export_at refuses (never creates/migrates) directories that are
/// not partitions, are foreign SQLite, or are behind version.
#[tokio::test]
async fn markdown_export_at_refuses_non_partition_foreign_and_behind() {
    let home = tempfile::tempdir().unwrap();
    let bh = BraindHome::new(home.path());
    // Non-partition: directory exists but has no state.sqlite.
    std::fs::create_dir_all(home.path().join("brains/notpart")).unwrap();
    let err = export_at(
        &bh,
        &brain_core::BrainName::parse("notpart").unwrap(),
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(err.contains("not a brain partition"), "{err}");
    assert!(!home.path().join("brains/notpart/state.sqlite").exists());
    // Foreign: a state.sqlite at current version but wrong app id.
    let foreign = home.path().join("brains/foreign");
    std::fs::create_dir_all(&foreign).unwrap();
    {
        let conn = rusqlite::Connection::open(foreign.join("state.sqlite")).unwrap();
        conn.pragma_update(
            None,
            "user_version",
            brain_store::schema::STATE_SCHEMA_VERSION,
        )
        .unwrap();
        conn.pragma_update(None, "application_id", 0x1234_5678)
            .unwrap();
    }
    let err = export_at(
        &bh,
        &brain_core::BrainName::parse("foreign").unwrap(),
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(err.contains("not a brain partition"), "{err}");
    // Behind-version: a real partition downgraded must refuse and
    // stay downgraded (read-only path never migrates).
    {
        let s = state(home.path());
        call(
            &s,
            "attach",
            json!({ "brains": ["behindb"], "create": true,
                    "description": "behind version probe" }),
        )
        .await;
    }
    let db = home.path().join("brains/behindb/state.sqlite");
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
    }
    let err = export_at(
        &bh,
        &brain_core::BrainName::parse("behindb").unwrap(),
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(err.contains("behind"), "{err}");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let v: i32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 2, "export_at must not migrate a behind partition");
}

#[tokio::test]
async fn markdown_extract_cli_is_off_by_default_and_proposes_only() {
    let doc = "# Release notes\n- alpha widget ships on tuesdays\n- beta widget uses copper meadow cache\n";
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("doc.txt");
    std::fs::write(&file, doc).unwrap();
    let bin = env!("CARGO_BIN_EXE_braind");
    let run = |args: &[&str]| {
        std::process::Command::new(bin)
            .args(args)
            .env("BRAIND_HOME", dir.path())
            .output()
            .unwrap()
    };
    // Off by default: loud refusal, not an empty success.
    let off = run(&["markdown", "extract", file.to_str().unwrap()]);
    assert!(!off.status.success(), "{off:?}");
    assert!(
        String::from_utf8_lossy(&off.stderr).contains("disabled"),
        "{off:?}"
    );
    // An unavailable named model also refuses loudly.
    let unavail = run(&[
        "markdown",
        "extract",
        file.to_str().unwrap(),
        "--enable",
        "--model",
        "some-llm",
    ]);
    assert!(!unavail.status.success(), "{unavail:?}");
    assert!(
        String::from_utf8_lossy(&unavail.stderr).contains("unavailable"),
        "{unavail:?}"
    );
    // Enabled heuristic: candidates in learn shape, nothing persisted.
    let on = run(&["markdown", "extract", file.to_str().unwrap(), "--enable"]);
    assert!(on.status.success(), "{on:?}");
    let v: Value = serde_json::from_slice(&on.stdout).unwrap();
    assert_eq!(v["persisted"], 0);
    let cands = v["candidates"].as_array().unwrap();
    assert_eq!(cands.len(), 2);
    assert!(cands
        .iter()
        .all(|c| c["needs_evidence"] == true && c["model"] == "local-heuristic"));
}

/// The import compares whole records: one whose body is larger than a
/// follow's default budget round-trips as unchanged and updates like any
/// other.
#[tokio::test]
async fn markdown_import_compares_the_whole_body_of_a_large_record() {
    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    call(
        &s,
        "attach",
        json!({ "brains": ["big"], "create": true, "write": "big" }),
    )
    .await;
    let body: String = (0..600)
        .map(|i| format!("Line {i} records what the retention window keeps.\n\n"))
        .collect();
    call(
        &s,
        "learn",
        json!({ "title": "retention log", "kind": "source", "body": body.trim_end() }),
    )
    .await;
    let brain = s
        .brain(&brain_core::BrainName::parse("big").unwrap())
        .await
        .unwrap();
    let rows = brain.knowledge.scan_records().await.unwrap();
    let records = braind::markdown::current_records("big", rows, &s.origin);
    let texts = export_files(&records);

    let mut caller = InProcess {
        state: &s,
        session: "md".into(),
    };
    let options = MarkdownImportOptions {
        brain: "big".into(),
        create: false,
        description: None,
        strict: false,
    };
    let rerun = import_markdown(&mut caller, &texts, &options)
        .await
        .unwrap();
    assert_eq!(rerun[0].outcome, "unchanged", "{rerun:?}");
    let edited = vec![(
        texts[0].0.clone(),
        texts[0].1.replace("Line 599 records", "Line 599 states"),
    )];
    let update = import_markdown(&mut caller, &edited, &options)
        .await
        .unwrap();
    assert_eq!(update[0].outcome, "updated", "{update:?}");
}
