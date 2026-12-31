//! M3 (plan/braind-next item 42): delegation UX over dockets —
//! `bus delegate` creates a SPACE docket item + a delegation-class
//! addressed event; `plan claim|release|propose|accept|reject` drive
//! it through `AppState::docket_transition` (D2); the delegator
//! waits on the exactly-one addressed completion. Exercised through
//! `tools::dispatch` with registered sessions (the wire surface the
//! MCP-HTTP and gRPC transports share).

use std::sync::Arc;

use braind::config::Config;
use braind::state::AppState;
use braind::tools;
use serde_json::{json, Value};

fn test_state(home: &std::path::Path) -> Arc<AppState> {
    test_state_with(home, |_| {})
}

fn test_state_with(home: &std::path::Path, tweak: impl FnOnce(&mut Config)) -> Arc<AppState> {
    let embedder = Arc::new(brain_embed::hash_embed::HashEmbedder::new(64));
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    config.bus.burst = 1_000_000;
    config.bus.rate_per_min = 1_000_000;
    tweak(&mut config);
    AppState::open(
        brain_store::BraindHome::new(home),
        config,
        embedder.clone(),
        embedder,
    )
    .unwrap()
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

/// Registered attach: returns the daemon-assigned agent_id.
async fn register(state: &AppState, session: &str, persona: Option<&str>, subs: &[&str]) -> String {
    let mut agent = json!({ "harness": "muse", "subscriptions": subs });
    if let Some(p) = persona {
        agent["persona"] = json!(p);
    }
    let out = dispatch(
        state,
        session,
        "attach",
        json!({ "brains": ["room"], "create": true, "agent": agent }),
    )
    .await;
    out["agent"]["agent_id"].as_str().unwrap().to_string()
}

fn items_of<'a>(page: &'a Value, class: &str) -> Vec<&'a Value> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["class"] == class)
        .collect()
}

async fn inbox(state: &AppState, session: &str) -> Value {
    dispatch(state, session, "bus", json!({ "op": "inbox" })).await
}

fn delegate_args(to_agent: &str, request_id: &str) -> Value {
    json!({
        "op": "delegate", "brain": "room", "to_agent_id": to_agent,
        "title": "investigate the flaky test",
        "description": "find why it flakes and propose a fix",
        "mode": "read", "request_id": request_id,
    })
}

/// (a) FULL WALK: A delegates -> B inbox (read-ack distinct from
/// cursor ack, both asserted) -> B claims epoch 1 -> C claim refuses
/// -> B checklist+propose with evidence -> gate A accepts -> A gets
/// exactly one ADDRESSED completion, B one via subscription; plan
/// get shows claim/proposal/checklist; delegate request_id retry
/// returns the same item+event (frozen data.request_id dedupe).
#[tokio::test]
async fn m3_full_delegate_claim_propose_accept_walk() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let (a, b, c) = ("sess-a", "sess-b", "sess-c");
    let agent_a = register(&st, a, Some("orchestrator"), &["room"]).await;
    let agent_b = register(&st, b, Some("implementer"), &["room"]).await;
    register(&st, c, Some("implementer"), &["room"]).await;

    // A delegates to B.
    let first = dispatch(&st, a, "bus", delegate_args(&agent_b, "m3-walk-1")).await;
    let item_id = first["item_id"].as_i64().unwrap();
    let event_id = first["event_id"].as_str().unwrap().to_string();
    assert_eq!(first["item_ref"], json!(format!("room:items:{item_id}")));
    assert_eq!(first["ref"], json!(format!("room:events:{event_id}")));
    assert_eq!(first["deduplicated"], false);
    assert_eq!(first["item"]["item_type"], "delegation");
    assert_eq!(first["item"]["status"], "open");

    // Retry with the same request_id returns the original item+event.
    let retry = dispatch(&st, a, "bus", delegate_args(&agent_b, "m3-walk-1")).await;
    assert_eq!(retry["item_id"], first["item_id"]);
    assert_eq!(retry["event_id"], first["event_id"]);
    assert_eq!(retry["deduplicated"], true);
    let listed = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "list", "item_type": "delegation" }),
    )
    .await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 1, "{listed}");

    // The stored delegation event is addressed to B and joins the item.
    let brain = st
        .brain(&brain_core::BrainName::parse("room").unwrap())
        .await
        .unwrap();
    let stored = brain.partition.bus().get(&event_id).unwrap().unwrap();
    assert_eq!(stored.class, brain_store::EventClass::Delegation);
    assert_eq!(stored.recipient_agent_id.as_deref(), Some(agent_b.as_str()));
    assert_eq!(stored.item_id, Some(item_id));
    assert_eq!(stored.agent_id.as_deref(), Some(agent_a.as_str()));
    // item_refs wire the item to its delegation event.
    let detail = brain.partition.ledger().get(item_id).unwrap();
    assert!(
        detail
            .refs
            .iter()
            .any(|r| r.r#ref == format!("room:events:{event_id}")),
        "refs: {:?}",
        detail.refs
    );
    assert!(
        detail.item.data.contains("\"request_id\":\"m3-walk-1\"")
            || detail.item.data.contains("m3-walk-1"),
        "data carries request_id: {}",
        detail.item.data
    );
    assert!(
        detail.item.data.contains(&agent_a),
        "data carries delegator_agent_id: {}",
        detail.item.data
    );

    // B's inbox: exactly one delegation, unread.
    let page = inbox(&st, b).await;
    let dels = items_of(&page, "delegation");
    assert_eq!(dels.len(), 1, "{page}");
    assert_eq!(dels[0]["event_id"], json!(event_id));
    assert_eq!(dels[0]["item_ref"], json!(format!("room:items:{item_id}")));
    assert_eq!(dels[0]["state"], "unread");
    assert_eq!(dels[0]["from"], json!(agent_a));

    // read_ack records read WITHOUT advancing the cursor.
    dispatch(
        &st,
        b,
        "bus",
        json!({ "op": "read_ack", "event_ids": [event_id] }),
    )
    .await;
    let page = inbox(&st, b).await;
    let dels = items_of(&page, "delegation");
    assert_eq!(dels.len(), 1, "read_ack must not advance: {page}");
    assert_eq!(dels[0]["state"], "read");

    // ack is the cursor advance: gone afterwards. The batch is the
    // whole handed-out page — the three M4 registration presence
    // deltas sit ahead of the delegation in seq order, and the
    // contiguous-cursor ack law settles the full run.
    let ack_ids: Vec<Value> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["event_id"].clone())
        .collect();
    assert!(
        ack_ids.contains(&json!(event_id)),
        "page hands out the delegation: {page}"
    );
    dispatch(&st, b, "bus", json!({ "op": "ack", "event_ids": ack_ids })).await;
    let page = inbox(&st, b).await;
    assert_eq!(items_of(&page, "delegation").len(), 0, "{page}");

    // B claims: epoch 1, claim stamp is B's session agent_id, the
    // delegation's mode/gate (in data) become the claim's.
    let claimed = dispatch(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "claim", "id": item_id, "lease_secs": 3600 }),
    )
    .await;
    assert_eq!(claimed["status"], "in_progress", "{claimed}");
    assert_eq!(claimed["claim_agent_id"], json!(agent_b));
    assert_eq!(claimed["claim_epoch"], 1);
    assert_eq!(claimed["mode"], "read");
    assert_eq!(
        claimed["gate_agent_id"],
        json!(agent_a),
        "gate defaults to the delegator: {claimed}"
    );

    // C's claim refuses while B holds it.
    let err = dispatch_err(
        &st,
        c,
        "plan",
        json!({ "brain": "room", "op": "claim", "id": item_id }),
    )
    .await;
    assert!(
        err.contains("illegal transition") || err.contains("in_progress"),
        "second claim: {err}"
    );

    // Legacy update still cannot set awaiting_review over the wire.
    let plain = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "add", "item_type": "task", "title": "plain" }),
    )
    .await;
    let err = dispatch_err(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "update", "id": plain["id"],
                "status": "awaiting_review" }),
    )
    .await;
    assert!(err.contains("awaiting_review"), "update refusal: {err}");

    // B proposes with a replace-all checklist + resolvable evidence.
    let proposed = dispatch(
        &st,
        b,
        "plan",
        json!({
            "brain": "room", "op": "propose", "id": item_id,
            "evidence": [format!("room:items:{item_id}")],
            "checklist": [{ "text": "reproduced the flake", "done": true },
                          { "text": "root cause written up", "done": true }],
        }),
    )
    .await;
    assert_eq!(proposed["status"], "awaiting_review", "{proposed}");
    assert_eq!(proposed["proposal_epoch"], 1);

    // plan get shows claim/proposal/checklist for a docket-touched item.
    let got = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "get", "id": item_id, "related": false }),
    )
    .await;
    assert_eq!(got["claim"]["agent_id"], json!(agent_b), "{got}");
    assert_eq!(got["claim"]["epoch"], 1);
    assert_eq!(got["claim"]["gate_agent_id"], json!(agent_a));
    assert_eq!(got["proposal"]["epoch"], 1, "{got}");
    let evidence = got["proposal"]["evidence"].as_array().unwrap();
    assert_eq!(evidence.len(), 1);
    assert!(
        evidence[0]
            .as_str()
            .unwrap()
            .ends_with(&format!("room:items:{item_id}")),
        "evidence: {evidence:?}"
    );
    let checklist = got["checklist"].as_array().unwrap();
    assert_eq!(checklist.len(), 2, "{got}");
    assert_eq!(checklist[0]["text"], "reproduced the flake");
    assert_eq!(checklist[0]["done"], true);

    // update cannot move OUT of awaiting_review either.
    let err = dispatch_err(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "update", "id": item_id, "status": "done" }),
    )
    .await;
    assert!(err.contains("awaiting_review"), "leave refusal: {err}");

    // Gate A accepts.
    let accepted = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "accept", "id": item_id }),
    )
    .await;
    assert_eq!(accepted["status"], "done", "{accepted}");

    // Exactly one completion event exists for the item, addressed
    // to the delegator A.
    let events = brain.partition.bus().after(0, 100).unwrap();
    let completions: Vec<_> = events
        .iter()
        .filter(|e| e.class == brain_store::EventClass::Completion && e.item_id == Some(item_id))
        .collect();
    assert_eq!(completions.len(), 1, "events: {events:?}");
    assert_eq!(
        completions[0].recipient_agent_id.as_deref(),
        Some(agent_a.as_str()),
        "completion is addressed to the delegator"
    );

    // A pulls exactly one addressed completion; B one via subscription.
    let page_a = inbox(&st, a).await;
    let comps_a: Vec<_> = items_of(&page_a, "completion")
        .into_iter()
        .filter(|i| i["item_ref"] == json!(format!("room:items:{item_id}")))
        .collect();
    assert_eq!(comps_a.len(), 1, "A inbox: {page_a}");
    let page_b = inbox(&st, b).await;
    let comps_b: Vec<_> = items_of(&page_b, "completion")
        .into_iter()
        .filter(|i| i["item_ref"] == json!(format!("room:items:{item_id}")))
        .collect();
    assert_eq!(comps_b.len(), 1, "B inbox: {page_b}");
    assert_eq!(comps_a[0]["event_id"], comps_b[0]["event_id"]);
}

/// (b) Stale walk: B's lease expires (lazy sweep at plan get), C
/// claims at the advanced epoch, and B's propose under its old
/// epoch refuses EpochStale. (The accept-side EpochStale revalidation
/// is D2's store test: the pure transition table never leaves a
/// mismatched proposal in awaiting_review.)
#[tokio::test]
async fn m3_stale_epoch_after_lease_expiry_refuses() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let (a, b, c) = ("sess-a", "sess-b", "sess-c");
    register(&st, a, None, &["room"]).await;
    let agent_b = register(&st, b, None, &["room"]).await;
    let agent_c = register(&st, c, None, &["room"]).await;

    let first = dispatch(&st, a, "bus", delegate_args(&agent_b, "m3-stale-1")).await;
    let item_id = first["item_id"].as_i64().unwrap();

    // B claims with an already-elapsing lease.
    let claimed = dispatch(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "claim", "id": item_id, "lease_secs": 0 }),
    )
    .await;
    assert_eq!(claimed["claim_epoch"], 1, "{claimed}");
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    // plan get runs the lazy expiry sweep first: released to open.
    let got = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "get", "id": item_id, "related": false }),
    )
    .await;
    assert_eq!(got["status"], "open", "sweep released it: {got}");
    assert_eq!(got["claim_agent_id"], Value::Null, "{got}");

    // C claims at the advanced epoch (expire +1, claim +1 per the
    // frozen D1 table: 1 -> 2 -> 3).
    let reclaimed = dispatch(
        &st,
        c,
        "plan",
        json!({ "brain": "room", "op": "claim", "id": item_id, "lease_secs": 3600 }),
    )
    .await;
    assert_eq!(reclaimed["claim_agent_id"], json!(agent_c), "{reclaimed}");
    assert_eq!(reclaimed["claim_epoch"], 3, "{reclaimed}");

    // B's propose bound to its stale epoch refuses EpochStale.
    let err = dispatch_err(
        &st,
        b,
        "plan",
        json!({
            "brain": "room", "op": "propose", "id": item_id, "expected_epoch": 1,
            "evidence": [format!("room:items:{item_id}")],
        }),
    )
    .await;
    assert!(err.contains("stale"), "B stale propose: {err}");
    assert!(err.contains("epoch"), "B stale propose: {err}");

    // The fresh holder completes normally.
    dispatch(
        &st,
        c,
        "plan",
        json!({
            "brain": "room", "op": "propose", "id": item_id, "expected_epoch": 3,
            "evidence": [format!("room:items:{item_id}")],
        }),
    )
    .await;
    let accepted = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "accept", "id": item_id }),
    )
    .await;
    assert_eq!(accepted["status"], "done");
}

/// (c) Crash between item and event: an open delegation item with a
/// data.request_id and NO event is surfaced by plan list, and the
/// request_id retry completes the event append — same item, the
/// derived event, exactly one delegation event afterward.
#[tokio::test]
async fn m3_crash_between_item_and_event_retry_completes_it() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let (a, b) = ("sess-a", "sess-b");
    let agent_a = register(&st, a, None, &["room"]).await;
    let agent_b = register(&st, b, None, &["room"]).await;

    // Simulate the crash: the item landed (as delegate writes it),
    // the event append never happened.
    let brain = st
        .brain(&brain_core::BrainName::parse("room").unwrap())
        .await
        .unwrap();
    let data = json!({
        "request_id": "m3-crash-1",
        "delegator_agent_id": agent_a,
        "to_agent_id": agent_b,
        "mode": "read",
    })
    .to_string();
    let orphaned = brain
        .partition
        .ledger()
        .add(
            &brain_store::NewItem {
                item_type: "delegation".into(),
                title: "crashed delegation".into(),
                description: "event never landed".into(),
                data: Some(data),
                ..Default::default()
            },
            "test-crash",
        )
        .unwrap();
    let events = brain.partition.bus().after(0, 100).unwrap();
    assert!(
        events
            .iter()
            .all(|e| e.class != brain_store::EventClass::Delegation),
        "no delegation event yet"
    );
    // plan list surfaces the orphan.
    let listed = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "list", "item_type": "delegation" }),
    )
    .await;
    assert!(
        listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == json!(orphaned.id)),
        "{listed}"
    );

    // The retry completes the event append on the SAME item.
    let retry = dispatch(
        &st,
        a,
        "bus",
        json!({
            "op": "delegate", "brain": "room", "to_agent_id": agent_b,
            "title": "crashed delegation", "description": "event never landed",
            "mode": "read", "request_id": "m3-crash-1",
        }),
    )
    .await;
    assert_eq!(retry["item_id"], json!(orphaned.id), "{retry}");
    assert_eq!(retry["deduplicated"], true);
    let event_id = retry["event_id"].as_str().unwrap();
    let stored = brain.partition.bus().get(event_id).unwrap().unwrap();
    assert_eq!(stored.class, brain_store::EventClass::Delegation);
    assert_eq!(stored.item_id, Some(orphaned.id));
    let events = brain.partition.bus().after(0, 100).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e.class == brain_store::EventClass::Delegation)
            .count(),
        1,
        "exactly one delegation event after the heal"
    );
    // And B can pull it.
    let page = inbox(&st, b).await;
    assert_eq!(items_of(&page, "delegation").len(), 1, "{page}");
}

/// (d) Hop chain at max_hops: creation allowed, claim refuses
/// HopLimit, the chain (hop_count + from_item) is visible in get.
#[tokio::test]
async fn m3_hop_chain_at_max_refuses_claim() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state_with(home.path(), |cfg| cfg.bus.max_hops = 2);
    let (a, b) = ("sess-a", "sess-b");
    register(&st, a, None, &["room"]).await;
    let agent_b = register(&st, b, None, &["room"]).await;

    let hop_args = |n: i64, from: Option<i64>| {
        let mut args = json!({
            "op": "delegate", "brain": "room", "to_agent_id": agent_b,
            "title": format!("hop {n}"), "description": "chain", "mode": "read",
            "request_id": format!("m3-hop-{n}"),
        });
        if let Some(f) = from {
            args["from_item"] = json!(f);
        }
        args
    };
    let d0 = dispatch(&st, a, "bus", hop_args(0, None)).await;
    assert_eq!(
        d0["item"]["hop_count"],
        Value::Null,
        "hop 0 stays default: {d0}"
    );
    let d1 = dispatch(
        &st,
        a,
        "bus",
        hop_args(1, Some(d0["item_id"].as_i64().unwrap())),
    )
    .await;
    assert_eq!(d1["hop_count"], 1, "{d1}");
    let d2 = dispatch(
        &st,
        a,
        "bus",
        hop_args(2, Some(d1["item_id"].as_i64().unwrap())),
    )
    .await;
    assert_eq!(d2["hop_count"], 2, "creation at max is allowed: {d2}");
    let at_max = d2["item_id"].as_i64().unwrap();

    let err = dispatch_err(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "claim", "id": at_max }),
    )
    .await;
    assert!(err.contains("hop limit"), "claim at max_hops: {err}");

    // Chain visible in get: hop_count + data.from_item.
    let got = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "get", "id": at_max, "related": false }),
    )
    .await;
    assert_eq!(got["hop_count"], 2, "{got}");
    assert_eq!(
        got["data"]["from_item"], d1["item_id"],
        "chain link in data: {got}"
    );

    // A missing from_item refuses rather than guessing hop 0.
    let err = dispatch_err(
        &st,
        a,
        "bus",
        json!({
            "op": "delegate", "brain": "room", "title": "x", "mode": "read",
            "from_item": 9999,
        }),
    )
    .await;
    assert!(!err.is_empty(), "missing from_item refuses");
}

/// Persona (unaddressed) delegation: to_persona rides as a
/// `persona/<slug>` tag, claimable by any subscriber of that tag;
/// bundle targets and both-addressed delegations refuse; an
/// unregistered session cannot claim.
#[tokio::test]
async fn m3_persona_delegation_and_refusals() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let a = "sess-a";
    register(&st, a, Some("orchestrator"), &["room"]).await;
    // D subscribes ONLY to the persona tag namespace.
    let d = "sess-d";
    let agent_d = register(&st, d, Some("implementer"), &["persona/"]).await;

    let out = dispatch(
        &st,
        a,
        "bus",
        json!({
            "op": "delegate", "brain": "room", "to_persona": "implementer",
            "title": "persona-routed work", "description": "any implementer",
            "mode": "read", "request_id": "m3-persona-1",
        }),
    )
    .await;
    let item_id = out["item_id"].as_i64().unwrap();
    let brain = st
        .brain(&brain_core::BrainName::parse("room").unwrap())
        .await
        .unwrap();
    let stored = brain
        .partition
        .bus()
        .get(out["event_id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(stored.recipient_agent_id, None, "unaddressed");
    assert!(
        stored.tags.iter().any(|t| t == "persona/implementer"),
        "tags: {:?}",
        stored.tags
    );

    // D sees it through the persona subscription and can claim it.
    let page = inbox(&st, d).await;
    assert_eq!(items_of(&page, "delegation").len(), 1, "{page}");
    let claimed = dispatch(
        &st,
        d,
        "plan",
        json!({ "brain": "room", "op": "claim", "id": item_id }),
    )
    .await;
    assert_eq!(claimed["claim_agent_id"], json!(agent_d));

    // Both addresses at once refuse.
    let err = dispatch_err(
        &st,
        a,
        "bus",
        json!({
            "op": "delegate", "brain": "room", "to_agent_id": agent_d,
            "to_persona": "implementer", "title": "both", "mode": "read",
        }),
    )
    .await;
    assert!(err.contains("to_"), "both-addressed: {err}");

    // Direct publish of the delegation class still refuses (the
    // delegate op is the only creation path).
    let err = dispatch_err(
        &st,
        a,
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "delegation", "body": "x" }),
    )
    .await;
    assert!(err.contains("delegate"), "publish delegation: {err}");

    // Bundle target refuses delegate (space-owned).
    st.create_brain_with_kind(
        &brain_core::BrainName::parse("plan/space").unwrap(),
        "space",
        &brain_store::partition::PartitionKind::Space,
    )
    .await
    .unwrap();
    st.create_brain_with_kind(
        &brain_core::BrainName::parse("plan/run").unwrap(),
        "bundle",
        &brain_store::partition::PartitionKind::Bundle {
            space: brain_core::BrainName::parse("plan/space").unwrap(),
        },
    )
    .await
    .unwrap();
    let err = dispatch_err(
        &st,
        a,
        "bus",
        json!({
            "op": "delegate", "brain": "plan/run", "title": "x", "mode": "read",
        }),
    )
    .await;
    assert!(err.contains("bundle"), "bundle delegate: {err}");

    // Unregistered session claim refuses, naming registration.
    let legacy = "sess-legacy";
    dispatch(&st, legacy, "attach", json!({ "brains": ["room"] })).await;
    let plain = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "add", "item_type": "task", "title": "claimable" }),
    )
    .await;
    let err = dispatch_err(
        &st,
        legacy,
        "plan",
        json!({ "brain": "room", "op": "claim", "id": plain["id"] }),
    )
    .await;
    assert!(
        err.contains("register via attach agent first"),
        "unregistered claim: {err}"
    );
}

/// Release/reject + claim context on a plain item, and the G1
/// promise: an item the docket never touched serializes with NO
/// docket keys (legacy get bytes unchanged in shape).
#[tokio::test]
async fn m3_release_reject_and_legacy_get_shape() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let (a, b) = ("sess-a", "sess-b");
    register(&st, a, None, &["room"]).await;
    register(&st, b, None, &["room"]).await;

    let task = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "add", "item_type": "task", "title": "plain docket" }),
    )
    .await;
    let id = task["id"].as_i64().unwrap();

    // Legacy shape BEFORE any docket touch: exactly the pre-M3 keys.
    let got = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "get", "id": id, "related": false }),
    )
    .await;
    let keys: Vec<&str> = got
        .as_object()
        .unwrap()
        .keys()
        .map(|k| k.as_str())
        .collect();
    assert_eq!(
        keys,
        [
            // serde_json::Value object order (the order the wire has
            // always emitted through to_value): exactly the pre-M3
            // key set, no docket keys.
            "created_at",
            "data",
            "description",
            "events",
            "id",
            "item_type",
            "priority",
            "refs",
            "requires",
            "status",
            "title",
            "updated_at",
        ],
        "legacy get keys unchanged: {got}"
    );

    // Edit claim requires a worktree (D2 guard over the wire).
    let err = dispatch_err(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "claim", "id": id, "mode": "edit" }),
    )
    .await;
    assert!(err.contains("worktree"), "edit needs worktree: {err}");

    let claimed = dispatch(
        &st,
        b,
        "plan",
        json!({
            "brain": "room", "op": "claim", "id": id, "mode": "edit",
            "worktree": "wt-one", "gate_agent_id": "gate-x",
        }),
    )
    .await;
    assert_eq!(claimed["mode"], "edit");
    assert_eq!(claimed["worktree"], "wt-one");
    assert_eq!(claimed["gate_agent_id"], "gate-x");

    // Release -> open, claim stamp cleared, epoch kept.
    let released = dispatch(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "release", "id": id }),
    )
    .await;
    assert_eq!(released["status"], "open", "{released}");
    assert_eq!(released["claim_agent_id"], Value::Null);
    assert_eq!(released["claim_epoch"], 1);

    // Claim again (epoch 2), propose, reject -> in_progress with the
    // proposal cleared, then propose + accept completes.
    dispatch(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "claim", "id": id, "mode": "read" }),
    )
    .await;
    dispatch(
        &st,
        b,
        "plan",
        json!({
            "brain": "room", "op": "propose", "id": id,
            "evidence": [format!("room:items:{id}")],
            "checklist": [{ "text": "v1", "done": true }],
        }),
    )
    .await;
    let rejected = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "reject", "id": id }),
    )
    .await;
    assert_eq!(rejected["status"], "in_progress", "{rejected}");
    assert_eq!(rejected["proposal_epoch"], Value::Null);

    // Checklist is replace-all: a shorter list replaces, not merges.
    dispatch(
        &st,
        b,
        "plan",
        json!({
            "brain": "room", "op": "propose", "id": id,
            "evidence": [format!("room:items:{id}")],
            "checklist": [{ "text": "v2 only", "done": true }],
        }),
    )
    .await;
    let got = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "get", "id": id, "related": false }),
    )
    .await;
    assert_eq!(got["proposal"]["epoch"], 2, "{got}");
    let checklist = got["checklist"].as_array().unwrap();
    assert_eq!(checklist.len(), 1, "replace-all: {got}");
    assert_eq!(checklist[0]["text"], "v2 only");

    let accepted = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "accept", "id": id }),
    )
    .await;
    assert_eq!(accepted["status"], "done");

    // Unknown docket op spelling refuses with the closed list.
    let err = dispatch_err(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "frobnicate", "id": id }),
    )
    .await;
    assert!(err.contains("claim"), "closed op list: {err}");
}

// ── plan/braind-next item 64 (review codex-20261204-060313-de0a, bus) ──

fn plan_get_args(id: i64) -> Value {
    json!({ "brain": "room", "op": "get", "id": id, "related": false })
}

/// F4: a stale propose that carries a replacement checklist refuses
/// WITHOUT touching the current holder's checklist.
#[tokio::test]
async fn i64_stale_propose_with_checklist_keeps_holder_checklist() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let (a, b, c) = ("sess-a", "sess-b", "sess-c");
    register(&st, a, None, &["room"]).await;
    let agent_b = register(&st, b, None, &["room"]).await;
    register(&st, c, None, &["room"]).await;
    let first = dispatch(&st, a, "bus", delegate_args(&agent_b, "i64-f4")).await;
    let id = first["item_id"].as_i64().unwrap();

    // B claims with an elapsing lease; the sweep releases it; C
    // claims (epoch 3) with its own initial checklist.
    dispatch(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "claim", "id": id, "lease_secs": 0 }),
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    dispatch(&st, a, "plan", plan_get_args(id)).await;
    dispatch(
        &st,
        c,
        "plan",
        json!({ "brain": "room", "op": "claim", "id": id, "lease_secs": 3600,
                "checklist": [{ "text": "c-one", "done": false },
                              { "text": "c-two", "done": true }] }),
    )
    .await;

    let err = dispatch_err(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "propose", "id": id, "expected_epoch": 1,
                "evidence": [format!("room:items:{id}")],
                "checklist": [{ "text": "stale overwrite", "done": true }] }),
    )
    .await;
    assert!(err.contains("stale"), "{err}");
    let got = dispatch(&st, a, "plan", plan_get_args(id)).await;
    let texts: Vec<&str> = got["checklist"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["text"].as_str().unwrap())
        .collect();
    assert_eq!(
        texts,
        ["c-one", "c-two"],
        "holder's checklist intact: {got}"
    );
    assert_eq!(got["status"], "in_progress", "{got}");
}

/// F5: a plain `plan update` cannot finish (or otherwise move) a
/// claimed delegation — here one with an open blocker — and the
/// refusal names the docket ops; ordinary items keep legacy update.
#[tokio::test]
async fn i64_plain_update_cannot_complete_claimed_delegation() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let (a, b) = ("sess-a", "sess-b");
    register(&st, a, None, &["room"]).await;
    let agent_b = register(&st, b, None, &["room"]).await;
    let first = dispatch(&st, a, "bus", delegate_args(&agent_b, "i64-f5")).await;
    let id = first["item_id"].as_i64().unwrap();
    dispatch(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "claim", "id": id, "lease_secs": 3600 }),
    )
    .await;
    dispatch(
        &st,
        b,
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "blocker",
                "body": "need creds", "item_id": id }),
    )
    .await;

    let err = dispatch_err(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "update", "id": id, "status": "done" }),
    )
    .await;
    assert!(
        err.contains("propose") && err.contains("accept"),
        "the refusal names the docket ops: {err}"
    );
    let got = dispatch(&st, a, "plan", plan_get_args(id)).await;
    assert_eq!(got["status"], "in_progress", "{got}");
    let brain = st
        .brain(&brain_core::BrainName::parse("room").unwrap())
        .await
        .unwrap();
    assert!(
        brain
            .partition
            .bus()
            .after(0, 1000)
            .unwrap()
            .iter()
            .all(|e| e.class != brain_store::EventClass::Completion),
        "no completion was emitted"
    );

    // Non-status updates of a managed item stay legal.
    dispatch(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "update", "id": id, "note": "n", "priority": 3 }),
    )
    .await;
    // An ordinary (never-claimed) item keeps legacy status update.
    let plain = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "add", "item_type": "task", "title": "plain" }),
    )
    .await;
    let done = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "update", "id": plain["id"], "status": "done" }),
    )
    .await;
    assert_eq!(done["status"], "done");
    // A released delegation is no longer held: legacy update applies.
    dispatch(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "release", "id": id }),
    )
    .await;
    let dropped = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "update", "id": id, "status": "dropped" }),
    )
    .await;
    assert_eq!(dropped["status"], "dropped");
}

/// F7: a delegation whose recipient cannot be established (its data
/// does not decode) refuses accept — no downgraded, unaddressed
/// completion commits, and the proposal stays frozen for the gate.
#[tokio::test]
async fn i64_accept_with_undecodable_delegation_data_refuses() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let (a, b) = ("sess-a", "sess-b");
    register(&st, a, None, &["room"]).await;
    let agent_b = register(&st, b, None, &["room"]).await;
    let first = dispatch(&st, a, "bus", delegate_args(&agent_b, "i64-f7")).await;
    let id = first["item_id"].as_i64().unwrap();
    dispatch(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "claim", "id": id, "lease_secs": 3600 }),
    )
    .await;
    dispatch(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "propose", "id": id,
                "evidence": [format!("room:items:{id}")] }),
    )
    .await;
    let brain = st
        .brain(&brain_core::BrainName::parse("room").unwrap())
        .await
        .unwrap();
    brain
        .partition
        .ledger()
        .update(
            id,
            &brain_store::ledger::ItemUpdate {
                data: Some("not json {".into()),
                actor: "test-corrupt".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let err = dispatch_err(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "accept", "id": id }),
    )
    .await;
    assert!(
        err.contains("delegat"),
        "names the undecodable recipient: {err}"
    );
    let got = dispatch(&st, a, "plan", plan_get_args(id)).await;
    assert_eq!(got["status"], "awaiting_review", "{got}");
    assert!(
        brain
            .partition
            .bus()
            .after(0, 1000)
            .unwrap()
            .iter()
            .all(|e| e.class != brain_store::EventClass::Completion),
        "no downgraded completion committed"
    );
}

/// An unregistered session creates `room` (no agent identity: the
/// delegations below address plain agent-id strings).
async fn make_room(state: &AppState) {
    dispatch(
        state,
        "sess-room",
        "attach",
        json!({ "brains": ["room"], "create": true }),
    )
    .await;
}

/// F9: a rate-refused UNKEYED delegation leaves no orphan item, and
/// the retry (capacity restored) produces exactly one item + event.
#[tokio::test]
async fn i64_rate_refused_delegation_leaves_no_orphan() {
    let home = tempfile::tempdir().unwrap();
    {
        let st = test_state(home.path());
        make_room(&st).await;
    }
    let args = json!({ "op": "delegate", "brain": "room", "to_agent_id": "agent-b",
                       "title": "unkeyed work", "description": "d", "mode": "read" });
    let list = json!({ "brain": "room", "op": "list", "item_type": "delegation" });
    {
        let st = test_state_with(home.path(), |cfg| {
            cfg.bus.burst = 0;
            cfg.bus.rate_per_min = 0;
        });
        let err = dispatch_err(&st, "sess-a", "bus", args.clone()).await;
        assert!(
            err.to_lowercase().contains("rate"),
            "capacity refusal: {err}"
        );
        let listed = dispatch(&st, "sess-a", "plan", list.clone()).await;
        assert!(
            listed["items"].as_array().unwrap().is_empty(),
            "no orphan item after a refused unkeyed delegation: {listed}"
        );
    }
    let st = test_state(home.path());
    dispatch(&st, "sess-a", "bus", args).await;
    let listed = dispatch(&st, "sess-a", "plan", list).await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 1, "{listed}");
}

/// F9: a KEYED delegation refused at capacity keeps its item for
/// request_id recovery, and the recovered event keeps the explicit
/// tag routing of the original call (the retry names no tags).
#[tokio::test]
async fn i64_recovered_delegation_keeps_explicit_tags() {
    let home = tempfile::tempdir().unwrap();
    {
        let st = test_state(home.path());
        make_room(&st).await;
    }
    {
        let st = test_state_with(home.path(), |cfg| {
            cfg.bus.burst = 0;
            cfg.bus.rate_per_min = 0;
        });
        dispatch_err(
            &st,
            "sess-a",
            "bus",
            json!({ "op": "delegate", "brain": "room", "to_persona": "implementer",
                    "tags": ["topic/x"], "title": "tagged work", "description": "d",
                    "mode": "read", "request_id": "i64-f9-tags" }),
        )
        .await;
    }
    let st = test_state(home.path());
    let retry = dispatch(
        &st,
        "sess-a",
        "bus",
        json!({ "op": "delegate", "brain": "room", "to_persona": "implementer",
                "title": "tagged work", "description": "d",
                "mode": "read", "request_id": "i64-f9-tags" }),
    )
    .await;
    assert_eq!(retry["deduplicated"], true, "{retry}");
    let brain = st
        .brain(&brain_core::BrainName::parse("room").unwrap())
        .await
        .unwrap();
    let stored = brain
        .partition
        .bus()
        .get(retry["event_id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert!(
        stored.tags.iter().any(|t| t == "topic/x"),
        "explicit tag survives recovery: {:?}",
        stored.tags
    );
    assert!(
        stored.tags.iter().any(|t| t.contains("implementer")),
        "persona tag survives recovery: {:?}",
        stored.tags
    );
}

/// F11: `plan list` (and its ready frontier) releases an expired
/// claim on an already-open brain with NO get/claim touching it.
#[tokio::test]
async fn i64_list_ready_sweeps_expired_claims() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let (a, b) = ("sess-a", "sess-b");
    register(&st, a, None, &["room"]).await;
    let agent_b = register(&st, b, None, &["room"]).await;
    let first = dispatch(&st, a, "bus", delegate_args(&agent_b, "i64-f11")).await;
    let id = first["item_id"].as_i64().unwrap();
    dispatch(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "claim", "id": id, "lease_secs": 0 }),
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let ready = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "list", "ready": true }),
    )
    .await;
    let ids: Vec<i64> = ready["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_i64().unwrap())
        .collect();
    assert!(
        ids.contains(&id),
        "expired claim is back on the frontier: {ready}"
    );
}

// ── plan/braind-next item 72 (re-reviews de0a F3 / 472f F2) ──

async fn plan_status(st: &AppState, session: &str, id: i64, status: &str) -> Result<Value, String> {
    tools::dispatch(
        st,
        session,
        "plan",
        json!({ "brain": "room", "op": "update", "id": id, "status": status }),
    )
    .await
    .map_err(|e| e.to_string())
}

/// A delegation claimed by sess-b (the holder); sess-a is the
/// delegator/gate and sess-c a bystander. Returns the item id.
async fn held_delegation(st: &AppState, lease_secs: u64, request_id: &str) -> i64 {
    register(st, "sess-a", None, &["room"]).await;
    let agent_b = register(st, "sess-b", None, &["room"]).await;
    register(st, "sess-c", None, &["room"]).await;
    let first = dispatch(st, "sess-a", "bus", delegate_args(&agent_b, request_id)).await;
    let id = first["item_id"].as_i64().unwrap();
    dispatch(
        st,
        "sess-b",
        "plan",
        json!({ "brain": "room", "op": "claim", "id": id, "lease_secs": lease_secs }),
    )
    .await;
    id
}

/// F16: the claim HOLDER pauses (in_progress -> blocked) and resumes
/// (blocked -> in_progress) over the wire; the claim (agent, epoch,
/// lease) survives both moves, and the holder can still finish with
/// propose.
#[tokio::test]
async fn i72_holder_pauses_and_resumes_a_held_claim() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let id = held_delegation(&st, 3600, "i72-pause").await;
    let (a, b) = ("sess-a", "sess-b");
    let before = dispatch(&st, a, "plan", plan_get_args(id)).await;

    let paused = plan_status(&st, b, id, "blocked").await.unwrap();
    assert_eq!(paused["status"], "blocked", "{paused}");
    let got = dispatch(&st, a, "plan", plan_get_args(id)).await;
    assert_eq!(
        got["claim"], before["claim"],
        "pause keeps the claim: {got}"
    );

    let resumed = plan_status(&st, b, id, "in_progress").await.unwrap();
    assert_eq!(resumed["status"], "in_progress", "{resumed}");
    let got = dispatch(&st, a, "plan", plan_get_args(id)).await;
    assert_eq!(
        got["claim"], before["claim"],
        "resume keeps the claim: {got}"
    );

    // Completion still goes through propose/accept.
    dispatch(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "propose", "id": id }),
    )
    .await;
    let got = dispatch(&st, a, "plan", plan_get_args(id)).await;
    assert_eq!(got["status"], "awaiting_review", "{got}");
}

/// F16: only the holder may pause/resume, and nothing but the
/// in_progress <-> blocked pair is open to it (item 64's guarantee).
#[tokio::test]
async fn i72_non_holder_and_other_moves_stay_refused() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let id = held_delegation(&st, 3600, "i72-refuse").await;
    let (a, b, c) = ("sess-a", "sess-b", "sess-c");

    // A non-holder (bystander or the delegator itself) cannot pause.
    for who in [c, a] {
        let err = plan_status(&st, who, id, "blocked").await.unwrap_err();
        assert!(err.contains("held by a docket claim"), "{who}: {err}");
    }
    // The holder cannot complete, drop, or reopen in place.
    for target in ["done", "dropped", "open"] {
        let err = plan_status(&st, b, id, target).await.unwrap_err();
        assert!(
            err.contains("propose") && err.contains("accept"),
            "{target}: {err}"
        );
    }
    // Paused: still only the holder may resume, and only to in_progress.
    plan_status(&st, b, id, "blocked").await.unwrap();
    for who in [c, a] {
        let err = plan_status(&st, who, id, "in_progress").await.unwrap_err();
        assert!(err.contains("held by a docket claim"), "{who}: {err}");
    }
    for target in ["done", "dropped", "open"] {
        let err = plan_status(&st, b, id, target).await.unwrap_err();
        assert!(
            err.contains("propose") && err.contains("accept"),
            "paused {target}: {err}"
        );
    }
    let got = dispatch(&st, a, "plan", plan_get_args(id)).await;
    assert_eq!(got["status"], "blocked", "{got}");
}

/// F16: a blocked claim whose lease has lapsed is frozen by expiry
/// (never swept) — recovery must not need the dead holder. Any
/// caller may move it; leaving blocked voids the stale claim so its
/// holder's late propose cannot bind and a new agent can claim.
#[tokio::test]
async fn i72_lapsed_blocked_claim_is_recoverable() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let id = held_delegation(&st, 0, "i72-lapsed").await;
    let (a, b, c) = ("sess-a", "sess-b", "sess-c");
    plan_status(&st, b, id, "blocked").await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    // Expiry leaves the blocked row frozen.
    let got = dispatch(&st, a, "plan", plan_get_args(id)).await;
    assert_eq!(got["status"], "blocked", "{got}");
    let stale_epoch = got["claim"]["epoch"].as_i64().unwrap();

    let reopened = plan_status(&st, a, id, "open").await.unwrap();
    assert_eq!(reopened["status"], "open", "{reopened}");
    let got = dispatch(&st, a, "plan", plan_get_args(id)).await;
    assert!(
        got["claim"]["agent_id"].is_null(),
        "the lapsed claim is voided: {got}"
    );
    assert!(
        got["claim"]["epoch"].as_i64().unwrap() > stale_epoch,
        "epoch advances so the dead holder cannot propose: {got}"
    );
    // The bystander can now take the work over.
    dispatch(
        &st,
        c,
        "plan",
        json!({ "brain": "room", "op": "claim", "id": id, "lease_secs": 3600 }),
    )
    .await;
    let got = dispatch(&st, a, "plan", plan_get_args(id)).await;
    assert_eq!(got["status"], "in_progress", "{got}");
}

/// Codex P2 on e6613f6: recovering a lapsed blocked claim returns the
/// item to the frontier only. `done` and `dropped` over the wire stay
/// behind propose/accept; the refused attempts change nothing, and
/// `in_progress` recovers to `open`.
#[tokio::test]
async fn i72_lapsed_blocked_claim_refuses_done_and_dropped_over_the_wire() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let id = held_delegation(&st, 0, "i72-lapsed-complete").await;
    let (a, b) = ("sess-a", "sess-b");
    plan_status(&st, b, id, "blocked").await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let before = dispatch(&st, a, "plan", plan_get_args(id)).await;
    assert_eq!(before["status"], "blocked", "{before}");

    for who in [a, b, "sess-c"] {
        for target in ["done", "dropped"] {
            let err = plan_status(&st, who, id, target).await.unwrap_err();
            assert!(
                err.contains("propose") && err.contains("accept"),
                "{who} {target}: {err}"
            );
        }
    }
    let got = dispatch(&st, a, "plan", plan_get_args(id)).await;
    assert_eq!(got["status"], "blocked", "{got}");
    assert_eq!(got["claim"], before["claim"], "claim untouched: {got}");

    // The one way out is back to the frontier.
    let recovered = plan_status(&st, a, id, "in_progress").await.unwrap();
    assert_eq!(recovered["status"], "open", "{recovered}");
}

/// Codex P2 on 0b1d75f: the FORMER holder's pause/resume right ends
/// with its lease. A blocked claim whose lease lapsed (nothing swept
/// it) cannot be resumed under the stale claim and epoch: the
/// holder's resume takes the recovery path (claim voided, epoch
/// advanced, work back on the frontier), a late propose under the
/// old epoch refuses, and the holder re-claims to continue.
#[tokio::test]
async fn i72_former_holder_cannot_resume_a_lapsed_blocked_claim() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let id = held_delegation(&st, 0, "i72-former-holder").await;
    let b = "sess-b";
    let stale_epoch = 1;
    plan_status(&st, b, id, "blocked").await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    // No get/list ran: nothing has swept. The holder resumes.
    let resumed = plan_status(&st, b, id, "in_progress").await.unwrap();
    assert_eq!(
        resumed["status"], "open",
        "recovery, not a resume: {resumed}"
    );
    assert!(
        resumed.get("claim_agent_id").is_none_or(Value::is_null),
        "claim voided: {resumed}"
    );
    assert!(
        resumed["claim_epoch"].as_i64().unwrap() > stale_epoch,
        "epoch advanced: {resumed}"
    );

    // A propose under the old epoch refuses.
    let err = tools::dispatch(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "propose", "id": id, "expected_epoch": stale_epoch }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(!err.is_empty());
    let got = dispatch(&st, "sess-a", "plan", plan_get_args(id)).await;
    assert_eq!(got["status"], "open", "{got}");

    // The holder re-claims at a newer epoch and continues.
    dispatch(
        &st,
        b,
        "plan",
        json!({ "brain": "room", "op": "claim", "id": id, "lease_secs": 3600 }),
    )
    .await;
    let got = dispatch(&st, "sess-a", "plan", plan_get_args(id)).await;
    assert_eq!(got["status"], "in_progress", "{got}");
    assert!(
        got["claim"]["epoch"].as_i64().unwrap() > stale_epoch + 1,
        "{got}"
    );
    // ... and, within the fresh lease, can still pause and resume.
    plan_status(&st, b, id, "blocked").await.unwrap();
    let back = plan_status(&st, b, id, "in_progress").await.unwrap();
    assert_eq!(back["status"], "in_progress", "{back}");
}

/// A note is part of the item history on `update` (with or without a
/// status change) and on every docket op, alongside the transition's
/// name.
#[tokio::test]
async fn plan_notes_are_kept_on_update_and_docket_ops() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let (a, b) = ("sess-a", "sess-b");
    register(&st, a, Some("orchestrator"), &["room"]).await;
    register(&st, b, Some("implementer"), &["room"]).await;
    let task = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "add", "item_type": "task", "title": "noted" }),
    )
    .await;
    let id = task["id"].as_i64().unwrap();

    let evidence = json!([format!("room:items:{id}")]);
    let steps = [
        (a, json!({ "op": "update" }), "verdict: needs changes"),
        (
            b,
            json!({ "op": "claim", "mode": "read" }),
            "claim: taking it",
        ),
        (b, json!({ "op": "release" }), "release: handing back"),
        (b, json!({ "op": "claim", "mode": "read" }), "claim: again"),
        (
            b,
            json!({ "op": "propose", "evidence": evidence }),
            "propose: ready for the gate",
        ),
        (a, json!({ "op": "reject" }), "reject: missing test"),
        (
            b,
            json!({ "op": "propose", "evidence": evidence }),
            "propose: test added",
        ),
        (a, json!({ "op": "accept" }), "accept: verified"),
    ];
    for (session, mut args, stored) in steps {
        let sent = stored
            .split_once(": ")
            .filter(|(op, _)| args["op"] == *op)
            .map_or(stored, |(_, note)| note);
        args["brain"] = json!("room");
        args["id"] = json!(id);
        args["note"] = json!(sent);
        dispatch(&st, session, "plan", args.clone()).await;
        let got = dispatch(&st, a, "plan", plan_get_args(id)).await;
        assert_eq!(got["events"][0]["note"], stored, "{args} -> {got}");
    }
}

/// Every `plan` argument is accepted only by the ops that consume it;
/// elsewhere the call is refused, naming both, and writes nothing.
#[tokio::test]
async fn plan_refuses_arguments_an_op_does_not_use() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let a = "sess-a";
    register(&st, a, Some("orchestrator"), &["room"]).await;
    for title in ["first", "second"] {
        dispatch(
            &st,
            a,
            "plan",
            json!({ "brain": "room", "op": "add", "item_type": "task", "title": title }),
        )
        .await;
    }
    let before = dispatch(&st, a, "plan", plan_get_args(2)).await;

    // (argument, a value for it, the ops that consume it)
    let arguments = [
        ("item_type", json!("task"), "add list"),
        ("title", json!("renamed"), "add update"),
        ("description", json!("detail"), "add update"),
        ("priority", json!(3), "add update"),
        ("requires", json!([1]), "add link"),
        ("data", json!({ "k": 1 }), "add update"),
        (
            "id",
            json!(2),
            "update get link claim release propose accept reject",
        ),
        ("status", json!("done"), "update list"),
        ("add_refs", json!([["commit", "abc1234"]]), "update"),
        (
            "note",
            json!("n"),
            "update claim release propose accept reject",
        ),
        ("expect_status", json!("open"), "update"),
        ("ready", json!(true), "list"),
        ("related", json!(false), "get"),
        ("brains", json!(["room"]), "get"),
        ("mode", json!("read"), "claim"),
        ("gate_agent_id", json!("gate"), "claim"),
        ("worktree", json!("/wt/a"), "claim"),
        ("lease_secs", json!(60), "claim"),
        ("evidence", json!(["room:items:1"]), "propose"),
        ("checklist", json!([{ "text": "t" }]), "claim propose"),
        ("expected_epoch", json!(1), "claim propose"),
    ];
    let ops = [
        "add", "update", "get", "list", "link", "claim", "release", "propose", "accept", "reject",
    ];
    for (argument, value, consumers) in &arguments {
        for op in ops {
            if consumers.split(' ').any(|c| c == op) {
                continue;
            }
            let mut args = json!({ "brain": "room", "op": op });
            args[*argument] = value.clone();
            let err = dispatch_err(&st, a, "plan", args).await;
            assert!(
                err.contains(&format!("plan {op} does not take {argument} ")),
                "{op} {argument}: {err}"
            );
        }
    }

    assert_eq!(dispatch(&st, a, "plan", plan_get_args(2)).await, before);
    let listed = dispatch(&st, a, "plan", json!({ "brain": "room", "op": "list" })).await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 2, "{listed}");
}

/// `plan get` returns the newest events; when the history is longer the
/// reply says so and gives the total.
#[tokio::test]
async fn plan_get_reports_a_cut_event_history() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let a = "sess-a";
    register(&st, a, Some("orchestrator"), &["room"]).await;
    let task = dispatch(
        &st,
        a,
        "plan",
        json!({ "brain": "room", "op": "add", "item_type": "task", "title": "busy" }),
    )
    .await;
    let id = task["id"].as_i64().unwrap();
    let note = |n: usize| json!({ "brain": "room", "op": "update", "id": id, "note": format!("step {n}") });
    // The creation event plus 19 notes fill one page exactly.
    for n in 0..19 {
        dispatch(&st, a, "plan", note(n)).await;
    }
    let whole = dispatch(&st, a, "plan", plan_get_args(id)).await;
    assert_eq!(whole["events"].as_array().unwrap().len(), 20, "{whole}");
    assert_eq!(whole.get("events_truncated"), None, "{whole}");
    assert_eq!(whole.get("events_total"), None, "{whole}");

    dispatch(&st, a, "plan", note(19)).await;
    let cut = dispatch(&st, a, "plan", plan_get_args(id)).await;
    let events = cut["events"].as_array().unwrap();
    assert_eq!(events.len(), 20, "{cut}");
    assert_eq!(events[0]["note"], "step 19");
    assert_eq!(events[19]["note"], "step 0");
    assert_eq!(cut["events_truncated"], true, "{cut}");
    assert_eq!(cut["events_total"], 21, "{cut}");
}
