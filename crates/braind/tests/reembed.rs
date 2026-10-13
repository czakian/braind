//! `braind reembed` (DESIGN-v1 §5, §12): a partition built under one model
//! is refused under another until it is rebuilt; the rebuild keeps every
//! version, re-embeds the current ones, rebuilds the row projections and
//! the derived indexes, and resumes an interrupted swap.

use std::path::Path;
use std::sync::Arc;

use brain_core::BrainName;
use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::config::Config;
use braind::reembed::{reembed, REEMBED_NEW, REEMBED_OLD};
use braind::state::AppState;
use serde_json::{json, Value};

fn state(home: &Path, dim: usize) -> Arc<AppState> {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    let e = Arc::new(HashEmbedder::new(dim));
    AppState::open(BraindHome::new(home), config, e.clone(), e).unwrap()
}

async fn call(s: &AppState, tool: &str, args: Value) -> Value {
    braind::tools::dispatch(s, "re", tool, args.clone())
        .await
        .unwrap_or_else(|e| panic!("{tool} {args}: {e}"))
}

#[tokio::test]
async fn a_partition_rebuilds_under_the_host_model_and_keeps_its_history() {
    let home = tempfile::tempdir().unwrap();
    let name = BrainName::parse("plan/r").unwrap();
    let (fact, gone, item) = {
        let old = state(home.path(), 64);
        call(
            &old,
            "attach",
            json!({ "brains": ["plan/r"], "create": true, "write": "plan/r" }),
        )
        .await;
        let fact = call(
            &old,
            "learn",
            json!({ "title": "unit", "kind": "fact", "body": "the daemon runs as a system service" }),
        )
        .await["ref"]
            .as_str()
            .unwrap()
            .to_string();
        call(
            &old,
            "relearn",
            json!({ "ref": fact, "reason": "corrected",
                    "changes": { "body": "the daemon runs as a systemd user unit" } }),
        )
        .await;
        let gone = call(
            &old,
            "learn",
            json!({ "title": "gone", "kind": "fact", "body": "retired" }),
        )
        .await["ref"]
            .as_str()
            .unwrap()
            .to_string();
        call(&old, "forget", json!({ "ref": gone, "reason": "wrong" })).await;
        let item = call(
            &old,
            "plan",
            json!({ "brain": "plan/r", "op": "add", "item_type": "task",
                    "title": "calibrate the anemometer" }),
        )
        .await["id"]
            .as_i64()
            .unwrap();
        (fact, gone, item)
    };

    // Under another model the partition is refused, naming the fix.
    let new = state(home.path(), 32);
    let err = match new.brain(&name).await {
        Ok(_) => panic!("a mismatched pin must refuse"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("braind reembed plan/r"), "{err}");

    let report = reembed(&new, &name).await.unwrap();
    assert_eq!(
        report.versions, 5,
        "learn, relearn, learn, tombstone + descriptor"
    );
    assert!(report.from_model.ends_with("dim 64") && report.to_model.ends_with("dim 32"));
    assert_eq!(
        report.embedded, 2,
        "the current fact and the ledger descriptor"
    );
    assert_eq!(report.projections, 1);
    assert_eq!(report.resumed, None);

    // Opens now; history, tombstones, rows and search all survived.
    let chain = call(&new, "think", json!({ "ref": fact, "view": "chain" })).await;
    assert_eq!(chain["current_rev"], 2);
    assert_eq!(chain["versions"].as_array().unwrap().len(), 2);
    let b = new.brain(&name).await.unwrap();
    let entity = gone.split(':').nth(1).unwrap();
    assert!(b.partition.resolve(entity).unwrap().unwrap().tombstoned);
    let page = call(
        &new,
        "think",
        json!({ "query": "daemon systemd user unit", "brains": ["plan/r"] }),
    )
    .await;
    assert_eq!(page["results"][0]["record"], fact.as_str());
    let rows = call(
        &new,
        "think",
        json!({ "query": "calibrate the anemometer", "brains": ["plan/r"] }),
    )
    .await;
    assert!(rows["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["row"]["id"] == item));
}

#[tokio::test]
async fn an_interrupted_swap_is_refused_at_open_and_finished_by_a_rerun() {
    let home = tempfile::tempdir().unwrap();
    let name = BrainName::parse("x").unwrap();
    {
        let s = state(home.path(), 64);
        call(
            &s,
            "attach",
            json!({ "brains": ["x"], "create": true, "write": "x" }),
        )
        .await;
        call(
            &s,
            "learn",
            json!({ "title": "kept", "kind": "fact", "body": "this survives the crash" }),
        )
        .await;
    }
    // Crash between moving the live tables aside and moving the new ones
    // in: the live tables sit at the backup name, no rebuild exists.
    let dir = home.path().join("brains/x");
    std::fs::rename(dir.join("knowledge.lance"), dir.join(REEMBED_OLD)).unwrap();
    let s = state(home.path(), 64);
    let err = match s.brain(&name).await {
        Ok(_) => panic!("a mid-swap partition must refuse"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("interrupted `braind reembed`"), "{err}");
    assert!(
        !dir.join("knowledge.lance").exists(),
        "open created nothing"
    );

    let report = reembed(&s, &name).await.unwrap();
    assert_eq!(
        report.resumed,
        Some("restored the tables an interrupted swap moved aside")
    );
    assert!(!dir.join(REEMBED_OLD).exists() && !dir.join(REEMBED_NEW).exists());
    let page = call(
        &s,
        "think",
        json!({ "query": "survives the crash", "brains": ["x"] }),
    )
    .await;
    assert_eq!(page["results"][0]["title"], "kept");
}

/// A dense embedder that fails every document: the write path tolerates
/// it (chunks land without vectors), a rebuild must refuse it.
struct NoDocs(HashEmbedder);

#[async_trait::async_trait]
impl brain_embed::Embedder for NoDocs {
    fn id(&self) -> &brain_embed::ModelId {
        brain_embed::Embedder::id(&self.0)
    }
    fn dim(&self) -> usize {
        self.0.dim()
    }
    async fn embed_docs(&self, _: &[String]) -> brain_embed::Result<Vec<Vec<f32>>> {
        Err(brain_embed::EmbedError::Backend("encoder down".into()))
    }
    async fn embed_query(&self, text: &str) -> brain_embed::Result<Vec<f32>> {
        self.0.embed_query(text).await
    }
}

#[tokio::test]
async fn a_rebuild_whose_embeddings_fail_leaves_the_live_tables_alone() {
    let home = tempfile::tempdir().unwrap();
    let name = BrainName::parse("y").unwrap();
    {
        let s = state(home.path(), 64);
        call(
            &s,
            "attach",
            json!({ "brains": ["y"], "create": true, "write": "y" }),
        )
        .await;
        call(
            &s,
            "learn",
            json!({ "title": "kept", "kind": "fact", "body": "this stays searchable" }),
        )
        .await;
    }
    let broken = {
        let mut config = Config::default();
        config.origin.user = Some("tester".into());
        config.origin.host = Some("testhost".into());
        let hash = Arc::new(HashEmbedder::new(32));
        AppState::open(
            BraindHome::new(home.path()),
            config,
            Arc::new(NoDocs(HashEmbedder::new(32))),
            hash,
        )
        .unwrap()
    };
    let err = reembed(&broken, &name).await.unwrap_err();
    assert!(err.contains("could not be embedded"), "{err}");
    let dir = home.path().join("brains/y");
    assert!(!dir.join(REEMBED_NEW).exists() && !dir.join(REEMBED_OLD).exists());
    // The partition is exactly as it was: the old model still serves it.
    let s = state(home.path(), 64);
    let page = call(
        &s,
        "think",
        json!({ "query": "stays searchable", "brains": ["y"] }),
    )
    .await;
    assert_eq!(page["results"][0]["title"], "kept");
}
