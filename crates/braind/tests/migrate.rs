//! `braind migrate` (DESIGN-v1 §11 P6, §12) against a synthetic v0 home:
//! supersede chains collapse into one entity with aliases, links rewrite
//! through the chain table to canonical pointers, tombstones carry, the
//! snapshot is cross-checked against the journal, and nothing is written
//! on a dry run.

use std::path::Path;
use std::sync::Arc;

use brain_core::record::{Evidence, EvidenceType, Kind, Link, LinkRel, Origin, Record, RecordRef};
use brain_core::BrainName;
use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::config::Config;
use braind::migrate::{migrate, MigrateOptions, TAG_OVERSIZE, TAG_UNHASHED};
use braind::state::AppState;
use chrono::{Duration, Utc};
use serde_json::{json, Value};

fn origin() -> Origin {
    Origin {
        host: "onyx".into(),
        agent: "claude".into(),
        session: None,
        job: None,
    }
}

fn record(brain: &str, kind: Kind, title: &str, body: &str, days_ago: i64) -> Record {
    let t = Utc::now() - Duration::days(days_ago);
    let mut r = Record::new(
        brain,
        kind,
        title,
        body,
        vec![Evidence {
            etype: EvidenceType::Command,
            reference: "cargo test".into(),
            note: None,
            expect: None,
            interactive_ok: false,
        }],
        0.8,
        origin(),
        t,
    );
    r.updated_at = t;
    r
}

/// Write a v0 brain directory: brain.toml, the snapshot, a journal that
/// replays to it (or, `lag`, to an older state), and a manifest.
fn write_v0(home: &Path, name: &str, toml: &str, records: &[Record], lag: bool) {
    let dir = home.join("brains").join(name);
    std::fs::create_dir_all(dir.join("store")).unwrap();
    std::fs::create_dir_all(dir.join("journal")).unwrap();
    std::fs::write(dir.join("brain.toml"), toml).unwrap();
    let snapshot: String = records
        .iter()
        .map(|r| serde_json::to_string(r).unwrap() + "\n")
        .collect();
    std::fs::write(dir.join("store/records.jsonl"), snapshot).unwrap();
    std::fs::write(dir.join("store/VERSION"), "7").unwrap();
    let journaled = if lag {
        &records[..records.len() - 1]
    } else {
        records
    };
    let journal: String = journaled
        .iter()
        .enumerate()
        .map(|(i, r)| {
            json!({ "seq": i + 1, "ts": Utc::now(), "op": "learn",
                    "actor": { "host": "onyx", "agent": "claude" },
                    "record": r, "prev_hash": "", "hash": "" })
            .to_string()
                + "\n"
        })
        .collect();
    std::fs::write(dir.join("journal/2026-09.jsonl"), journal).unwrap();
    std::fs::write(
        dir.join("manifest.json"),
        json!({ "top_topics": [["deploy/systemd", 3], ["deploy/cuda", 1]] }).to_string(),
    )
    .unwrap();
}

fn state(home: &Path) -> Arc<AppState> {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    let e = Arc::new(HashEmbedder::new(64));
    AppState::open(BraindHome::new(home), config, e.clone(), e).unwrap()
}

async fn call(state: &AppState, tool: &str, args: Value) -> Value {
    braind::tools::dispatch(state, "migrate-test", tool, args)
        .await
        .unwrap_or_else(|e| panic!("{tool}: {e}"))
}

#[tokio::test]
async fn v0_brains_import_as_entities_with_aliases_and_canonical_links() {
    let v0 = tempfile::tempdir().unwrap();
    // alpha: a two-member supersede chain, a tombstoned record, an
    // oversize decision with unhashed file evidence.
    let mut old = record(
        "alpha",
        Kind::Fact,
        "daemon unit",
        "the daemon runs as a system service",
        30,
    );
    let mut new = record(
        "alpha",
        Kind::Fact,
        "daemon unit",
        "the daemon runs as a systemd user unit",
        3,
    );
    old.superseded_by = Some(new.id);
    new.supersedes = Some(old.id);
    let mut gone = record("alpha", Kind::Insight, "retired idea", "no longer true", 10);
    gone.tombstone = true;
    let mut long = record(
        "alpha",
        Kind::Decision,
        "big decision",
        &"a long rationale ".repeat(200),
        5,
    );
    long.evidence = vec![Evidence {
        etype: EvidenceType::File,
        reference: "docs/DESIGN.md".into(),
        note: None,
        expect: None,
        interactive_ok: false,
    }];
    write_v0(
        v0.path(),
        "alpha",
        "name = \"alpha\"\nscope = \"project\"\n",
        &[old.clone(), new.clone(), gone.clone(), long.clone()],
        false,
    );
    // plan--beta: links into alpha — at the superseded id and at an id
    // alpha never had.
    let mut plan = record(
        "plan--beta",
        Kind::Decision,
        "deploy plan",
        "ship the unit",
        2,
    );
    // A chunk-range citation of the superseded id, as v0 never wrote but
    // a v1-era record carried back could: it must land canonical, on the
    // head, with its range.
    plan.evidence.push(Evidence {
        etype: EvidenceType::Record,
        reference: format!("alpha:{}#0-0", old.id),
        note: None,
        expect: None,
        interactive_ok: false,
    });
    plan.links = vec![
        Link {
            rel: LinkRel::Requires,
            to: RecordRef {
                brain: "alpha".into(),
                record: old.id,
            },
            note: None,
        },
        Link {
            rel: LinkRel::SeeAlso,
            to: RecordRef {
                brain: "alpha".into(),
                record: brain_core::RecordId::new(),
            },
            note: None,
        },
    ];
    write_v0(
        v0.path(),
        "plan--beta",
        "name = \"plan--beta\"\nscope = \"plan\"\nparent = \"alpha\"\n",
        std::slice::from_ref(&plan),
        false,
    );

    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    let opts = MigrateOptions {
        from: v0.path().to_path_buf(),
        ..Default::default()
    };
    // Debris of a crashed earlier run in staging: never visible, cleared
    // by the rerun.
    let debris = home.path().join(braind::migrate::STAGING).join("alpha");
    std::fs::create_dir_all(&debris).unwrap();
    std::fs::write(debris.join("state.sqlite"), "half a partition").unwrap();
    // ...and of one interrupted mid-move: tables in place, no state.sqlite
    // (so no partition) — cleared, not merged into.
    let orphan = home.path().join("brains/alpha/knowledge.lance");
    std::fs::create_dir_all(&orphan).unwrap();
    std::fs::write(orphan.join("stale"), "x").unwrap();

    // A dry run plans and writes nothing.
    let planned = migrate(
        &s,
        &MigrateOptions {
            dry_run: true,
            ..opts.clone()
        },
    )
    .await
    .unwrap();
    assert!(s.catalog.list().unwrap().is_empty());

    let reports = migrate(&s, &opts).await.unwrap();
    assert_eq!(planned, reports, "the dry run reports what the run does");
    assert!(
        !home.path().join(braind::migrate::STAGING).exists(),
        "staging is gone once every brain moved in"
    );
    assert!(
        !orphan.join("stale").exists(),
        "the orphan tables were cleared"
    );
    let alpha = &reports[0];
    assert_eq!((alpha.v0.as_str(), alpha.v1.as_str()), ("alpha", "alpha"));
    assert_eq!(
        (
            alpha.records,
            alpha.entities,
            alpha.aliases,
            alpha.tombstoned
        ),
        (4, 3, 1, 1)
    );
    // Four members published, plus the tombstone version of `gone`.
    assert_eq!(alpha.versions, 5);
    assert_eq!((alpha.oversize, alpha.unhashed), (1, 1));
    let beta = &reports[1];
    assert_eq!(beta.v1, "plan/beta");
    assert!(beta.description.contains("plan of `alpha`"), "{beta:?}");
    assert!(beta.description.contains("deploy/systemd"));
    assert_eq!((beta.links, beta.links_unresolved), (2, 1));

    // The chain is ONE entity under the head's id; the old id aliases it.
    let a = s.brain(&BrainName::parse("alpha").unwrap()).await.unwrap();
    let head = a.partition.resolve(&new.id.to_string()).unwrap().unwrap();
    assert_eq!(head.current_rev, 2);
    let via_alias = a.partition.resolve(&old.id.to_string()).unwrap().unwrap();
    assert_eq!(via_alias.entity_id, new.id.to_string());
    let chain = call(
        &s,
        "think",
        json!({ "ref": format!("alpha:{}", new.id), "view": "chain" }),
    )
    .await;
    assert_eq!(chain["versions"].as_array().unwrap().len(), 2);
    // Tombstones carry; search finds the current body, not history.
    assert!(
        a.partition
            .resolve(&gone.id.to_string())
            .unwrap()
            .unwrap()
            .tombstoned
    );
    let page = call(
        &s,
        "think",
        json!({ "query": "daemon systemd user unit", "brains": ["alpha"] }),
    )
    .await;
    let first = &page["results"][0];
    assert_eq!(first["record"], format!("alpha:{}", new.id));
    assert!(first["excerpt"]
        .as_str()
        .unwrap()
        .contains("systemd user unit"));
    // Legacy data is carried and tagged, not refused.
    let big = call(
        &s,
        "think",
        json!({ "ref": format!("alpha:{}", long.id), "view": "record" }),
    )
    .await;
    let tags: Vec<&str> = big["tags"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap())
        .collect();
    assert!(tags.contains(&TAG_OVERSIZE) && tags.contains(&TAG_UNHASHED));

    // Links rewrite through the chain table to canonical pointers: the
    // superseded id now names the head, and the backlink surfaces on it.
    let p = call(
        &s,
        "think",
        json!({ "ref": format!("plan/beta:{}", plan.id), "view": "record" }),
    )
    .await;
    let links = p["links"].as_array().unwrap();
    assert_eq!(
        links[0],
        json!(["requires", format!("tester/testhost/alpha:{}", new.id)])
    );
    assert_eq!(links[1][0], "see_also");
    let ev = call(
        &s,
        "think",
        json!({ "ref": format!("plan/beta:{}", plan.id), "view": "evidence" }),
    )
    .await;
    assert_eq!(
        ev["evidence"][1]["ref"],
        format!("tester/testhost/alpha:{}#0-0", new.id),
        "{ev}"
    );
    // The edge lives in the citing brain's derived index.
    let b = s
        .brain(&BrainName::parse("plan/beta").unwrap())
        .await
        .unwrap();
    let backlinks = b
        .partition
        .backlinks(&format!("tester/testhost/alpha:{}", new.id))
        .unwrap();
    // The link, and the rewritten citation as a `cites` edge.
    assert_eq!(
        backlinks,
        [
            (plan.id.to_string(), "cites".to_string()),
            (plan.id.to_string(), "requires".to_string())
        ]
    );

    // Importing again refuses rather than duplicating.
    let err = migrate(&s, &opts).await.unwrap_err();
    assert!(err.contains("already exists"), "{err}");
}

#[tokio::test]
async fn a_snapshot_that_lags_its_journal_is_refused() {
    let v0 = tempfile::tempdir().unwrap();
    let a = record("lagging", Kind::Fact, "one", "first", 2);
    let b = record("lagging", Kind::Fact, "two", "second", 1);
    write_v0(v0.path(), "lagging", "name = \"lagging\"\n", &[a, b], true);
    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    let err = migrate(
        &s,
        &MigrateOptions {
            from: v0.path().to_path_buf(),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("disagrees with its journal"), "{err}");
    assert!(
        s.catalog.list().unwrap().is_empty(),
        "nothing half-imported"
    );

    // A name that is not a v1 name needs a rename; --only selects.
    let bad = record("Bad", Kind::Fact, "x", "y", 1);
    write_v0(v0.path(), "Bad", "name = \"Bad\"\n", &[bad], false);
    let err = migrate(
        &s,
        &MigrateOptions {
            from: v0.path().to_path_buf(),
            only: vec!["Bad".into()],
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("--rename"), "{err}");
    let ok = migrate(
        &s,
        &MigrateOptions {
            from: v0.path().to_path_buf(),
            only: vec!["Bad".into()],
            renames: vec![("Bad".into(), "good".into())],
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(ok[0].v1, "good");

    // A rename too deep for its canonical form (user/host + the name) is
    // refused before anything is staged.
    let err = migrate(
        &s,
        &MigrateOptions {
            from: v0.path().to_path_buf(),
            only: vec!["Bad".into()],
            renames: vec![("Bad".into(), "a/b/c/d/e/f/g".into())],
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("--rename Bad=<shorter name>"), "{err}");
    assert!(!home.path().join(braind::migrate::STAGING).exists());
}

#[tokio::test]
async fn a_brain_without_its_snapshot_is_refused_by_name() {
    // Each brain keeps one of the files that mark it as a brain.
    for keeps in ["brain.toml", "journal"] {
        let v0 = tempfile::tempdir().unwrap();
        for name in ["alpha", "beta"] {
            let r = record(name, Kind::Fact, "one", "first", 1);
            let toml = format!("name = \"{name}\"\n");
            write_v0(v0.path(), name, &toml, &[r], false);
        }
        let beta = v0.path().join("brains/beta");
        std::fs::remove_dir_all(beta.join("store")).unwrap();
        if keeps == "brain.toml" {
            std::fs::remove_dir_all(beta.join("journal")).unwrap();
        } else {
            std::fs::remove_file(beta.join("brain.toml")).unwrap();
        }
        // Neither a stray file nor an empty directory is a brain.
        std::fs::write(v0.path().join("brains/notes.txt"), "scratch").unwrap();
        std::fs::create_dir_all(v0.path().join("brains/empty")).unwrap();

        let home = tempfile::tempdir().unwrap();
        let s = state(home.path());
        let opts = MigrateOptions {
            from: v0.path().to_path_buf(),
            ..Default::default()
        };
        let err = migrate(&s, &opts).await.unwrap_err();
        assert!(
            err.contains("\"beta\"") && err.contains("store/records.jsonl is missing"),
            "{keeps}: {err}"
        );
        assert!(
            s.catalog.list().unwrap().is_empty(),
            "nothing half-imported"
        );
        // The complete brain still imports when selected.
        let reports = migrate(
            &s,
            &MigrateOptions {
                only: vec!["alpha".into()],
                ..opts
            },
        )
        .await
        .unwrap();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].v1, "alpha");
    }
}

#[tokio::test]
async fn an_unreadable_journal_is_an_error_not_a_missing_journal() {
    let v0 = tempfile::tempdir().unwrap();
    let r = record("alpha", Kind::Fact, "one", "first", 1);
    write_v0(v0.path(), "alpha", "name = \"alpha\"\n", &[r], false);
    // A journal that cannot be listed as a directory.
    let journal = v0.path().join("brains/alpha/journal");
    std::fs::remove_dir_all(&journal).unwrap();
    std::fs::write(&journal, "not a directory").unwrap();

    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    let opts = MigrateOptions {
        from: v0.path().to_path_buf(),
        ..Default::default()
    };
    let err = migrate(&s, &opts).await.unwrap_err();
    assert!(err.contains("alpha/journal"), "{err}");
    assert!(
        s.catalog.list().unwrap().is_empty(),
        "nothing half-imported"
    );

    // A brain that has no journal at all imports from its snapshot.
    std::fs::remove_file(&journal).unwrap();
    assert_eq!(migrate(&s, &opts).await.unwrap().len(), 1);
}

/// Dry-run the importer against a REAL v0 home (read-only: v0 is parsed,
/// never written; the v1 side is a temp home). Opt-in:
/// `BRAIND_V0_HOME=~/.braind cargo test -p braind --test migrate -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn dry_run_against_a_real_v0_home() {
    let Some(from) = std::env::var_os("BRAIND_V0_HOME") else {
        eprintln!("set BRAIND_V0_HOME to a v0 home");
        return;
    };
    let home = tempfile::tempdir().unwrap();
    let s = state(home.path());
    let reports = migrate(
        &s,
        &MigrateOptions {
            from: from.into(),
            dry_run: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    println!("{}", serde_json::to_string_pretty(&reports).unwrap());
    assert!(s.catalog.list().unwrap().is_empty());
}
