//! A reproducible dispatch benchmark with no network, model downloads or live data.
//! cargo test -p braind --test knowledge_latency -- --ignored --nocapture
use std::{sync::Arc, time::Instant};

use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::{config::Config, state::AppState, tools};
use serde_json::{json, Value};

async fn call(state: &AppState, name: &str, args: Value) -> Value {
    tools::dispatch(state, "latency", name, args).await.unwrap()
}

fn report(name: &str, samples: &mut [u128]) {
    samples.sort_unstable();
    let p = |q: usize| samples[(samples.len() * q).div_ceil(100) - 1] as f64 / 1_000.;
    eprintln!(
        "{name} n={} p50={:.2}ms p95={:.2}ms",
        samples.len(),
        p(50),
        p(95)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "manual latency measurements, not a wall-clock assertion"]
async fn knowledge_latency() {
    let dir = tempfile::tempdir().unwrap();
    let embedder = Arc::new(HashEmbedder::new(64));
    let mut cfg = Config::default();
    cfg.origin.user = Some("tester".into());
    cfg.origin.host = Some("testhost".into());
    let state =
        AppState::open(BraindHome::new(dir.path()), cfg, embedder.clone(), embedder).unwrap();
    call(
        &state,
        "attach",
        json!({"brains":["bench"], "create":true, "write":"bench"}),
    )
    .await;
    let mut learn = Vec::new();
    let mut refs = Vec::new();
    for i in 0..80 {
        let args = json!({"title":format!("Axis {i}"), "kind":"insight", "topics":["geometry"],
            "body":format!("The coverage proof checks interval {i} and axis {}", i%7)});
        let t = Instant::now();
        let out = call(&state, "learn", args).await;
        if i >= 48 {
            learn.push(t.elapsed().as_micros());
        }
        assert_eq!(out["rev"], 1);
        refs.push(out["ref"].as_str().unwrap().to_owned());
    }
    report("learn", &mut learn);
    let (mut follow, mut search) = (Vec::new(), Vec::new());
    for i in 0..17 {
        let r = &refs[(i * 7) % refs.len()];
        let t = Instant::now();
        let out = call(&state, "think", json!({"ref": r, "view":"record"})).await;
        let read = t.elapsed().as_micros();
        assert_eq!(&out["ref"], r);
        let t = Instant::now();
        let out = call(
            &state,
            "think",
            json!({"query":format!("interval coverage axis {}",i%7),
            "n":8, "budget_tokens":8192}),
        )
        .await;
        if i != 0 {
            follow.push(read);
            search.push(t.elapsed().as_micros());
        }
        assert_eq!(out["results"].as_array().unwrap().len(), 8);
    }
    report("think/ref", &mut follow);
    report("think/search(8)", &mut search);
}
