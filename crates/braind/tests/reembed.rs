//! `braind reembed` (DESIGN-v1 §5, §12): a partition built under one model
//! is refused under another until it is rebuilt; the rebuild keeps every
//! version, re-embeds the current ones, rebuilds the row projections and
//! the derived indexes, and resumes an interrupted swap.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use brain_core::BrainName;
use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::config::Config;
use braind::reembed::{index_at, reembed, reembed_with, ReembedOptions, REEMBED_NEW, REEMBED_OLD};
use braind::state::AppState;
use serde_json::{json, Value};

fn state(home: &Path, dim: usize) -> Arc<AppState> {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    let e = Arc::new(HashEmbedder::new(dim));
    AppState::open(BraindHome::new(home), config, e.clone(), e).unwrap()
}

/// M4 mode is env-selected process-wide; serialize this file's tests
/// so a breadcrumb opt-in in one test cannot flip another's stamp.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn serial() -> tokio::sync::MutexGuard<'static, ()> {
    SERIAL.lock().await
}

struct BreadcrumbGuard;
impl BreadcrumbGuard {
    fn on() -> Self {
        std::env::set_var("BRAIND_EMBED_BREADCRUMB", "on");
        Self
    }
}
impl Drop for BreadcrumbGuard {
    fn drop(&mut self) {
        std::env::remove_var("BRAIND_EMBED_BREADCRUMB");
    }
}

async fn call(s: &AppState, tool: &str, args: Value) -> Value {
    braind::tools::dispatch(s, "re", tool, args.clone())
        .await
        .unwrap_or_else(|e| panic!("{tool} {args}: {e}"))
}

/// Dry-run on a behind-version partition refuses read-only and
/// never migrates it (reembed.rs dry_run_count open class).
#[tokio::test]
async fn dry_run_refuses_behind_version_without_migrating() {
    let _serial = serial().await;
    let home = tempfile::tempdir().unwrap();
    let name = BrainName::parse("drybehind").unwrap();
    {
        let s = state(home.path(), 64);
        call(
            &s,
            "attach",
            json!({ "brains": ["drybehind"], "create": true,
                    "description": "dry-run behind probe" }),
        )
        .await;
    }
    let db = home.path().join("brains/drybehind/state.sqlite");
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
    }
    let bh = BraindHome::new(home.path());
    let err = braind::reembed::reembed_dry_run_at(&bh, &name)
        .await
        .unwrap_err();
    assert!(err.contains("behind"), "{err}");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let v: i32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 2, "dry run must not migrate a behind partition");
}

/// Dry-run on a brain with no Lance store counts zero and creates
/// nothing; a mid-swap brain refuses (gemini high, dry-run class).
#[tokio::test]
async fn dry_run_without_lance_creates_nothing_and_mid_swap_refuses() {
    let _serial = serial().await;
    let home = tempfile::tempdir().unwrap();
    let name = BrainName::parse("dryempty").unwrap();
    {
        let s = state(home.path(), 64);
        call(
            &s,
            "attach",
            json!({ "brains": ["dryempty"], "create": true,
                    "description": "dry-run empty probe" }),
        )
        .await;
    }
    let dir = home.path().join("brains/dryempty");
    let lance = dir.join("knowledge.lance");
    if lance.exists() {
        std::fs::remove_dir_all(&lance).unwrap();
    }
    let bh = BraindHome::new(home.path());
    let dry = braind::reembed::reembed_dry_run_at(&bh, &name)
        .await
        .unwrap();
    assert_eq!(dry.versions, 0);
    assert!(!lance.exists(), "dry run must not create the Lance store");
    std::fs::create_dir_all(dir.join(braind::reembed::REEMBED_OLD)).unwrap();
    let err = braind::reembed::reembed_dry_run_at(&bh, &name)
        .await
        .unwrap_err();
    assert!(err.contains(braind::reembed::REEMBED_OLD), "{err}");
    assert!(!lance.exists(), "mid-swap dry run must not create tables");
}

#[tokio::test]
async fn a_partition_rebuilds_under_the_host_model_and_keeps_its_history() {
    let _serial = serial().await;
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
    let _serial = serial().await;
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

// M4 caller audit: a learned record's stored vector equals an
// independently composed breadcrumb embedding, and a headingless
// record's vector equals the legacy (v1) composition exactly.
#[tokio::test]
async fn m4_stored_vectors_match_the_breadcrumb_composition() {
    use brain_embed::Embedder as _;
    let _serial = serial().await;
    let _mode = BreadcrumbGuard::on();
    let home = tempfile::tempdir().unwrap();
    let s = state(home.path(), 64);
    call(
        &s,
        "attach",
        json!({ "brains": ["m4"], "create": true, "write": "m4" }),
    )
    .await;
    call(
        &s,
        "learn",
        json!({ "title": "guide", "kind": "source",
                "body": "# Guide\n\n## Install\n\nInstall the widget with cargo.\n\n## Usage\n\nRun the widget daily." }),
    )
    .await;
    call(
        &s,
        "learn",
        json!({ "title": "plain", "kind": "fact", "body": "a headingless fact body" }),
    )
    .await;
    let name = BrainName::parse("m4").unwrap();
    let b = s.brain(&name).await.unwrap();
    assert_eq!(
        b.partition.embed_text_format().unwrap(),
        Some(brain_embed::EMBED_TEXT_FORMAT),
        "new brains are stamped with the current embed-text format"
    );
    let embedder = HashEmbedder::new(64);
    let distance_of = |text: String| {
        let b = &b;
        let embedder = &embedder;
        async move {
            let v = embedder.embed_docs(&[text]).await.unwrap().remove(0);
            let hits = b
                .knowledge
                .search_chunks(
                    &v,
                    &brain_store::SearchSpec {
                        k: 5,
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            hits.first().map(|h| h.distance)
        }
    };
    let (_, version) = b.knowledge.find_by_title("guide").await.unwrap()[0].clone();
    let chunks = b.knowledge.version_chunks(&version).await.unwrap();
    let headed = chunks
        .iter()
        .find(|c| c.breadcrumb.contains("Install"))
        .expect("install chunk carries its breadcrumb");
    let composed = brain_embed::embed_text_current("guide", &headed.breadcrumb, &headed.text);
    assert!(
        distance_of(composed).await.unwrap() < 1e-4,
        "stored vector is the breadcrumb composition"
    );
    let legacy = brain_embed::embed_text_legacy("guide", &headed.text);
    assert!(
        distance_of(legacy).await.unwrap() > 1e-3,
        "stored vector is NOT the legacy composition for a headed chunk"
    );
    // Negative: no headings → exactly the legacy embedding.
    let (_, pv) = b.knowledge.find_by_title("plain").await.unwrap()[0].clone();
    let pchunks = b.knowledge.version_chunks(&pv).await.unwrap();
    assert!(pchunks.iter().all(|c| c.breadcrumb.is_empty()));
    let plain_legacy = brain_embed::embed_text_legacy("plain", "a headingless fact body");
    assert!(distance_of(plain_legacy).await.unwrap() < 1e-4);
}

// M4 migration: a genuine pre-M4 brain (v1 vectors, NO embed-text
// stamp) refuses under breadcrumb mode until re-embed rewrites its
// vectors; then a legacy-mode downgrade refuses the v2 brain until a
// rollback re-embed restores v1.
#[tokio::test]
async fn m4_legacy_brain_refuses_until_reembed_then_answers() {
    use brain_embed::Embedder as _;
    let _serial = serial().await;
    let home = tempfile::tempdir().unwrap();
    let name = BrainName::parse("plan/m4mig").unwrap();
    // Phase 1 (default legacy mode): learn genuine v1 vectors, then
    // erase the stamp to recreate the exact pre-M4 on-disk shape.
    let before = {
        let s = state(home.path(), 64);
        call(
            &s,
            "attach",
            json!({ "brains": ["plan/m4mig"], "create": true, "write": "plan/m4mig" }),
        )
        .await;
        call(
            &s,
            "learn",
            json!({ "title": "guide", "kind": "source",
                    "body": "# Guide\n\n## Install\n\nInstall the widget with cargo." }),
        )
        .await;
        call(
            &s,
            "think",
            json!({ "query": "install the widget with cargo", "brains": ["plan/m4mig"] }),
        )
        .await
    };
    let dir = home.path().join("brains/plan/m4mig");
    brain_store::Partition::open(&dir)
        .unwrap()
        .clear_embed_text_format()
        .unwrap();
    // Phase 2 (breadcrumb opt-in): absent stamp refuses, re-embed
    // rewrites vectors to the breadcrumb composition.
    let (after_rec, dist_crumb, dist_legacy) = {
        let _mode = BreadcrumbGuard::on();
        let s = state(home.path(), 64);
        let err = match s.brain(&name).await {
            Ok(_) => panic!("a legacy embed-text format must refuse, never be silently searched"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("unset (legacy v1)"), "{err}");
        assert!(err.contains("braind reembed plan/m4mig"), "{err}");
        // Dry-run counts without creating staging tables.
        let dry = braind::reembed::reembed_dry_run(&s, &name).await.unwrap();
        assert_eq!(dry.embedded, 1);
        assert!(dry.versions >= 1 && dry.chunks >= 1, "{dry:?}");
        assert!(!dir.join(REEMBED_NEW).exists(), "dry run created staging");
        let report = reembed(&s, &name).await.unwrap();
        assert_eq!(report.embedded, 1);
        let p = brain_store::Partition::open(&dir).unwrap();
        assert_eq!(
            p.embed_text_format().unwrap(),
            Some(brain_embed::EMBED_TEXT_FORMAT)
        );
        let after = call(
            &s,
            "think",
            json!({ "query": "install the widget with cargo", "brains": ["plan/m4mig"] }),
        )
        .await;
        let b = s.brain(&name).await.unwrap();
        let (_, version) = b.knowledge.find_by_title("guide").await.unwrap()[0].clone();
        let chunks = b.knowledge.version_chunks(&version).await.unwrap();
        let headed = chunks
            .iter()
            .find(|c| c.breadcrumb.contains("Install"))
            .expect("install chunk");
        let embedder = HashEmbedder::new(64);
        let dist = |text: String| {
            let b = &b;
            let embedder = &embedder;
            async move {
                let v = embedder.embed_docs(&[text]).await.unwrap().remove(0);
                b.knowledge
                    .search_chunks(
                        &v,
                        &brain_store::SearchSpec {
                            k: 5,
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap()
                    .first()
                    .map(|h| h.distance)
                    .unwrap()
            }
        };
        let dc = dist(brain_embed::embed_text(
            "guide",
            &headed.breadcrumb,
            &headed.text,
        ))
        .await;
        let dl = dist(brain_embed::embed_text_legacy("guide", &headed.text)).await;
        (after["results"][0]["record"].clone(), dc, dl)
    };
    assert_eq!(after_rec, before["results"][0]["record"]);
    assert!(
        dist_crumb < 1e-4,
        "re-embedded vector is breadcrumb: {dist_crumb}"
    );
    assert!(dist_legacy > 1e-3, "no longer legacy: {dist_legacy}");
    // Phase 3 (downgrade): legacy mode refuses the v2 brain; rollback
    // re-embed restores v1 and the brain answers again.
    let s = state(home.path(), 64);
    let err = match s.brain(&name).await {
        Ok(_) => panic!("legacy mode must refuse a v2 brain"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("embed-text format 2"), "{err}");
    let report = reembed(&s, &name).await.unwrap();
    assert_eq!(report.embedded, 1);
    assert_eq!(
        brain_store::Partition::open(&dir)
            .unwrap()
            .embed_text_format()
            .unwrap(),
        Some(brain_embed::EMBED_TEXT_FORMAT_LEGACY)
    );
    let after = call(
        &s,
        "think",
        json!({ "query": "install the widget with cargo", "brains": ["plan/m4mig"] }),
    )
    .await;
    assert_eq!(
        after["results"][0]["record"],
        before["results"][0]["record"]
    );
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

// M8: `braind index` wiring — empty brains are skipped (not a
// create_index crash), populated brains build, a mid-swap brain
// is refused with the reembed recovery named (never fresh tables
// at the live path), and think answers identically afterwards in
// exact mode.
#[tokio::test]
async fn index_at_skips_empty_builds_and_refuses_interrupted_swaps() {
    let _serial = serial().await;
    let home = tempfile::tempdir().unwrap();
    let bh = BraindHome::new(home.path());
    let name = BrainName::parse("idx").unwrap();
    {
        let s = state(home.path(), 64);
        call(
            &s,
            "attach",
            json!({ "brains": ["idx"], "create": true, "write": "idx" }),
        )
        .await;
        // Empty brain: skipped, not an error.
        let r = index_at(&bh, &name, false).await.unwrap();
        assert_eq!(r.action, "skipped-no-chunks");
        call(
            &s,
            "learn",
            json!({ "title": "indexed fact", "kind": "fact", "body": "ivf indexes are built explicitly" }),
        )
        .await;
    }
    let r = index_at(&bh, &name, false).await.unwrap();
    assert_eq!(r.action, "built");
    assert!(r.indexed_rows >= 1, "{r:?}");
    let r = index_at(&bh, &name, false).await.unwrap();
    assert_eq!(r.action, "already-indexed");
    // Simulate an interrupted swap: live tables moved aside.
    // index_at must REFUSE like the daemon (state.rs), naming the
    // reembed recovery — never resume the swap (only reembed
    // applies the post-swap model/format stamps and heal) and
    // never create fresh live tables.
    let dir = home.path().join("brains/idx");
    let live = dir.join(brain_store::partition::LANCE_DIR);
    std::fs::rename(&live, dir.join(REEMBED_OLD)).unwrap();
    let err = index_at(&bh, &name, false).await.unwrap_err();
    assert!(err.contains("braind reembed idx"), "{err}");
    assert!(!live.exists(), "no fresh tables at the live path");
    // Recovery the error names: move the tables back (what a
    // completed reembed would have produced) and index works.
    std::fs::rename(dir.join(REEMBED_OLD), &live).unwrap();
    let s = state(home.path(), 64);
    let page = call(
        &s,
        "think",
        json!({ "query": "ivf indexes", "brains": ["idx"] }),
    )
    .await;
    assert_eq!(page["results"][0]["title"], "indexed fact");
}

#[tokio::test]
async fn a_rebuild_whose_embeddings_fail_leaves_the_live_tables_alone() {
    let _serial = serial().await;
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

/// Document encoding fails; dense embedding works.
struct NoMatrices(HashEmbedder);

#[async_trait::async_trait]
impl brain_embed::LateInteractionEncoder for NoMatrices {
    fn id(&self) -> &brain_embed::ModelId {
        brain_embed::LateInteractionEncoder::id(&self.0)
    }
    async fn encode_doc(&self, _: &str) -> brain_embed::Result<brain_embed::TokenMatrix> {
        Err(brain_embed::EmbedError::Backend(
            "matrix encoder down".into(),
        ))
    }
    async fn encode_query(&self, text: &str) -> brain_embed::Result<brain_embed::TokenMatrix> {
        self.0.encode_query(text).await
    }
}

/// Counts the passes made over the dense document encoder.
struct CountingDocs {
    inner: HashEmbedder,
    calls: AtomicUsize,
    texts: AtomicUsize,
}

#[async_trait::async_trait]
impl brain_embed::Embedder for CountingDocs {
    fn id(&self) -> &brain_embed::ModelId {
        brain_embed::Embedder::id(&self.inner)
    }
    fn dim(&self) -> usize {
        self.inner.dim()
    }
    async fn embed_docs(&self, texts: &[String]) -> brain_embed::Result<Vec<Vec<f32>>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.texts.fetch_add(texts.len(), Ordering::SeqCst);
        self.inner.embed_docs(texts).await
    }
    async fn embed_query(&self, text: &str) -> brain_embed::Result<Vec<f32>> {
        self.inner.embed_query(text).await
    }
}

fn state_with(
    home: &Path,
    embedder: Arc<dyn brain_embed::Embedder>,
    encoder: Arc<dyn brain_embed::LateInteractionEncoder>,
) -> Arc<AppState> {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    AppState::open(BraindHome::new(home), config, embedder, encoder).unwrap()
}

#[tokio::test]
async fn a_rebuild_without_matrices_is_refused_unless_asked_for() {
    let _serial = serial().await;
    let home = tempfile::tempdir().unwrap();
    let name = BrainName::parse("plan/m").unwrap();
    {
        let s = state(home.path(), 64);
        call(
            &s,
            "attach",
            json!({ "brains": ["plan/m"], "create": true, "write": "plan/m" }),
        )
        .await;
        call(
            &s,
            "learn",
            json!({ "title": "kept", "kind": "fact", "body": "this keeps its matrix" }),
        )
        .await;
        call(
            &s,
            "plan",
            json!({ "brain": "plan/m", "op": "add", "item_type": "task",
                    "title": "calibrate the anemometer" }),
        )
        .await;
    }
    let broken = state_with(
        home.path(),
        Arc::new(HashEmbedder::new(64)),
        Arc::new(NoMatrices(HashEmbedder::new(64))),
    );
    let err = reembed(&broken, &name).await.unwrap_err();
    assert!(err.contains("ColBERT matrix"), "{err}");
    assert!(err.contains("matrix encoder down"), "{err}");
    let dir = home.path().join("brains/plan/m");
    assert!(!dir.join(REEMBED_NEW).exists() && !dir.join(REEMBED_OLD).exists());
    // The live tables still hold every matrix.
    let matrices_missing = |s: Arc<AppState>| {
        let name = name.clone();
        async move {
            let b = s.brain(&name).await.unwrap();
            let none = Some("colbert IS NULL".to_string());
            (
                b.knowledge.chunk_count(none.clone()).await.unwrap(),
                b.knowledge.state_index().count_rows(none).await.unwrap(),
            )
        }
    };
    assert_eq!(matrices_missing(state(home.path(), 64)).await, (0, 0));

    let report = reembed_with(
        &broken,
        &name,
        ReembedOptions {
            allow_missing_matrices: true,
        },
    )
    .await
    .unwrap();
    assert!(report.chunks > 0, "{report:?}");
    assert_eq!(report.chunks_without_matrix, report.chunks, "{report:?}");
    assert_eq!(report.projections_without_matrix, report.projections);
    assert_eq!(
        matrices_missing(state(home.path(), 64)).await,
        (report.chunks, report.projections)
    );
}

#[tokio::test]
async fn a_rebuild_encodes_and_commits_in_batches() {
    let _serial = serial().await;
    let home = tempfile::tempdir().unwrap();
    let name = BrainName::parse("many").unwrap();
    const RECORDS: usize = 150;
    {
        let s = state(home.path(), 64);
        call(
            &s,
            "attach",
            json!({ "brains": ["many"], "create": true, "write": "many" }),
        )
        .await;
        for i in 0..RECORDS {
            call(
                &s,
                "learn",
                json!({ "title": format!("note {i}"), "kind": "fact",
                        "body": format!("sensor {i} reports once a minute") }),
            )
            .await;
        }
    }
    let docs = Arc::new(CountingDocs {
        inner: HashEmbedder::new(64),
        calls: AtomicUsize::new(0),
        texts: AtomicUsize::new(0),
    });
    let s = state_with(home.path(), docs.clone(), Arc::new(HashEmbedder::new(64)));
    let report = reembed(&s, &name).await.unwrap();
    assert_eq!((report.embedded, report.chunks), (RECORDS, RECORDS));
    assert_eq!(docs.texts.load(Ordering::SeqCst), RECORDS);
    assert!(
        docs.calls.load(Ordering::SeqCst) <= RECORDS.div_ceil(64),
        "{} encoder passes for {RECORDS} records",
        docs.calls.load(Ordering::SeqCst)
    );
    // The chunk table is one create plus one commit per batch of rows.
    let b = s.brain(&name).await.unwrap();
    let commits = b.knowledge.chunks().version().await.unwrap();
    assert!(commits <= 3, "{commits} chunk table versions");
}

#[tokio::test]
async fn a_rebuild_replaces_stored_chunks_with_the_current_chunking() {
    let _serial = serial().await;
    let home = tempfile::tempdir().unwrap();
    let name = BrainName::parse("old").unwrap();
    let body = "# Guide\n\n## Install\n\nInstall the widget with cargo.\n\n## Usage\n\nRun the widget daily.";
    let (version, current) = {
        let s = state(home.path(), 64);
        call(
            &s,
            "attach",
            json!({ "brains": ["old"], "create": true, "write": "old" }),
        )
        .await;
        call(
            &s,
            "learn",
            json!({ "title": "guide", "kind": "source", "body": body }),
        )
        .await;
        let b = s.brain(&name).await.unwrap();
        let (entity, version) = b.knowledge.find_by_title("guide").await.unwrap()[0].clone();
        let current = b.knowledge.version_chunks(&version).await.unwrap();
        assert!(current.len() > 1, "{current:?}");
        // Store what a different chunker would have left: one rewritten chunk.
        b.knowledge.delete_version_chunks(&version).await.unwrap();
        b.knowledge
            .append_chunks(&[brain_store::ChunkRow {
                version_id: version.clone(),
                entity_id: entity,
                chunk_index: 0,
                breadcrumb: String::new(),
                text: "Guide Install Usage".into(),
                dense: Some(vec![1.0; 64]),
                colbert: None,
                colbert_tokens: 0,
                created_at: "2026-01-01T00:00:00.000000Z".into(),
                tier: "learned".into(),
                kind: "source".into(),
                topics: vec![],
                tags: vec![],
                confidence: 0.7,
            }])
            .await
            .unwrap();
        (version, current)
    };
    let s = state(home.path(), 64);
    reembed(&s, &name).await.unwrap();
    let b = s.brain(&name).await.unwrap();
    assert_eq!(b.knowledge.version_chunks(&version).await.unwrap(), current);
}
