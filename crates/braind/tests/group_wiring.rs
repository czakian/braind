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

/// Pull both members until `event` is handed to one of them, returning
/// that member and the assignment generation. A pull answered by an
/// archive resync is repeated: the next one replays past it.
async fn claim(state: &AppState, event: &str) -> (&'static str, u64) {
    for session in ["sess-a", "sess-b"] {
        for _ in 0..4 {
            match tools::dispatch(state, session, "bus", json!({"op":"inbox"})).await {
                Ok(page) => {
                    let held = page["items"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|i| i["event_id"] == event && i["settlement_target"].is_string())
                        .and_then(|i| i["generation"].as_u64());
                    if let Some(generation) = held {
                        return (session, generation);
                    }
                    break;
                }
                Err(e) if e.to_string().contains("resync") => continue,
                Err(e) => panic!("inbox refused: {e}"),
            }
        }
    }
    panic!("no member was handed {event}");
}

async fn group_ack(
    state: &AppState,
    session: &str,
    event: &str,
    generation: u64,
) -> Result<Value, String> {
    tools::dispatch(
        state,
        session,
        "bus",
        json!({"op":"ack","event_ids":[event],"target":"group:workers","generation":generation}),
    )
    .await
    .map_err(|e| e.to_string())
}

/// The `workers` checkpoint position in its one source.
fn group_position(state: &AppState) -> i64 {
    let row = state.registry.group_state("workers").unwrap().unwrap();
    let checkpoint = brain_store::Cursor::decode_opt(row.checkpoint_blob.as_deref()).unwrap();
    checkpoint.positions().values().copied().max().unwrap_or(0)
}

async fn seq_of(state: &AppState, event: &str) -> i64 {
    let room = brain_store::BrainName::parse("room").unwrap();
    let brain = state.brain(&room).await.unwrap();
    brain.partition.bus().get(event).unwrap().unwrap().seq
}

/// Move all but the newest `keep` events of `room` to the archive.
async fn archive_all_but(state: &AppState, keep: u64) {
    let room = brain_store::BrainName::parse("room").unwrap();
    let brain = state.brain(&room).await.unwrap();
    let mut caps = state.config.bus.caps();
    caps.live_max_events = keep;
    brain
        .partition
        .bus()
        .archive_sweep(chrono::Utc::now(), &caps)
        .unwrap();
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

async fn register_ephemeral(state: &AppState, session: &str) {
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
        json!({"op":"subscribe","subscriptions":["group:eph=room;ephemeral"]}),
    )
    .await;
}

#[tokio::test]
async fn group_ack_omitted_or_zero_generation_refuses() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    let e1 = publish(&st, "needs generation").await;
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
    for args in [
        json!({"op":"ack","event_ids":[e1],"target":"group:workers"}),
        json!({"op":"ack","event_ids":[e1],"target":"group:workers","generation":0}),
    ] {
        let err = dispatch_err(&st, assignee, "bus", args).await;
        assert!(
            err.to_lowercase().contains("stale") || err.to_lowercase().contains("generation"),
            "omitted/zero generation must refuse: {err}"
        );
    }
    // Nothing settled: the correct generation still works.
    dispatch(
        &st,
        assignee,
        "bus",
        json!({"op":"ack","event_ids":[e1],"target":"group:workers","generation":gen}),
    )
    .await;
}

#[tokio::test]
async fn claim_restart_without_ack_reclaims_with_next_generation() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    let e1 = publish(&st, "claimed then restart").await;
    let a1 = chat_items(&st, "sess-a").await;
    let b1 = chat_items(&st, "sess-b").await;
    let assigned = if a1.iter().any(|i| i["event_id"] == e1) {
        a1
    } else {
        b1
    };
    assert_eq!(
        assigned.iter().find(|i| i["event_id"] == e1).unwrap()["generation"]
            .as_u64()
            .unwrap(),
        1
    );
    drop(st);
    // Restart without ack: the persisted generation must not reissue.
    let st2 = test_state(home.path());
    register(&st2, "sess-a").await;
    register(&st2, "sess-b").await;
    let a2 = chat_items(&st2, "sess-a").await;
    let b2 = chat_items(&st2, "sess-b").await;
    let (holder, items2) = if a2.iter().any(|i| i["event_id"] == e1) {
        ("sess-a", a2)
    } else {
        ("sess-b", b2)
    };
    let gen2 = items2.iter().find(|i| i["event_id"] == e1).unwrap()["generation"]
        .as_u64()
        .unwrap();
    assert_eq!(gen2, 2, "reclaim after restart increments generation");
    let err = dispatch_err(
        &st2,
        holder,
        "bus",
        json!({"op":"ack","event_ids":[e1],"target":"group:workers","generation":1}),
    )
    .await;
    assert!(err.to_lowercase().contains("stale"), "gen 1 fences: {err}");
    dispatch(
        &st2,
        holder,
        "bus",
        json!({"op":"ack","event_ids":[e1],"target":"group:workers","generation":gen2}),
    )
    .await;
}

#[tokio::test]
async fn group_settlement_persist_failure_rolls_back_and_retry_succeeds() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    let e1 = publish(&st, "atomic me").await;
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
    let blob_before = st
        .registry
        .group_state("workers")
        .unwrap()
        .unwrap()
        .checkpoint_blob
        .clone();
    // Inject a registry write failure for the settlement publish.
    let fail = |on: bool| {
        let conn = rusqlite::Connection::open(home.path().join("registry.sqlite")).unwrap();
        if on {
            conn.execute_batch(
                "CREATE TRIGGER fail_group_ins BEFORE INSERT ON group_state \
                 BEGIN SELECT RAISE(ABORT, 'injected persist failure'); END; \
                 CREATE TRIGGER fail_group_upd BEFORE UPDATE ON group_state \
                 BEGIN SELECT RAISE(ABORT, 'injected persist failure'); END;",
            )
            .unwrap();
        } else {
            conn.execute_batch(
                "DROP TRIGGER IF EXISTS fail_group_ins; DROP TRIGGER IF EXISTS fail_group_upd;",
            )
            .unwrap();
        }
    };
    fail(true);
    let err = dispatch_err(
        &st,
        assignee,
        "bus",
        json!({"op":"ack","event_ids":[e1],"target":"group:workers","generation":gen}),
    )
    .await;
    assert!(!err.is_empty());
    fail(false);
    // Durable checkpoint unchanged and the assignment survived the
    // rollback: the same generation settles on retry.
    let row = st.registry.group_state("workers").unwrap().unwrap();
    assert_eq!(
        row.checkpoint_blob, blob_before,
        "failed publish settles nothing durable"
    );
    assert!(row.last_settled_json.is_none());
    let still = chat_items(&st, assignee).await;
    let item = still
        .iter()
        .find(|i| i["event_id"] == e1)
        .expect("e1 still delivered after failed settlement");
    assert_eq!(item["generation"].as_u64().unwrap(), gen);
    dispatch(
        &st,
        assignee,
        "bus",
        json!({"op":"ack","event_ids":[e1],"target":"group:workers","generation":gen}),
    )
    .await;
    let row = st.registry.group_state("workers").unwrap().unwrap();
    assert!(row.last_settled_json.is_some(), "retry settles durably");
}

#[tokio::test]
async fn batch_group_ack_refuses_atomically() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    let e1 = publish(&st, "batch one").await;
    let e2 = publish(&st, "batch two").await;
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
    let blob_before = st
        .registry
        .group_state("workers")
        .unwrap()
        .unwrap()
        .checkpoint_blob
        .clone();
    // e2 has no assignment yet: the whole batch refuses, e1 included.
    let err = dispatch_err(
        &st,
        assignee,
        "bus",
        json!({"op":"ack","event_ids":[e1, e2],"target":"group:workers","generation":gen}),
    )
    .await;
    assert!(!err.is_empty());
    let row = st.registry.group_state("workers").unwrap().unwrap();
    assert_eq!(
        row.checkpoint_blob, blob_before,
        "partial batch settles nothing"
    );
    assert!(row.last_settled_json.is_none());
    dispatch(
        &st,
        assignee,
        "bus",
        json!({"op":"ack","event_ids":[e1],"target":"group:workers","generation":gen}),
    )
    .await;
}

#[tokio::test]
async fn broadcast_and_group_overlap_settle_independently() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    for s in ["sess-a", "sess-b"] {
        dispatch(
            &st,
            s,
            "bus",
            json!({"op":"subscribe","subscriptions":["group:workers=room","room"]}),
        )
        .await;
    }
    let e1 = publish(&st, "overlap").await;
    let a1 = chat_items(&st, "sess-a").await;
    let b1 = chat_items(&st, "sess-b").await;
    let copies = |items: &[Value]| items.iter().filter(|i| i["event_id"] == e1).count();
    let (assignee, other, a_items, o_items) = if a1
        .iter()
        .any(|i| i["event_id"] == e1 && i["settlement_target"] == "group:workers")
    {
        ("sess-a", "sess-b", a1, b1)
    } else {
        ("sess-b", "sess-a", b1, a1)
    };
    assert_eq!(
        copies(&a_items),
        2,
        "assignee holds broadcast + group copies: {a_items:?}"
    );
    assert_eq!(
        copies(&o_items),
        1,
        "other member holds broadcast copy only: {o_items:?}"
    );
    let gen = a_items
        .iter()
        .find(|i| i["event_id"] == e1 && i["settlement_target"] == "group:workers")
        .unwrap()["generation"]
        .as_u64()
        .unwrap();
    // The assignee's legacy ack is ambiguous (two live targets).
    let err = dispatch_err(&st, assignee, "bus", json!({"op":"ack","event_ids":[e1]})).await;
    assert!(
        err.contains("legacy ack")
            || err.contains("settlement target")
            || err.contains("live targets"),
        "ambiguous legacy ack: {err}"
    );
    // The other member settles only its broadcast copy.
    dispatch(&st, other, "bus", json!({"op":"ack","event_ids":[e1]})).await;
    // The assignee settles the group copy with its generation, then
    // its own broadcast copy legacy-style (group target is gone).
    dispatch(
        &st,
        assignee,
        "bus",
        json!({"op":"ack","event_ids":[e1],"target":"group:workers","generation":gen}),
    )
    .await;
    dispatch(&st, assignee, "bus", json!({"op":"ack","event_ids":[e1]})).await;
    assert!(!chat_items(&st, "sess-a")
        .await
        .iter()
        .any(|i| i["event_id"] == e1));
    assert!(!chat_items(&st, "sess-b")
        .await
        .iter()
        .any(|i| i["event_id"] == e1));
}

#[tokio::test]
async fn ephemeral_group_starts_at_live_tail_and_is_not_persisted() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    dispatch(
        &st,
        "sess-a",
        "attach",
        json!({"brains":["room"],"create":true,"agent":{"harness":"muse","subscriptions":[]}}),
    )
    .await;
    let e0 = publish(&st, "before ephemeral existed").await;
    register_ephemeral(&st, "sess-a").await;
    register_ephemeral(&st, "sess-b").await;
    let a0 = chat_items(&st, "sess-a").await;
    let b0 = chat_items(&st, "sess-b").await;
    assert!(
        !a0.iter().any(|i| i["event_id"] == e0) && !b0.iter().any(|i| i["event_id"] == e0),
        "ephemeral join must not replay backlog: {a0:?} {b0:?}"
    );
    assert!(
        st.registry.group_state("eph").unwrap().is_none(),
        "ephemeral groups are never persisted"
    );
    let e1 = publish(&st, "after ephemeral").await;
    let all = [
        chat_items(&st, "sess-a").await,
        chat_items(&st, "sess-b").await,
    ]
    .concat();
    assert_eq!(
        all.iter().filter(|i| i["event_id"] == e1).count(),
        1,
        "exactly one ephemeral assignee"
    );
}

#[tokio::test]
async fn digest_after_restart_without_resubscribe_counts_group_event() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    let e1 = publish(&st, "digest me after restart").await;
    drop(st);
    let st2 = test_state(home.path());
    // No subscribe/inbox after restart: digests alone must surface it
    // to exactly one member.
    let da = digest_counts(&st2, "sess-a").await;
    let db = digest_counts(&st2, "sess-b").await;
    let sees = |d: &Value| {
        d["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["event_id"] == e1)
    };
    assert_ne!(
        sees(&da),
        sees(&db),
        "exactly one post-restart digest sees e1: {da} {db}"
    );
}

#[tokio::test]
async fn refused_group_subscribe_leaves_subscriptions_untouched() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    // Conflicting scope for the existing group name refuses...
    let err = dispatch_err(
        &st,
        "sess-a",
        "bus",
        json!({"op":"subscribe","subscriptions":["group:workers=hall"]}),
    )
    .await;
    assert!(!err.is_empty());
    // ...and so does an invalid inner filter.
    let err = dispatch_err(
        &st,
        "sess-a",
        "bus",
        json!({"op":"subscribe","subscriptions":["group:workers="]}),
    )
    .await;
    assert!(!err.is_empty());
    // The stored subscription still joins the original group.
    let e1 = publish(&st, "still subscribed").await;
    let items = chat_items(&st, "sess-a").await;
    assert!(
        items
            .iter()
            .any(|i| i["event_id"] == e1 && i["settlement_target"] == "group:workers"),
        "original group subscription intact: {items:?}"
    );
}

#[tokio::test]
async fn unrelated_group_checkpoint_never_skips_fresh_broadcast() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    let e1 = publish(&st, "group settled").await;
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
    // A fresh session with personal cursor 0 and an unrelated group
    // subscription must still see e1 on its broadcast subscription:
    // the workers checkpoint (room=1) must never raise its base.
    dispatch(
        &st,
        "sess-c",
        "attach",
        json!({"brains":["room","hall"],"create":true,"agent":{"harness":"muse","subscriptions":[]}}),
    )
    .await;
    dispatch(
        &st,
        "sess-c",
        "bus",
        json!({"op":"subscribe","subscriptions":["group:other=hall","room"]}),
    )
    .await;
    let c = chat_items(&st, "sess-c").await;
    assert!(
        c.iter().any(|i| i["event_id"] == e1),
        "fresh broadcast subscriber must not skip e1: {c:?}"
    );
}

#[tokio::test]
async fn addressed_event_never_deadlocks_group_ack() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let ack_b = dispatch(
        &st,
        "sess-b",
        "attach",
        json!({"brains":["room"],"create":true,"agent":{"harness":"muse","subscriptions":[]}}),
    )
    .await;
    let agent_b = ack_b["agent"]["agent_id"].as_str().unwrap().to_string();
    register(&st, "sess-a").await;
    // register() for sess-b after capturing its agent id:
    dispatch(
        &st,
        "sess-b",
        "bus",
        json!({"op":"subscribe","subscriptions":["group:workers=room"]}),
    )
    .await;
    let addr = dispatch(
        &st,
        "sess-pub",
        "bus",
        json!({"op":"publish","brain":"room","class":"chat","body":"for b only","recipient_agent_id":agent_b}),
    )
    .await;
    let e_addr = addr["ref"]
        .as_str()
        .unwrap()
        .strip_prefix("room:events:")
        .unwrap()
        .to_string();
    let e2 = publish(&st, "group work").await;
    let a = chat_items(&st, "sess-a").await;
    let b = chat_items(&st, "sess-b").await;
    // Addressed copy reaches only its addressee; group work is
    // assigned exactly once regardless of the addressed seq before it.
    assert!(
        b.iter().any(|i| i["event_id"] == e_addr),
        "addressee sees addressed: {b:?}"
    );
    assert!(
        !a.iter().any(|i| i["event_id"] == e_addr),
        "non-addressee does not: {a:?}"
    );
    // Digest visibility matches: addressee only.
    let da = digest_counts(&st, "sess-a").await;
    let db = digest_counts(&st, "sess-b").await;
    let dsees = |d: &Value| {
        d["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["event_id"] == e_addr)
    };
    assert!(dsees(&db), "addressee digest sees addressed: {db}");
    assert!(!dsees(&da), "non-addressee digest hides addressed: {da}");
    let (holder, items) = if a.iter().any(|i| i["event_id"] == e2) {
        ("sess-a", a)
    } else {
        ("sess-b", b)
    };
    let gen = items.iter().find(|i| i["event_id"] == e2).unwrap()["generation"]
        .as_u64()
        .unwrap();
    // The group ack crosses the addressed slot: no AckGap deadlock.
    dispatch(
        &st,
        holder,
        "bus",
        json!({"op":"ack","event_ids":[e2],"target":"group:workers","generation":gen}),
    )
    .await;
}

#[tokio::test]
async fn addressed_digest_visible_to_broadcast_subscribers() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let ack_b = dispatch(
        &st,
        "sess-b",
        "attach",
        json!({"brains":["room"],"create":true,"agent":{"harness":"muse","subscriptions":[]}}),
    )
    .await;
    let agent_b = ack_b["agent"]["agent_id"].as_str().unwrap().to_string();
    for s in ["sess-a", "sess-b"] {
        dispatch(
            &st,
            s,
            "bus",
            json!({"op":"subscribe","subscriptions":["room"]}),
        )
        .await;
    }
    let addr = dispatch(
        &st,
        "sess-pub",
        "bus",
        json!({"op":"publish","brain":"room","class":"chat","body":"addressed but broadcast-visible","recipient_agent_id":agent_b}),
    )
    .await;
    let e_addr = addr["ref"]
        .as_str()
        .unwrap()
        .strip_prefix("room:events:")
        .unwrap()
        .to_string();
    // Broadcast subscribers see addressed events in inbox and digest
    // alike (the digest never hides what the inbox delivers).
    for s in ["sess-a", "sess-b"] {
        let d = digest_counts(&st, s).await;
        assert!(
            d["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["event_id"] == e_addr),
            "digest for {s} sees addressed broadcast event: {d}"
        );
    }
}

#[tokio::test]
async fn explicit_broadcast_ack_settles_while_group_assignment_live() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    for s in ["sess-a", "sess-b"] {
        dispatch(
            &st,
            s,
            "bus",
            json!({"op":"subscribe","subscriptions":["group:workers=room","room"]}),
        )
        .await;
    }
    let e1 = publish(&st, "explicit overlap").await;
    let a1 = chat_items(&st, "sess-a").await;
    let b1 = chat_items(&st, "sess-b").await;
    let (assignee, a_items) = if a1
        .iter()
        .any(|i| i["event_id"] == e1 && i["settlement_target"] == "group:workers")
    {
        ("sess-a", a1)
    } else {
        ("sess-b", b1)
    };
    let gen = a_items
        .iter()
        .find(|i| i["event_id"] == e1 && i["settlement_target"] == "group:workers")
        .unwrap()["generation"]
        .as_u64()
        .unwrap();
    let owner = st.session_snapshot(assignee).agent_id.unwrap();
    // Explicit broadcast target settles the personal copy even while
    // the group assignment is live (no legacy ambiguity inference).
    dispatch(
        &st,
        assignee,
        "bus",
        json!({"op":"ack","event_ids":[e1],"target":format!("broadcast:{owner}")}),
    )
    .await;
    // Group obligation is untouched and still settles by generation.
    dispatch(
        &st,
        assignee,
        "bus",
        json!({"op":"ack","event_ids":[e1],"target":"group:workers","generation":gen}),
    )
    .await;
}

#[tokio::test]
async fn older_settled_ack_with_bogus_generation_refuses() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    let mut holder = String::new();
    let mut ids = Vec::new();
    for body in ["older one", "older two"] {
        let e = publish(&st, body).await;
        let a = chat_items(&st, "sess-a").await;
        let b = chat_items(&st, "sess-b").await;
        let (h, items) = if a.iter().any(|i| i["event_id"] == e) {
            ("sess-a", a)
        } else {
            ("sess-b", b)
        };
        holder = h.to_string();
        let gen = items.iter().find(|i| i["event_id"] == e).unwrap()["generation"]
            .as_u64()
            .unwrap();
        dispatch(
            &st,
            h,
            "bus",
            json!({"op":"ack","event_ids":[e],"target":"group:workers","generation":gen}),
        )
        .await;
        ids.push(e);
    }
    // ids[0] is older than last_settled: even a replay must refuse a
    // generation that cannot be verified (999), settling nothing.
    let err = dispatch_err(
        &st,
        &holder,
        "bus",
        json!({"op":"ack","event_ids":[ids[0]],"target":"group:workers","generation":999}),
    )
    .await;
    assert!(
        err.to_lowercase().contains("stale"),
        "bogus older gen: {err}"
    );
}

#[tokio::test]
async fn ephemeral_recreated_at_live_tail_after_restart() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register_ephemeral(&st, "sess-a").await;
    register_ephemeral(&st, "sess-b").await;
    let e1 = publish(&st, "ephemeral backlog").await;
    drop(st);
    let st2 = test_state(home.path());
    // Direct inbox on the restarted state — NO attach/subscribe
    // first, so the persisted ephemeral subscription itself drives
    // recreation (at the live tail, not seq 0).
    let all = [
        chat_items(&st2, "sess-a").await,
        chat_items(&st2, "sess-b").await,
    ]
    .concat();
    assert!(
        !all.iter().any(|i| i["event_id"] == e1),
        "recreated ephemeral must not replay e1: {all:?}"
    );
    let e2 = publish(&st2, "ephemeral fresh").await;
    let all = [
        chat_items(&st2, "sess-a").await,
        chat_items(&st2, "sess-b").await,
    ]
    .concat();
    assert_eq!(all.iter().filter(|i| i["event_id"] == e2).count(), 1);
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

#[tokio::test]
async fn archived_gap_group_ack_surfaces_resync_required() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    let e1 = publish(&st, "archived gap first").await;
    let e2 = publish(&st, "archived gap second").await;
    // Settle e1, then claim e2 (generation persisted), so the group
    // checkpoint legitimately sits at e1 with e2 outstanding.
    for body_e in [&e1, &e2] {
        let mut holder = "";
        let mut gen = 0u64;
        for s in ["sess-a", "sess-b"] {
            let items = chat_items(&st, s).await;
            if let Some(i) = items.iter().find(|i| &i["event_id"] == body_e) {
                holder = s;
                gen = i["generation"].as_u64().unwrap();
            }
        }
        assert!(!holder.is_empty(), "{body_e} claimed");
        if body_e == &e1 {
            dispatch(
                &st,
                holder,
                "bus",
                json!({"op":"ack","event_ids":[e1],"target":"group:workers","generation":gen}),
            )
            .await;
        }
    }
    // Archive everything except the newest live event (e2): e1's
    // seq is now past retention.
    let room = brain_store::BrainName::parse("room").unwrap();
    let brain = st.brain(&room).await.unwrap();
    let mut caps = st.config.bus.caps();
    caps.live_max_events = 1;
    brain
        .partition
        .bus()
        .archive_sweep(chrono::Utc::now(), &caps)
        .unwrap();
    // Rewind the durable checkpoint to zero (a checkpoint earned
    // before retention moved): the owed e1 slot is archived, so a
    // later ack across it must resync, not AckGap forever.
    {
        let conn = rusqlite::Connection::open(home.path().join("registry.sqlite")).unwrap();
        conn.execute(
            "UPDATE group_state SET checkpoint_blob = ?1, last_settled_json = NULL WHERE name = 'workers'",
            rusqlite::params![brain_store::Cursor::new().encode()],
        )
        .unwrap();
    }
    drop(st);
    let st2 = test_state(home.path());
    // Re-claim e2 on the restarted state, then ack it: the trial
    // settlement hits the archived e1 gap.
    let mut holder = "";
    let mut gen2 = 0u64;
    for s in ["sess-a", "sess-b"] {
        // The first post-restart inbox surfaces the archive resync
        // once; the retry replays from the recovery point and claims.
        let mut items = Vec::new();
        for _ in 0..3 {
            match tools::dispatch(&st2, s, "bus", json!({"op":"inbox"})).await {
                Ok(page) => {
                    items = page["items"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|i| i["class"] == "chat")
                        .collect();
                    break;
                }
                Err(e) if e.to_string().to_lowercase().contains("resync") => continue,
                Err(e) => panic!("inbox refused: {e}"),
            }
        }
        if let Some(i) = items.iter().find(|i| i["event_id"] == e2) {
            holder = s;
            gen2 = i["generation"].as_u64().unwrap();
        }
    }
    assert!(!holder.is_empty(), "e2 re-claimed after restart");
    let err = dispatch_err(
        &st2,
        holder,
        "bus",
        json!({"op":"ack","event_ids":[e2],"target":"group:workers","generation":gen2}),
    )
    .await;
    assert!(
        err.to_lowercase().contains("resync") && err.to_lowercase().contains("archived"),
        "archived-gap ack must surface ResyncRequired naming the archived slot, got: {err}"
    );
    assert!(err.contains(&format!("room:events:{e1}")), "{err}");
    // The notice surfaced the slot: the same ack now settles.
    group_ack(&st2, holder, &e2, gen2)
        .await
        .unwrap_or_else(|e| panic!("surfaced gap must be crossable: {e}"));
    assert_eq!(group_position(&st2), seq_of(&st2, &e2).await);
}

// An owed event archived unsettled is named once by a refused ack; from
// then on the group checkpoint crosses it, across restarts.
#[tokio::test]
async fn group_crosses_a_surfaced_archived_gap_for_good() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    let e1 = publish(&st, "settled").await;
    let (holder, generation) = claim(&st, &e1).await;
    group_ack(&st, holder, &e1, generation).await.unwrap();
    let e2 = publish(&st, "archived unsettled").await;
    let e3 = publish(&st, "still live").await;
    archive_all_but(&st, 1).await;

    let (holder, generation) = claim(&st, &e3).await;
    let err = group_ack(&st, holder, &e3, generation).await.unwrap_err();
    assert!(
        err.contains("resync required") && err.contains(&format!("room:events:{e2}")),
        "the refusal names the archived event: {err}"
    );

    // What was surfaced is durable: the restarted daemon hands e3 out
    // again and its ack settles without a second notice.
    drop(st);
    let st = test_state(home.path());
    // Neither member's pull is refused over the crossed slot (a
    // refused pull panics here).
    chat_items(&st, "sess-a").await;
    chat_items(&st, "sess-b").await;
    let (holder, generation) = claim(&st, &e3).await;
    group_ack(&st, holder, &e3, generation)
        .await
        .unwrap_or_else(|e| panic!("surfaced gap must not refuse again: {e}"));
    assert_eq!(group_position(&st), seq_of(&st, &e3).await);
    let e4 = publish(&st, "after the gap").await;
    let (holder, generation) = claim(&st, &e4).await;
    group_ack(&st, holder, &e4, generation).await.unwrap();
    assert_eq!(group_position(&st), seq_of(&st, &e4).await);
}

// A gap larger than one notice is named in full before it is crossed.
#[tokio::test]
async fn group_gap_is_named_in_full_before_it_is_crossed() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    let mut archived = Vec::new();
    for n in 0..105 {
        archived.push(publish(&st, &format!("backlog {n}")).await);
    }
    let live = publish(&st, "live").await;
    archive_all_but(&st, 1).await;

    let (holder, generation) = claim(&st, &live).await;
    let mut notices = Vec::new();
    while let Err(e) = group_ack(&st, holder, &live, generation).await {
        assert!(e.contains("resync required"), "{e}");
        notices.push(e);
        assert!(notices.len() <= 2, "the gap must close: {notices:?}");
    }
    assert_eq!(notices.len(), 2);
    for (n, id) in archived.iter().enumerate() {
        let named = format!("room:events:{id}");
        assert_eq!(
            notices.iter().position(|text| text.contains(&named)),
            Some(usize::from(n >= 100)),
            "backlog {n} is named by exactly the notice that crosses it"
        );
    }
    assert_eq!(group_position(&st), seq_of(&st, &live).await);
}

#[tokio::test]
async fn tag_like_group_subscribe_withholds_settled_broadcast_replay() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    // Tag-filtered group: the filter names no brain.
    for s in ["sess-a", "sess-b"] {
        dispatch(
            &st,
            s,
            "attach",
            json!({"brains":["room"],"create":true,"agent":{"harness":"muse","subscriptions":[]}}),
        )
        .await;
        let sub_out = dispatch(
            &st,
            s,
            "bus",
            json!({"op":"subscribe","subscriptions":["group:taggers=urgent","room"]}),
        )
        .await;
        // A11 surfaced on the wire (additive field, per group).
        assert_eq!(
            sub_out["starts_at_live_tail"]["taggers"],
            json!(false),
            "durable group does not start at live tail: {sub_out}"
        );
    }
    let e_plain = {
        let out = dispatch(
            &st,
            "sess-pub",
            "bus",
            json!({"op":"publish","brain":"room","class":"chat","body":"plain untagged","tags":[]}),
        )
        .await;
        out["ref"]
            .as_str()
            .unwrap()
            .strip_prefix("room:events:")
            .unwrap()
            .to_string()
    };
    // Deliver e_plain to sess-a first (delivery evidence), then
    // settle only its broadcast copy.
    let a_items = chat_items(&st, "sess-a").await;
    assert!(a_items.iter().any(|i| i["event_id"] == e_plain));
    let owner_a = st.session_snapshot("sess-a").agent_id.clone().unwrap();
    dispatch(
        &st,
        "sess-a",
        "bus",
        json!({"op":"ack","event_ids":[e_plain.clone()],"target":format!("broadcast:{owner_a}")}),
    )
    .await;
    let e_tagged = {
        let out = dispatch(
            &st,
            "sess-pub",
            "bus",
            json!({"op":"publish","brain":"room","class":"chat","body":"tagged one","tags":["urgent"]}),
        )
        .await;
        out["ref"]
            .as_str()
            .unwrap()
            .strip_prefix("room:events:")
            .unwrap()
            .to_string()
    };
    // (Tagged event above: group-owed, claimed but deliberately unsettled.)
    let mut claimed = false;
    for s in ["sess-a", "sess-b"] {
        let items = chat_items(&st, s).await;
        claimed |= items
            .iter()
            .any(|i| i["event_id"] == e_tagged && i["settlement_target"] == "group:taggers");
    }
    assert!(claimed, "tagged event claimed by exactly one member");
    let subs = vec!["group:taggers=urgent".to_string(), "room".to_string()];
    let drain = |rx: braind::bus::BusEventReceiver| async move {
        let mut rx = rx;
        let mut seen = Vec::new();
        while let Ok(Some(f)) =
            tokio::time::timeout(std::time::Duration::from_millis(300), rx.recv()).await
        {
            let fr = f.unwrap();
            seen.push(format!("{}:{:?}", fr.event.event_id, fr.settlement_target));
        }
        seen
    };
    // At the stored cursor, group lowering drops the base to the
    // lagging group checkpoint: the unsettled tagged event delivers
    // as a group copy, while the already broadcast-settled plain
    // event must NOT replay again.
    let stored_cursor =
        braind::bus::OpaqueCursor(st.session_snapshot("sess-a").cursor_blob.clone().unwrap());
    let rx = EventSource::subscribe(&*st, "sess-a", &subs, Some(&stored_cursor))
        .await
        .unwrap();
    let seen = drain(rx).await;
    assert!(
        seen.iter()
            .any(|s| s.starts_with(&e_tagged) && s.contains("group:taggers")),
        "lowered base must deliver the unsettled group copy: {seen:?}"
    );
    assert!(
        !seen.iter().any(|s| s.starts_with(&e_plain)),
        "settled broadcast copy must not replay under group lowering: {seen:?}"
    );
    // An intentionally older cursor still replays the plain event.
    let older = braind::bus::OpaqueCursor(brain_store::Cursor::new().encode());
    let rx = EventSource::subscribe(&*st, "sess-a", &subs, Some(&older))
        .await
        .unwrap();
    let seen = drain(rx).await;
    assert!(
        seen.iter().any(|s| s.starts_with(&e_plain)),
        "intentionally older cursor must replay the plain event: {seen:?}"
    );
}

/// Run the assignment lease clock past every outstanding assignment.
fn lapse_assignments(state: &AppState) {
    // Longer than the daemon's assignment lease, shorter than its
    // membership lease.
    let later = chrono::Utc::now().timestamp() + 301;
    let mut groups = state.groups.lock().unwrap();
    assert!(!groups.as_mut().unwrap().expire(later).is_empty());
}

/// The generation of the group copy of `event` this member's pull
/// hands it, if any.
async fn handed(state: &AppState, session: &str, event: &str) -> Option<u64> {
    chat_items(state, session)
        .await
        .iter()
        .find(|i| i["event_id"] == event && i["settlement_target"] == "group:workers")
        .and_then(|i| i["generation"].as_u64())
}

fn other(session: &str) -> &'static str {
    if session == "sess-a" {
        "sess-b"
    } else {
        "sess-a"
    }
}

/// The group copies of `event` on a fresh stream subscription.
async fn streamed(state: &AppState, session: &str, event: &str) -> Vec<Option<u64>> {
    let subs = vec!["group:workers=room".to_string()];
    let mut rx = EventSource::subscribe(state, session, &subs, None)
        .await
        .unwrap();
    let mut generations = Vec::new();
    while let Some(frame) = rx.recv().await {
        let delivered = frame.unwrap().event;
        if delivered.event_id == event && delivered.settlement_target.is_some() {
            generations.push(delivered.generation);
        }
    }
    generations
}

// An assignee that does nothing for the length of its lease loses the
// event to the next live member, on the inbox, digest and stream, and
// keeps losing later events while the other keeps up.
#[tokio::test]
async fn lapsed_assignment_fails_over_to_the_other_member() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    let e1 = publish(&st, "handed out and ignored").await;
    let (idle, generation) = claim(&st, &e1).await;
    assert_eq!(generation, 1);
    let busy = other(idle);
    assert_eq!(handed(&st, busy, &e1).await, None, "the lease is live");

    lapse_assignments(&st);
    assert_eq!(
        handed(&st, idle, &e1).await,
        None,
        "the lapsed assignee is not offered the event first"
    );
    let shown = st.envelope_digest(idle).await.unwrap();
    assert!(shown.items().iter().all(|i| i.event_id != e1));
    let shown = st.envelope_digest(busy).await.unwrap();
    assert!(shown.items().iter().any(|i| i.event_id == e1));
    assert_eq!(streamed(&st, busy, &e1).await, [Some(2)]);
    assert_eq!(handed(&st, busy, &e1).await, Some(2));
    assert_eq!(
        handed(&st, idle, &e1).await,
        None,
        "the other member holds it"
    );
    assert!(streamed(&st, idle, &e1).await.is_empty());
    let err = group_ack(&st, idle, &e1, 1).await.unwrap_err();
    assert!(err.contains("stale"), "{err}");
    group_ack(&st, busy, &e1, 2).await.unwrap();

    let e2 = publish(&st, "next").await;
    assert_eq!(handed(&st, idle, &e2).await, None);
    assert_eq!(handed(&st, busy, &e2).await, Some(3));
}

// Ending the assignee's agent releases the event at once.
#[tokio::test]
async fn ending_the_assignee_releases_its_assignment() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    register(&st, "sess-b").await;
    let e1 = publish(&st, "assignee leaves").await;
    let (leaving, _) = claim(&st, &e1).await;
    let agent = st.session_snapshot(leaving).agent_id.clone().unwrap();
    assert!(st.end_agent(&agent).await.unwrap());
    assert_eq!(handed(&st, other(leaving), &e1).await, Some(2));
}

async fn publish_tagged(state: &AppState, brain: &str, body: &str, tag: &str) -> String {
    let out = dispatch(
        state,
        "sess-pub",
        "bus",
        json!({"op":"publish","brain":brain,"class":"chat","body":body,"tags":[tag]}),
    )
    .await;
    out["ref"]
        .as_str()
        .unwrap()
        .rsplit(':')
        .next()
        .unwrap()
        .to_string()
}

async fn ack_own_copy(state: &AppState, session: &str, event: &str) {
    let owner = state.session_snapshot(session).agent_id.unwrap();
    dispatch(
        state,
        session,
        "bus",
        json!({"op":"ack","event_ids":[event],"target":format!("broadcast:{owner}")}),
    )
    .await;
}

// A group filter is one namespace: `urgent` covers the brain of that
// name and events tagged `urgent` anywhere. The group copy of a tagged
// event stays owed after both personal cursors passed it, whether or
// not such a brain exists.
#[tokio::test]
async fn group_replay_reaches_tags_when_the_filter_also_names_a_brain() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    dispatch(
        &st,
        "sess-pub",
        "attach",
        json!({"brains":["urgent"],"create":true}),
    )
    .await;
    for s in ["sess-a", "sess-b"] {
        register(&st, s).await;
        dispatch(
            &st,
            s,
            "bus",
            json!({"op":"subscribe","subscriptions":["group:taggers=urgent","room"]}),
        )
        .await;
    }
    let tagged = publish_tagged(&st, "room", "tagged work", "urgent").await;
    let mut held = 0;
    for s in ["sess-a", "sess-b"] {
        let items = chat_items(&st, s).await;
        held += items
            .iter()
            .filter(|i| i["settlement_target"] == "group:taggers")
            .count();
        ack_own_copy(&st, s, &tagged).await;
    }
    assert_eq!(held, 1, "one member holds the group copy");

    // The assignment is volatile; the group checkpoint never passed it.
    drop(st);
    let st = test_state(home.path());
    let mut copies = Vec::new();
    for s in ["sess-a", "sess-b"] {
        copies.extend(
            chat_items(&st, s)
                .await
                .into_iter()
                .filter(|i| i["event_id"] == tagged.as_str()),
        );
    }
    assert_eq!(copies.len(), 1, "only the group copy is owed: {copies:?}");
    assert_eq!(copies[0]["settlement_target"], "group:taggers");
}

// The group replay base reaches into every source, but what the member
// already settled on its own cursor stays settled: no refusal over the
// archived part, and no redelivery after a resync for the group.
#[tokio::test]
async fn group_replay_leaves_settled_broadcast_history_alone() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let subs = vec!["group:workers=room".to_string(), "hall".to_string()];
    register(&st, "sess-a").await;
    dispatch(
        &st,
        "sess-a",
        "attach",
        json!({"brains":["hall"],"create":true,"agent":{"harness":"muse","subscriptions":[]}}),
    )
    .await;
    dispatch(
        &st,
        "sess-a",
        "bus",
        json!({"op":"subscribe","subscriptions":subs}),
    )
    .await;
    let h1 = publish_tagged(&st, "hall", "old note", "misc").await;
    let h2 = publish_tagged(&st, "hall", "newer note", "misc").await;
    assert_eq!(chat_items(&st, "sess-a").await.len(), 2);
    ack_own_copy(&st, "sess-a", &h1).await;
    ack_own_copy(&st, "sess-a", &h2).await;
    let hall = brain_store::BrainName::parse("hall").unwrap();
    let mut caps = st.config.bus.caps();
    caps.live_max_events = 1;
    st.brain(&hall)
        .await
        .unwrap()
        .partition
        .bus()
        .archive_sweep(chrono::Utc::now(), &caps)
        .unwrap();

    // The restarted daemon remembers no notice, and owes none.
    drop(st);
    let st = test_state(home.path());
    assert!(chat_items(&st, "sess-a").await.is_empty());

    // An archived group event still resyncs the stream; resuming from
    // the cursor it names replays nothing settled in the other brain.
    publish(&st, "archived group work").await;
    publish(&st, "live group work").await;
    archive_all_but(&st, 1).await;
    let stored =
        braind::bus::OpaqueCursor(st.session_snapshot("sess-a").cursor_blob.clone().unwrap());
    let Err(braind::bus::BusError::ResyncRequired { cursor, .. }) =
        EventSource::subscribe(&*st, "sess-a", &subs, Some(&stored)).await
    else {
        panic!("an archived group event resyncs the stream");
    };
    let mut rx = EventSource::subscribe(&*st, "sess-a", &subs, Some(&cursor))
        .await
        .unwrap();
    let mut seen = Vec::new();
    while let Some(frame) = rx.recv().await {
        seen.push(frame.unwrap().event.event_id);
    }
    assert!(!seen.is_empty(), "the live group work is delivered");
    assert!(!seen.contains(&h2), "settled history replayed: {seen:?}");
}

/// Group work past the page limit is counted without being assigned,
/// and work queued behind the current assignment is counted too.
#[tokio::test]
async fn inbox_counts_group_work_without_claiming_it() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a").await;
    dispatch(
        &st,
        "sess-pub",
        "attach",
        json!({"brains":["hall"],"create":true}),
    )
    .await;
    // "hall" sorts before "room", so its broadcast chat leads the page.
    dispatch(
        &st,
        "sess-a",
        "bus",
        json!({"op":"subscribe","subscriptions":["group:workers=room","hall"]}),
    )
    .await;
    dispatch(
        &st,
        "sess-pub",
        "bus",
        json!({"op":"publish","brain":"hall","class":"chat","body":"for everyone"}),
    )
    .await;
    for body in ["first", "second", "third"] {
        publish(&st, body).await;
    }
    let assignments_made = || {
        st.registry
            .group_state("workers")
            .unwrap()
            .map_or(0, |row| row.next_generation)
    };
    let before = assignments_made();

    let page = dispatch(&st, "sess-a", "bus", json!({"op":"inbox","limit":1})).await;
    assert_eq!(page["items"][0]["preview"], "for everyone", "{page}");
    assert_eq!(page["truncated"], true, "{page}");
    assert_eq!(page["remaining"], 3, "{page}");
    assert_eq!(assignments_made(), before, "nothing was assigned");

    // One group assignment at a time: the other two stay owed.
    let page = dispatch(&st, "sess-a", "bus", json!({"op":"inbox"})).await;
    assert_eq!(page["items"].as_array().unwrap().len(), 2, "{page}");
    assert_eq!(page["truncated"], true, "{page}");
    assert_eq!(page["remaining"], 2, "{page}");
    assert_eq!(assignments_made(), before + 1);
}
