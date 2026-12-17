//! DESIGN §15.5 group wiring: subscribe->publish->exactly-one assigned->
//! ack advances group cursor->restart persistence->next member; stale
//! generation fenced; stream delivers to assignee only.
#![cfg(feature = "grpc")]

use std::sync::Arc;

use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::bus::EventSource;
use braind::config::Config;
use braind::state::AppState;
use braind::tools;
use serde_json::{json, Value};

fn test_state(home: &std::path::Path) -> Arc<AppState> {
    let embedder = Arc::new(HashEmbedder::new(64));
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    config.bus.burst = 1_000_000;
    config.bus.rate_per_min = 1_000_000;
    AppState::open(BraindHome::new(home), config, embedder.clone(), embedder).unwrap()
}

async fn dispatch(state: &AppState, session: &str, tool: &str, args: Value) -> Value {
    tools::dispatch(state, session, tool, args)
        .await
        .unwrap_or_else(|e| panic!("dispatch {tool} refused: {e}"))
}
async fn dispatch_err(state: &AppState, session: &str, tool: &str, args: Value) -> String {
    tools::dispatch(state, session, tool, args)
        .await
        .map(|v| panic!("dispatch {tool} should refuse, got {v}"))
        .unwrap_err()
        .to_string()
}

async fn register(state: &AppState, session: &str) {
    dispatch(
        state,
        session,
        "attach",
        json!({"brains":["room"],"create":true,"agent":{"harness":"muse","subscriptions":[]}}),
    )
    .await;
    dispatch(
        state,
        session,
        "bus",
        json!({"op":"subscribe","subscriptions":["group:workers=room"]}),
    )
    .await;
}

async fn publish(state: &AppState, body: &str) -> String {
    let out = dispatch(
        state,
        "sess-pub",
        "bus",
        json!({"op":"publish","brain":"room","class":"chat","body":body}),
    )
    .await;
    out["ref"]
        .as_str()
        .unwrap()
        .strip_prefix("room:events:")
        .unwrap()
        .to_string()
}

async fn chat_items(state: &AppState, session: &str) -> Vec<Value> {
    let page = dispatch(state, session, "bus", json!({"op":"inbox"})).await;
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["class"] == "chat")
        .cloned()
        .collect()
}

#[tokio::test]
async fn group_subscribe_publish_assign_ack_restart_next() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;

    let e1 = publish(&st, "first").await;
    let a1 = chat_items(&st, "sess-a").await;
    let b1 = chat_items(&st, "sess-b").await;
    let (assignee, assigned, other) = if a1.iter().any(|i| i["event_id"] == e1) {
        ("sess-a", a1, b1)
    } else {
        ("sess-b", b1, a1)
    };
    let item = assigned
        .iter()
        .find(|i| i["event_id"] == e1)
        .expect("exactly one assignee receives e1");
    assert!(
        !other.iter().any(|i| i["event_id"] == e1),
        "non-assignee must not receive e1"
    );
    assert_eq!(item["settlement_target"], "group:workers");
    let gen = item["generation"].as_u64().expect("generation");
    assert_eq!(gen, 1);

    // Fenced/stale generation refuses and settles nothing.
    let err = dispatch_err(
        &st,
        assignee,
        "bus",
        json!({"op":"ack","event_ids":[e1],"target":"group:workers","generation":99}),
    )
    .await;
    assert!(err.to_lowercase().contains("stale"), "stale gen: {err}");
    // Legacy event_ids-only ack cannot settle a generation delivery (A12).
    let err = dispatch_err(&st, assignee, "bus", json!({"op":"ack","event_ids":[e1]})).await;
    assert!(
        err.contains("legacy ack") || err.contains("settlement target"),
        "legacy ack: {err}"
    );

    // Correct targeted ack advances the group checkpoint, not the acker alone.
    dispatch(
        &st,
        assignee,
        "bus",
        json!({"op":"ack","event_ids":[e1],"target":"group:workers","generation":gen}),
    )
    .await;
    let row = st
        .registry
        .group_state("workers")
        .unwrap()
        .expect("persisted group checkpoint");
    assert!(
        row.checkpoint_blob.is_some(),
        "checkpoint persisted in SQLite"
    );

    // Second member now gets the NEXT message; first is settled for the group.
    let e2 = publish(&st, "second").await;
    let a2 = chat_items(&st, "sess-a").await;
    let b2 = chat_items(&st, "sess-b").await;
    assert!(!a2.iter().any(|i| i["event_id"] == e1) && !b2.iter().any(|i| i["event_id"] == e1));
    let holders: Vec<&str> = [("sess-a", &a2), ("sess-b", &b2)]
        .iter()
        .filter(|(_, items)| items.iter().any(|i| i["event_id"] == e2))
        .map(|(s, _)| *s)
        .collect();
    assert_eq!(
        holders.len(),
        1,
        "exactly one assignee for e2: {a2:?} {b2:?}"
    );
    let holder = holders[0];
    let gen2 = [a2, b2]
        .concat()
        .iter()
        .find(|i| i["event_id"] == e2)
        .unwrap()["generation"]
        .as_u64()
        .unwrap();
    assert_eq!(gen2, 2);
    dispatch(
        &st,
        holder,
        "bus",
        json!({"op":"ack","event_ids":[e2],"target":"group:workers","generation":gen2}),
    )
    .await;

    // Daemon restart: checkpoint survives in SQLite; next message assigned once.
    drop(st);
    let st2 = test_state(home.path());
    register(&st2, "sess-a").await;
    register(&st2, "sess-b").await;
    let e3 = publish(&st2, "third").await;
    let a3 = chat_items(&st2, "sess-a").await;
    let b3 = chat_items(&st2, "sess-b").await;
    assert!(!a3
        .iter()
        .any(|i| i["event_id"] == e1 || i["event_id"] == e2));
    assert!(!b3
        .iter()
        .any(|i| i["event_id"] == e1 || i["event_id"] == e2));
    let n3 = [a3, b3]
        .concat()
        .iter()
        .filter(|i| i["event_id"] == e3)
        .count();
    assert_eq!(n3, 1, "exactly one assignee after restart");
}

async fn digest_counts(state: &AppState, session: &str) -> Value {
    dispatch(state, session, "bus", json!({"op":"digest"})).await
}

#[tokio::test]
async fn digest_is_assignment_gated_while_broadcast_counts() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    // A broadcast brain both sessions also follow.
    for s in ["sess-a", "sess-b"] {
        dispatch(
            &st,
            s,
            "attach",
            json!({"brains":["hall"],"create":true,"agent":{"harness":"muse","subscriptions":[]}}),
        )
        .await;
        dispatch(
            &st,
            s,
            "bus",
            json!({"op":"subscribe","subscriptions":["group:workers=room","hall"]}),
        )
        .await;
    }
    let e1 = publish(&st, "group work").await;
    let hall = dispatch(
        &st,
        "sess-pub",
        "bus",
        json!({"op":"publish","brain":"hall","class":"chat","body":"broadcast note"}),
    )
    .await;
    let hall_id = hall["ref"]
        .as_str()
        .unwrap()
        .strip_prefix("hall:events:")
        .unwrap()
        .to_string();

    // Before any inbox handoff: exactly one member's digest counts
    // the pending group event; both count the broadcast event.
    let da = digest_counts(&st, "sess-a").await;
    let db = digest_counts(&st, "sess-b").await;
    let sees = |d: &Value, id: &str| {
        d["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["event_id"] == id)
    };
    assert!(
        sees(&da, &hall_id) && sees(&db, &hall_id),
        "broadcast counts for both: {da} {db}"
    );
    assert_ne!(
        sees(&da, &e1),
        sees(&db, &e1),
        "exactly one digest sees group event: {da} {db}"
    );
    let (assignee, other) = if sees(&da, &e1) {
        ("sess-a", "sess-b")
    } else {
        ("sess-b", "sess-a")
    };
    let d_other = digest_counts(&st, other).await;
    assert_eq!(
        d_other["counts"]["chat"].as_u64().unwrap(),
        1,
        "non-assignee counts broadcast only: {d_other}"
    );
    // Persisted group state is untouched by the digests above.
    assert_eq!(
        st.registry
            .group_state("workers")
            .unwrap()
            .unwrap()
            .next_generation,
        0
    );
    // Envelope digest is gated the same way.
    let env_other = st.envelope_digest(other).await.unwrap();
    assert!(env_other.items().iter().all(|i| i.event_id != e1));
    let env_assignee = st.envelope_digest(assignee).await.unwrap();
    assert!(env_assignee.items().iter().any(|i| i.event_id == e1));

    // The digest claimed nothing: inbox still assigns the event once,
    // to the same member the digest showed it to.
    let items = chat_items(&st, assignee).await;
    let item = items
        .iter()
        .find(|i| i["event_id"] == e1)
        .expect("assignee inbox has e1");
    // Generation 1: the digest consumed no generation (no claim).
    assert_eq!(item["generation"].as_u64().unwrap(), 1);
    let other_items = chat_items(&st, other).await;
    assert!(!other_items.iter().any(|i| i["event_id"] == e1));
}

#[tokio::test]
async fn settled_ack_replay_after_restart_is_idempotent_via_persisted_last_settled() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    let e1 = publish(&st, "replay me").await;
    let a1 = chat_items(&st, "sess-a").await;
    let b1 = chat_items(&st, "sess-b").await;
    let (assignee, assigned) = if a1.iter().any(|i| i["event_id"] == e1) {
        ("sess-a", a1)
    } else {
        ("sess-b", b1)
    };
    let gen = assigned.iter().find(|i| i["event_id"] == e1).unwrap()["generation"]
        .as_u64()
        .unwrap();
    dispatch(
        &st,
        assignee,
        "bus",
        json!({"op":"ack","event_ids":[e1],"target":"group:workers","generation":gen}),
    )
    .await;
    let row = st.registry.group_state("workers").unwrap().unwrap();
    let settled_json = row
        .last_settled_json
        .clone()
        .expect("last_settled persisted");
    assert!(
        settled_json.contains(&e1),
        "settled identity names e1: {settled_json}"
    );
    let blob_before = row.checkpoint_blob.clone();
    drop(st);

    // Restart: registry + AppState rebuilt from the same home.
    let st2 = test_state(home.path());
    register(&st2, "sess-a").await;
    register(&st2, "sess-b").await;
    // Replay of the same ack: idempotent no-op, no error, no regression.
    dispatch(
        &st2,
        assignee,
        "bus",
        json!({"op":"ack","event_ids":[e1],"target":"group:workers","generation":gen}),
    )
    .await;
    let row2 = st2.registry.group_state("workers").unwrap().unwrap();
    assert_eq!(
        row2.checkpoint_blob, blob_before,
        "checkpoint must not regress"
    );
    // Stale generation on the settled identity still refuses.
    let err = dispatch_err(
        &st2,
        assignee,
        "bus",
        json!({"op":"ack","event_ids":[e1],"target":"group:workers","generation":99}),
    )
    .await;
    assert!(
        err.to_lowercase().contains("stale"),
        "stale after restart: {err}"
    );
    // And a fresh event acked with a stale generation refuses too.
    let e2 = publish(&st2, "next").await;
    let a2 = chat_items(&st2, "sess-a").await;
    let b2 = chat_items(&st2, "sess-b").await;
    let holder_items = if a2.iter().any(|i| i["event_id"] == e2) {
        a2
    } else {
        b2
    };
    let gen2 = holder_items.iter().find(|i| i["event_id"] == e2).unwrap()["generation"]
        .as_u64()
        .unwrap();
    let holder = if chat_items(&st2, "sess-a")
        .await
        .iter()
        .any(|i| i["event_id"] == e2)
    {
        "sess-a"
    } else {
        "sess-b"
    };
    let err = dispatch_err(
        &st2,
        holder,
        "bus",
        json!({"op":"ack","event_ids":[e2],"target":"group:workers","generation":gen2 + 50}),
    )
    .await;
    assert!(
        err.to_lowercase().contains("stale"),
        "stale fresh ack: {err}"
    );
}

#[tokio::test]
async fn stream_group_delivery_assignee_only_and_wake_dispatcher() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    let e1 = publish(&st, "streamed").await;

    let subs = vec!["group:workers=room".to_string()];
    let mut rx_a = EventSource::subscribe(&*st, "sess-a", &subs, None)
        .await
        .unwrap();
    let mut rx_b = EventSource::subscribe(&*st, "sess-b", &subs, None)
        .await
        .unwrap();
    let mut frames_a = Vec::new();
    while let Ok(Some(f)) =
        tokio::time::timeout(std::time::Duration::from_millis(300), rx_a.recv()).await
    {
        frames_a.push(f.unwrap().event);
    }
    let mut frames_b = Vec::new();
    while let Ok(Some(f)) =
        tokio::time::timeout(std::time::Duration::from_millis(300), rx_b.recv()).await
    {
        frames_b.push(f.unwrap().event);
    }
    let all: Vec<_> = frames_a
        .iter()
        .chain(&frames_b)
        .filter(|e| e.event_id == e1)
        .collect();
    assert_eq!(
        all.len(),
        1,
        "stream delivers group event to exactly one assignee"
    );
    let ev = all[0].clone();
    assert_eq!(ev.settlement_target.as_deref(), Some("group:workers"));
    assert_eq!(ev.generation, Some(1));

    // Assignee's wake_eligible delivery reaches WakeDispatcher exactly once.
    let mut ev2 = ev.clone();
    ev2.wake_eligible = true;
    let mut dispatcher = braind::wake::WakeDispatcher::new(Box::new(braind::wake::SeamAdapter));
    let rec = dispatcher.dispatch(&ev2).expect("wake dispatched");
    assert_eq!(rec.event_id, e1);
    assert!(dispatcher.dispatch(&ev2).is_none(), "dedupe on redelivery");
}
