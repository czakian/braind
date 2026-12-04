//! M2 (plan/braind-next item 41): blocker + owner_question publish,
//! the resolve op, and pin-as-decision — exactly one decision per
//! event, retries and crash half-pins included. Dispatch-level:
//! every verb call goes through `tools::dispatch`; docket
//! transitions use the daemon API (`AppState::docket_transition`),
//! the same seam D2's own tests use.

use std::sync::Arc;

use brain_core::BrainName;
use brain_embed::hash_embed::HashEmbedder;
use brain_store::ledger::Transition;
use brain_store::partition::PartitionKind;
use brain_store::{BraindHome, StoreError};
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

async fn register(
    state: &AppState,
    session: &str,
    brains: &[&str],
    subs: &[&str],
    persona: Option<&str>,
) -> String {
    let mut agent = json!({ "harness": "muse", "subscriptions": subs });
    if let Some(p) = persona {
        agent["persona"] = json!(p);
    }
    let out = dispatch(
        state,
        session,
        "attach",
        json!({ "brains": brains, "create": true, "agent": agent }),
    )
    .await;
    out["agent"]["agent_id"].as_str().unwrap().to_string()
}

fn event_id_of(reference: &str) -> String {
    reference
        .rsplit(':')
        .next()
        .unwrap_or_else(|| panic!("ref shape: {reference}"))
        .to_string()
}

fn inbox_items(page: &Value) -> &Vec<Value> {
    page["items"].as_array().unwrap()
}

/// (a) A blocker published through the verb lands an
/// `item_blockers` row in the same action: D2 accept refuses with
/// BlockersOpen until `bus resolve` flips it, then accept passes.
#[tokio::test]
async fn m2_blocker_blocks_accept_then_resolve_unblocks() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let s = "sess-blocker";
    register(&st, s, &["room"], &["room"], None).await;

    let added = dispatch(
        &st,
        s,
        "plan",
        json!({ "brain": "room", "op": "add", "item_type": "task", "title": "ship it" }),
    )
    .await;
    let item_id = added["id"].as_i64().unwrap();
    let room = BrainName::parse("room").unwrap();

    st.docket_transition(
        &room,
        item_id,
        Transition::Claim {
            agent_id: "agent-1".into(),
            lease_until: String::new(),
            mode: Some("read".into()),
            gate_agent_id: None,
            worktree: None,
            expected_epoch: Some(0),
        },
        "agent-1",
    )
    .await
    .unwrap();
    st.docket_transition(
        &room,
        item_id,
        Transition::Propose {
            evidence: vec![format!("room:items:{item_id}")],
        },
        "agent-1",
    )
    .await
    .unwrap();

    // Blocker without item_id refuses before any write.
    let err = dispatch_err(
        &st,
        s,
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "blocker", "body": "stuck" }),
    )
    .await;
    assert!(err.contains("item_id"), "blocker requires item_id: {err}");

    // Blocker against a nonexistent item refuses and strands no event.
    let brain = st.brain(&room).await.unwrap();
    let before = brain.partition.bus().count().unwrap();
    let err = dispatch_err(
        &st,
        s,
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "blocker",
                "body": "stuck", "item_id": 999_999 }),
    )
    .await;
    assert!(!err.is_empty(), "nonexistent item refuses loudly");
    assert_eq!(
        brain.partition.bus().count().unwrap(),
        before,
        "link failure refuses publish rather than stranding an unlinked blocker"
    );
    assert!(brain
        .partition
        .ledger()
        .unresolved_blockers(item_id)
        .unwrap()
        .is_empty());

    let published = dispatch(
        &st,
        s,
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "blocker",
                "body": "waiting on credentials", "item_id": item_id }),
    )
    .await;
    let blocker_id = event_id_of(published["ref"].as_str().unwrap());
    assert_eq!(
        brain
            .partition
            .ledger()
            .unresolved_blockers(item_id)
            .unwrap(),
        vec![blocker_id.clone()],
        "publish linked the blocker row in the same action"
    );

    let err = st
        .docket_transition(&room, item_id, Transition::Accept, "gate-1")
        .await
        .unwrap_err();
    assert!(
        matches!(err, StoreError::BlockersOpen { count: 1, .. }),
        "accept refused by the open blocker: {err}"
    );

    // Resolve is blocker-only: a chat event refuses.
    let chat = dispatch(
        &st,
        s,
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "chat", "body": "hi" }),
    )
    .await;
    let chat_id = event_id_of(chat["ref"].as_str().unwrap());
    let err = dispatch_err(
        &st,
        s,
        "bus",
        json!({ "op": "resolve", "brain": "room", "event_id": chat_id }),
    )
    .await;
    assert!(err.contains("blocker"), "resolve is blocker-only: {err}");

    let resolved = dispatch(
        &st,
        s,
        "bus",
        json!({ "op": "resolve", "brain": "room", "event_id": blocker_id,
                "body": "credentials landed" }),
    )
    .await;
    assert_eq!(resolved["resolved"], true, "{resolved}");
    assert_eq!(resolved["ref"], published["ref"], "{resolved}");
    let reply_ref = resolved["reply_ref"].as_str().unwrap().to_string();
    assert!(brain
        .partition
        .ledger()
        .unresolved_blockers(item_id)
        .unwrap()
        .is_empty());
    // The reply event threads onto the blocker and opens no new blocker.
    let reply = brain
        .partition
        .bus()
        .get(&event_id_of(&reply_ref))
        .unwrap()
        .expect("reply event stored");
    assert_eq!(reply.reply_to.as_deref(), Some(blocker_id.as_str()));
    assert_eq!(reply.class, brain_store::EventClass::Blocker);

    let accepted = st
        .docket_transition(&room, item_id, Transition::Accept, "gate-1")
        .await
        .unwrap();
    assert_eq!(accepted.status, "done");
}

/// (b) Owner round-trip at a LATER seam: the asking daemon is gone
/// before the owner ever pulls; a fresh owner-labeled session on a
/// fresh daemon finds the question unacked, answers by reply_to,
/// and the asker's rehydrated session on a third daemon pulls the
/// answer. Pull-only: nothing here assumes a push.
#[tokio::test]
async fn m2_owner_question_pull_round_trip_later_seam() {
    let home = tempfile::tempdir().unwrap();
    let question_id;
    let asker_agent;
    {
        let st = test_state(home.path());
        asker_agent = register(&st, "sess-agent", &["room"], &["room"], None).await;
        // owner_question without any recipient refuses.
        let err = dispatch_err(
            &st,
            "sess-agent",
            "bus",
            json!({ "op": "publish", "brain": "room", "class": "owner_question",
                    "body": "anyone there?" }),
        )
        .await;
        assert!(err.contains("recipient"), "recipient required: {err}");
        let q = dispatch(
            &st,
            "sess-agent",
            "bus",
            json!({ "op": "publish", "brain": "room", "class": "owner_question",
                    "body": "ship on friday?", "recipient_agent_id": "owner" }),
        )
        .await;
        question_id = event_id_of(q["ref"].as_str().unwrap());
    } // daemon 1 gone; both sessions with it.

    {
        let st = test_state(home.path());
        // Owner pull session: persona label 'owner', subscribed to an
        // unrelated topic — delivery must come from the 'owner'
        // addressing label, not a subscription match.
        register(&st, "sess-owner", &["room"], &["elsewhere/"], Some("owner")).await;
        let page = dispatch(&st, "sess-owner", "bus", json!({ "op": "inbox" })).await;
        let items = inbox_items(&page);
        let q = items
            .iter()
            .find(|i| i["event_id"] == json!(question_id))
            .unwrap_or_else(|| panic!("question present unacked at the later seam: {page}"));
        assert_eq!(q["class"], "owner_question");
        assert_eq!(q["state"], "unread");
        assert_eq!(q["from"], json!(asker_agent));
        assert_eq!(q["preview"], "ship on friday?");

        // Answer = publish with reply_to, class echoing the parent.
        let a = dispatch(
            &st,
            "sess-owner",
            "bus",
            json!({ "op": "publish", "brain": "room", "class": "owner_question",
                    "body": "yes, ship friday", "reply_to": question_id,
                    "recipient_agent_id": asker_agent }),
        )
        .await;
        assert!(a["ref"].as_str().unwrap().starts_with("room:events:"));
    } // daemon 2 gone.

    {
        let st = test_state(home.path());
        // The asker's session rehydrates from the registry; its
        // inbox pull finds the answer — no push was involved.
        let page = dispatch(&st, "sess-agent", "bus", json!({ "op": "inbox" })).await;
        let answer = inbox_items(&page)
            .iter()
            .find(|i| i["preview"] == "yes, ship friday")
            .unwrap_or_else(|| panic!("answer delivered on pull: {page}"));
        assert_eq!(answer["class"], "owner_question");
        let answer_ref = answer["ref"].as_str().unwrap().to_string();
        let followed = dispatch(&st, "sess-agent", "think", json!({ "ref": answer_ref })).await;
        assert!(
            followed.to_string().contains(&question_id),
            "followed answer threads reply_to the question: {followed}"
        );
    }
}

/// (c) Pin creates EXACTLY ONE decision: double-pin retry returns
/// the original, a crash half-pin (pin row present, decision never
/// published) completes with the SAME pre-minted entity, and a pin
/// of an archived event still resolves its evidence to the body.
#[tokio::test]
async fn m2_pin_exactly_one_decision_retry_crash_and_archived() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a", &["room"], &["room"], None).await;
    register(&st, "sess-b", &["room"], &["room"], None).await;
    let room = BrainName::parse("room").unwrap();
    let brain = st.brain(&room).await.unwrap();

    let chat = dispatch(
        &st,
        "sess-a",
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "chat",
                "body": "Use columnar vectors\nappend-only versioned storage wins",
                "tags": ["topic/storage"] }),
    )
    .await;
    let event_id = event_id_of(chat["ref"].as_str().unwrap());

    let pinned = dispatch(
        &st,
        "sess-a",
        "bus",
        json!({ "op": "pin", "brain": "room", "event_id": event_id }),
    )
    .await;
    let decision_ref = pinned["ref"].as_str().unwrap().to_string();
    assert!(decision_ref.starts_with("room:"), "{pinned}");
    assert!(
        !decision_ref.contains(":events:"),
        "decision is a record: {pinned}"
    );
    assert_eq!(pinned["event_ref"], chat["ref"], "{pinned}");

    // Retry from ANY session returns the ORIGINAL decision ref.
    let retry = dispatch(
        &st,
        "sess-b",
        "bus",
        json!({ "op": "pin", "brain": "room", "event_id": event_id,
                "title": "a different title must not mint a second decision" }),
    )
    .await;
    assert_eq!(
        retry["ref"],
        json!(decision_ref),
        "retry = original: {retry}"
    );
    let holders = brain
        .knowledge
        .find_by_title("Use columnar vectors")
        .await
        .unwrap();
    assert_eq!(holders.len(), 1, "exactly one decision record: {holders:?}");

    // Discoverable via ordinary think by title; evidence follows to
    // the event body.
    let out = dispatch(
        &st,
        "sess-a",
        "think",
        json!({ "query": "Use columnar vectors", "brains": ["room"] }),
    )
    .await;
    assert!(
        out["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["record"] == json!(decision_ref)),
        "pinned decision is think-discoverable: {out}"
    );
    let followed = dispatch(
        &st,
        "sess-a",
        "think",
        json!({ "ref": decision_ref, "view": "evidence" }),
    )
    .await;
    assert!(
        followed.to_string().contains(&event_id),
        "decision evidence cites the event: {followed}"
    );
    let event_followed = dispatch(
        &st,
        "sess-a",
        "think",
        json!({ "ref": chat["ref"].as_str().unwrap() }),
    )
    .await;
    assert!(event_followed
        .to_string()
        .contains("append-only versioned storage wins"));

    // Crash half-pin: the pin row landed (entity pre-minted) but the
    // knowledge publish never did. Re-running pin completes THAT
    // entity — never a second decision.
    let chat2 = dispatch(
        &st,
        "sess-a",
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "chat",
                "body": "Crash paired pin\nthe row outlived the publish" }),
    )
    .await;
    let event2 = event_id_of(chat2["ref"].as_str().unwrap());
    let preminted = ulid::Ulid::new().to_string();
    brain
        .partition
        .bus()
        .put_pin_if_absent(
            &event2,
            "room",
            &preminted,
            Some("sess-a"),
            "2026-01-01T00:00:00Z",
        )
        .unwrap();
    let healed = dispatch(
        &st,
        "sess-b",
        "bus",
        json!({ "op": "pin", "brain": "room", "event_id": event2 }),
    )
    .await;
    assert_eq!(
        healed["ref"],
        json!(format!("room:{preminted}")),
        "half-pin completes with the pre-minted entity: {healed}"
    );
    let again = dispatch(
        &st,
        "sess-a",
        "bus",
        json!({ "op": "pin", "brain": "room", "event_id": event2 }),
    )
    .await;
    assert_eq!(again["ref"], healed["ref"]);
    assert_eq!(
        brain
            .knowledge
            .find_by_title("Crash paired pin")
            .await
            .unwrap()
            .len(),
        1,
        "still exactly one decision after heal + retry"
    );

    // Pin of an archived event: sweep everything live into the
    // archive, then pin — evidence resolves to the archived body.
    let chat3 = dispatch(
        &st,
        "sess-a",
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "chat",
                "body": "Archived but decided\nretention moved this event" }),
    )
    .await;
    let event3 = event_id_of(chat3["ref"].as_str().unwrap());
    brain
        .partition
        .bus()
        .archive_sweep(
            chrono::Utc::now() + chrono::Duration::days(365),
            &brain_store::bus::BusCaps::default(),
        )
        .unwrap();
    let archived = brain.partition.bus().get(&event3).unwrap().unwrap();
    assert!(archived.archived_at.is_some(), "event really archived");
    let pinned3 = dispatch(
        &st,
        "sess-a",
        "bus",
        json!({ "op": "pin", "brain": "room", "event_id": event3 }),
    )
    .await;
    let followed3 = dispatch(
        &st,
        "sess-a",
        "think",
        json!({ "ref": pinned3["ref"].as_str().unwrap(), "view": "evidence" }),
    )
    .await;
    assert!(
        followed3.to_string().contains(&event3),
        "archived pin evidence cites the event: {followed3}"
    );
    let body3 = dispatch(
        &st,
        "sess-a",
        "think",
        json!({ "ref": chat3["ref"].as_str().unwrap() }),
    )
    .await;
    assert!(body3.to_string().contains("retention moved this event"));
}

/// (d) Pin refusals + the think gate with questions present:
/// bundle-kind refuses, nonexistent refuses, unpinned chats and
/// owner_questions never enter think, and the pinned decision is
/// the ONLY delta.
#[tokio::test]
async fn m2_pin_refusals_and_think_gate() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let s = "sess-gate";
    register(&st, s, &["room"], &["room"], None).await;
    dispatch(
        &st,
        s,
        "learn",
        json!({ "brain": "room", "title": "vector store choice", "kind": "fact",
                "body": "columnar storage with versioned appends for vectors" }),
    )
    .await;

    async fn think_refs(st: &AppState, s: &str) -> Vec<String> {
        let out = dispatch(
            st,
            s,
            "think",
            json!({ "query": "columnar storage versioned appends vectors",
                    "brains": ["room"] }),
        )
        .await;
        out["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                // The record is the unit of knowledge; a chunk hit's
                // `ref` is brain:entity#n, its record is the decision.
                r["record"]
                    .as_str()
                    .unwrap_or_else(|| {
                        r["ref"]
                            .as_str()
                            .unwrap()
                            .split('#')
                            .next()
                            .expect("ref has a head")
                    })
                    .to_string()
            })
            .collect()
    }
    let before = think_refs(&st, s).await;
    assert!(!before.is_empty());

    let chat = dispatch(
        &st,
        s,
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "chat",
                "body": "columnar storage versioned appends vectors chat" }),
    )
    .await;
    let chat_id = event_id_of(chat["ref"].as_str().unwrap());
    dispatch(
        &st,
        s,
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "owner_question",
                "body": "columnar storage versioned appends vectors question",
                "recipient_agent_id": "owner" }),
    )
    .await;
    assert_eq!(
        think_refs(&st, s).await,
        before,
        "unpinned chats/questions never enter think"
    );

    // Nonexistent event refuses.
    let missing = ulid::Ulid::new().to_string();
    let err = dispatch_err(
        &st,
        s,
        "bus",
        json!({ "op": "pin", "brain": "room", "event_id": missing }),
    )
    .await;
    assert!(!err.is_empty(), "pin of nonexistent event refuses loudly");

    // Bundle-kind brain refuses even though the event pointer
    // resolves in its space.
    st.create_brain_with_kind(
        &BrainName::parse("plan/space").unwrap(),
        "space",
        &PartitionKind::Space,
    )
    .await
    .unwrap();
    st.create_brain_with_kind(
        &BrainName::parse("plan/run").unwrap(),
        "bundle",
        &PartitionKind::Bundle {
            space: BrainName::parse("plan/space").unwrap(),
        },
    )
    .await
    .unwrap();
    let in_space = dispatch(
        &st,
        s,
        "bus",
        json!({ "op": "publish", "brain": "plan/space", "class": "chat", "body": "spaced" }),
    )
    .await;
    let space_event = event_id_of(in_space["ref"].as_str().unwrap());
    let err = dispatch_err(
        &st,
        s,
        "bus",
        json!({ "op": "pin", "brain": "plan/run", "event_id": space_event }),
    )
    .await;
    assert!(
        err.contains("pins cite space-owned evidence only"),
        "bundle pin refusal: {err}"
    );

    // Pin the chat: the think delta is exactly the one decision.
    let pinned = dispatch(
        &st,
        s,
        "bus",
        json!({ "op": "pin", "brain": "room", "event_id": chat_id }),
    )
    .await;
    let after = think_refs(&st, s).await;
    let delta: Vec<&String> = after.iter().filter(|r| !before.contains(r)).collect();
    assert_eq!(
        delta,
        vec![pinned["ref"].as_str().unwrap()],
        "delta is exactly the pinned decision: before={before:?} after={after:?}"
    );
    assert!(after.iter().all(|r| !r.contains("events:")), "{after:?}");
}

/// (9605 turn-2) pinning a TAGGED event in an already-open brain
/// queues a knowledge outbox row; the successful pin dispatch
/// itself drains it, so the completion is readable immediately —
/// before any unrelated write or reopen.
#[tokio::test]
async fn tagged_pin_drains_its_completion_before_replying() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-pin", &["room"], &["room"], None).await;
    let room = BrainName::parse("room").unwrap();
    let brain = st.brain(&room).await.unwrap();

    let chat = dispatch(
        &st,
        "sess-pin",
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "chat",
                "body": "Tagged pin drains\ncompletion follows the pin",
                "tags": ["topic/storage"] }),
    )
    .await;
    let event_id = event_id_of(chat["ref"].as_str().unwrap());
    let pinned = dispatch(
        &st,
        "sess-pin",
        "bus",
        json!({ "op": "pin", "brain": "room", "event_id": event_id }),
    )
    .await;
    let decision_ref = pinned["ref"].as_str().unwrap().to_string();

    // No further dispatch of any kind: the pin's own reply implies
    // the drain already ran.
    assert_eq!(
        brain.partition.bus().outbox_backlog().unwrap().0,
        0,
        "the pin's outbox row is published, not pending"
    );
    let events = brain.partition.bus().after(0, 20).unwrap();
    let completion = events
        .iter()
        .find(|e| e.class == brain_store::EventClass::Completion)
        .unwrap_or_else(|| panic!("completion readable right after the pin: {events:?}"));
    let data = brain_store::parse_outbox_data(&completion.body).unwrap();
    assert_eq!(data["record_ref"], json!(decision_ref), "{data}");
    assert_eq!(data["transition"], "record_published", "{data}");
}

// ── item 63 (de0a F2 / 472f F3): usable archive resync over HTTP ──

/// Archive every live event of `room` except the newest `keep`.
async fn archive_room_but(st: &AppState, keep: u64) -> i64 {
    let room = BrainName::parse("room").unwrap();
    let brain = st.brain(&room).await.unwrap();
    let mut caps = st.config.bus.caps();
    caps.live_max_events = keep;
    brain
        .partition
        .bus()
        .archive_sweep(chrono::Utc::now(), &caps)
        .unwrap();
    brain.partition.bus().window_floor_seq().unwrap()
}

/// A session whose unacked events were archived gets ONE loud
/// resync notice from the inbox (archived count, followable ids),
/// and the very next pull delivers the live events - never the
/// same refusal again - which then ack across the archived prefix.
/// Covers a fresh subscriber and a returning one.
#[tokio::test]
async fn m2_inbox_archive_resync_surfaces_once_then_live_events_and_ack() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-pub", &["room"], &["room"], None).await;
    // Returning: pulls and acks its first event before going away.
    register(&st, "sess-back", &["room"], &["room"], None).await;
    let early = publish_chat(&st, "sess-back", "early", json!([])).await;
    let page = dispatch(&st, "sess-back", "bus", json!({ "op": "inbox" })).await;
    assert!(inbox_ids(&page).contains(&early.as_str()), "{page}");
    // seq 1 is the registration presence delta, seq 2 `early`;
    // ack everything the inbox delivered so far.
    let delivered: Vec<String> = inbox_ids(&page).iter().map(|s| s.to_string()).collect();
    dispatch(
        &st,
        "sess-back",
        "bus",
        json!({ "op": "ack", "event_ids": delivered }),
    )
    .await;
    let mut mid = Vec::new();
    for i in 0..5 {
        mid.push(publish_chat(&st, "sess-pub", &format!("mid {i}"), json!([])).await);
    }
    // Fresh: registered after the history exists.
    register(&st, "sess-fresh", &["room"], &["room"], None).await;
    let floor = archive_room_but(&st, 2).await;
    assert!(floor >= 5, "history archived: floor {floor}");
    let live = publish_chat(&st, "sess-pub", "live", json!([])).await;

    for sess in ["sess-back", "sess-fresh"] {
        let notice = dispatch_err(&st, sess, "bus", json!({ "op": "inbox" })).await;
        assert!(notice.contains("archived event"), "{sess}: {notice}");
        assert!(notice.contains("resync"), "{sess}: {notice}");
        assert!(
            notice.contains(&format!("room:events:{}", mid[0])),
            "{sess}: names followable ids: {notice}"
        );
        // ONE notice: the next pull proceeds from the oldest live
        // position and delivers what is still live.
        let page = dispatch(&st, sess, "bus", json!({ "op": "inbox" })).await;
        let ids = inbox_ids(&page);
        assert!(
            ids.contains(&live.as_str()),
            "{sess}: live delivered: {page}"
        );
        let to_ack: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
        dispatch(
            &st,
            sess,
            "bus",
            json!({ "op": "ack", "event_ids": to_ack }),
        )
        .await;
        let after = dispatch(&st, sess, "bus", json!({ "op": "inbox" })).await;
        assert!(inbox_items(&after).is_empty(), "{sess}: {after}");
        // The next live event and its ack, after the resync.
        let next = publish_chat(&st, "sess-pub", &format!("next for {sess}"), json!([])).await;
        let page = dispatch(&st, sess, "bus", json!({ "op": "inbox" })).await;
        assert!(inbox_ids(&page).contains(&next.as_str()), "{sess}: {page}");
        dispatch(
            &st,
            sess,
            "bus",
            json!({ "op": "ack", "event_ids": [next] }),
        )
        .await;
    }
}

// ── item 63 (de0a F1): eligibility-aware ack over a filtered inbox ──

fn inbox_ids(page: &Value) -> Vec<&str> {
    inbox_items(page)
        .iter()
        .map(|i| i["event_id"].as_str().unwrap())
        .collect()
}

async fn publish_chat(st: &AppState, session: &str, body: &str, tags: Value) -> String {
    let out = dispatch(
        st,
        session,
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "chat",
                "body": body, "tags": tags }),
    )
    .await;
    event_id_of(out["ref"].as_str().unwrap())
}

/// An owner-labeled session sees ONLY the question addressed to it;
/// every unaddressed event before it (the registration presence
/// deltas) is ineligible for it. Acking exactly what the inbox
/// delivered must succeed, survive a daemon restart, and leave the
/// next addressed message deliverable and ackable.
#[tokio::test]
async fn m2_owner_ack_crosses_ineligible_gap_then_next_message_after_restart() {
    let home = tempfile::tempdir().unwrap();
    {
        let st = test_state(home.path());
        register(&st, "sess-agent", &["room"], &["room"], None).await;
        register(&st, "sess-owner", &["room"], &["elsewhere/"], Some("owner")).await;
        let q = dispatch(
            &st,
            "sess-agent",
            "bus",
            json!({ "op": "publish", "brain": "room", "class": "owner_question",
                    "body": "ship on friday?", "recipient_agent_id": "owner" }),
        )
        .await;
        let q1 = event_id_of(q["ref"].as_str().unwrap());
        let page = dispatch(&st, "sess-owner", "bus", json!({ "op": "inbox" })).await;
        assert_eq!(inbox_ids(&page), vec![q1.as_str()], "{page}");
        // The whole delivered page is ackable although unaddressed
        // events precede it in the raw source sequence.
        dispatch(
            &st,
            "sess-owner",
            "bus",
            json!({ "op": "ack", "event_ids": [q1] }),
        )
        .await;
        let after = dispatch(&st, "sess-owner", "bus", json!({ "op": "inbox" })).await;
        assert!(inbox_items(&after).is_empty(), "acked leaves: {after}");
    } // daemon gone.

    let st = test_state(home.path());
    let q = dispatch(
        &st,
        "sess-agent",
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "owner_question",
                "body": "and saturday?", "recipient_agent_id": "owner" }),
    )
    .await;
    let q2 = event_id_of(q["ref"].as_str().unwrap());
    let page = dispatch(&st, "sess-owner", "bus", json!({ "op": "inbox" })).await;
    assert_eq!(inbox_ids(&page), vec![q2.as_str()], "after restart: {page}");
    dispatch(
        &st,
        "sess-owner",
        "bus",
        json!({ "op": "ack", "event_ids": [q2] }),
    )
    .await;
    let after = dispatch(&st, "sess-owner", "bus", json!({ "op": "inbox" })).await;
    assert!(inbox_items(&after).is_empty(), "{after}");
}

/// A tag-only subscription delivers only tag-matched events; the
/// untagged events between them are ineligible and skippable at
/// ack. A gap holding an ELIGIBLE unacked event still refuses.
#[tokio::test]
async fn m2_tag_filtered_ack_skips_only_ineligible_then_next_message_after_restart() {
    let home = tempfile::tempdir().unwrap();
    {
        let st = test_state(home.path());
        register(&st, "sess-pub", &["room"], &["room"], None).await;
        register(&st, "sess-tag", &["room"], &["topic/"], None).await;
        let t1 = publish_chat(&st, "sess-pub", "tagged one", json!(["topic/a"])).await;
        let _plain = publish_chat(&st, "sess-pub", "untagged between", json!([])).await;
        let t3 = publish_chat(&st, "sess-pub", "tagged three", json!(["topic/b"])).await;
        let page = dispatch(&st, "sess-tag", "bus", json!({ "op": "inbox" })).await;
        assert_eq!(inbox_ids(&page), vec![t1.as_str(), t3.as_str()], "{page}");
        // Skipping the ELIGIBLE unacked t1 still refuses.
        let err = dispatch_err(
            &st,
            "sess-tag",
            "bus",
            json!({ "op": "ack", "event_ids": [t3] }),
        )
        .await;
        assert!(err.contains("non-contiguous"), "{err}");
        // The whole delivered page acks across the untagged gap.
        dispatch(
            &st,
            "sess-tag",
            "bus",
            json!({ "op": "ack", "event_ids": [t1, t3] }),
        )
        .await;
        let after = dispatch(&st, "sess-tag", "bus", json!({ "op": "inbox" })).await;
        assert!(inbox_items(&after).is_empty(), "{after}");
    }
    let st = test_state(home.path());
    let t4 = publish_chat(&st, "sess-pub", "tagged four", json!(["topic/c"])).await;
    let page = dispatch(&st, "sess-tag", "bus", json!({ "op": "inbox" })).await;
    assert_eq!(inbox_ids(&page), vec![t4.as_str()], "after restart: {page}");
    dispatch(
        &st,
        "sess-tag",
        "bus",
        json!({ "op": "ack", "event_ids": [t4] }),
    )
    .await;
    let after = dispatch(&st, "sess-tag", "bus", json!({ "op": "inbox" })).await;
    assert!(inbox_items(&after).is_empty(), "{after}");
}

// ── item 69: the recovery cursor never skips live rows; recovery
// ── applies across incarnations; an ack never crosses an eligible
// ── archived event it was not told about ──

fn pub_eid(n: u128) -> String {
    ulid::Ulid::from(n).to_string()
}

/// Append straight into `room` with a source `created_at` 89 days in
/// the past (inside the 90-day live window, so the append itself
/// keeps it live): the outbox publisher stamps the SOURCE mutation's
/// time, so a late publish is an old-`created_at` row with a HIGH
/// seq that a LATER age sweep archives while lower seqs stay live.
async fn append_aged(st: &AppState, n: u128, body: &str) -> String {
    let room = BrainName::parse("room").unwrap();
    let brain = st.brain(&room).await.unwrap();
    let mut ev = brain_store::NewEvent::new(pub_eid(n), brain_store::EventClass::Chat, body);
    ev.created_at = Some((chrono::Utc::now() - chrono::Duration::days(89)).to_rfc3339());
    brain
        .partition
        .bus()
        .append_with_caps(&ev, &st.config.bus.caps(), chrono::Utc::now())
        .unwrap()
        .event_id
}

/// The age-based retention sweep two days on: archives exactly the
/// rows [`append_aged`] made (now-89d < now+2d-90d), nothing fresh.
async fn sweep_aged(st: &AppState) -> i64 {
    let room = BrainName::parse("room").unwrap();
    let brain = st.brain(&room).await.unwrap();
    brain
        .partition
        .bus()
        .archive_sweep(
            chrono::Utc::now() + chrono::Duration::days(2),
            &st.config.bus.caps(),
        )
        .unwrap();
    brain.partition.bus().window_floor_seq().unwrap()
}

/// Ack every id the page delivered, in delivered order.
async fn ack_page(st: &AppState, session: &str, page: &Value) {
    let ids: Vec<String> = inbox_ids(page).iter().map(|s| s.to_string()).collect();
    dispatch(st, session, "bus", json!({ "op": "ack", "event_ids": ids })).await;
}

/// F1 (floor hole): a late publish carries an old `created_at` and a
/// high seq, so the age sweep archives it while LOWER seqs stay
/// live. The resync's recovery position must never pass those live
/// rows: after the one notice the session receives them.
#[tokio::test]
async fn item69_resync_never_skips_live_rows_below_an_aged_archived_floor() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-pub", &["room"], &["room"], None).await;
    register(&st, "sess-sub", &["room"], &["room"], None).await;
    let low = publish_chat(&st, "sess-pub", "live low seq", json!([])).await;
    let aged = append_aged(&st, 9001, "late publish, old created_at").await;
    let high = publish_chat(&st, "sess-pub", "live high seq", json!([])).await;
    let floor = sweep_aged(&st).await;
    let room = st.brain(&BrainName::parse("room").unwrap()).await.unwrap();
    let low_seq = room.partition.bus().get(&low).unwrap().unwrap().seq;
    assert_eq!(
        room.partition.bus().get(&aged).unwrap().unwrap().seq,
        floor,
        "only the aged event was archived"
    );
    assert!(low_seq < floor, "a live row sits below the floor");

    let notice = dispatch_err(&st, "sess-sub", "bus", json!({ "op": "inbox" })).await;
    assert!(notice.contains("archived event"), "{notice}");
    let page = dispatch(&st, "sess-sub", "bus", json!({ "op": "inbox" })).await;
    let ids = inbox_ids(&page);
    assert!(
        ids.contains(&low.as_str()),
        "live row below the floor delivered: {page}"
    );
    assert!(ids.contains(&high.as_str()), "{page}");
    // The resync told the session about the archived event: the whole
    // delivered run acks across it, once, and the inbox then drains.
    ack_page(&st, "sess-sub", &page).await;
    let after = dispatch(&st, "sess-sub", "bus", json!({ "op": "inbox" })).await;
    assert!(inbox_items(&after).is_empty(), "{after}");
}

/// F2 (incarnation loop): the room is deleted and recreated; the
/// session's old checkpoint seq is ABOVE the new incarnation's
/// recovery floor. The notice must surface once, the next pull must
/// deliver live events (not the same notice forever), and an ack
/// must advance.
#[tokio::test]
async fn item69_recovery_applies_when_the_old_checkpoint_seq_exceeds_the_new_floor() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-pub", &["room"], &["room"], None).await;
    register(&st, "sess-sub", &["room"], &["room"], None).await;
    for i in 0..8 {
        publish_chat(&st, "sess-pub", &format!("old log {i}"), json!([])).await;
    }
    let page = dispatch(&st, "sess-sub", "bus", json!({ "op": "inbox" })).await;
    assert!(inbox_ids(&page).len() >= 8, "{page}");
    ack_page(&st, "sess-sub", &page).await;

    // Same name, new incarnation: a short fresh log, then archived.
    st.delete_brain(&BrainName::parse("room").unwrap())
        .await
        .unwrap();
    register(&st, "sess-pub", &["room"], &["room"], None).await;
    for i in 0..3 {
        publish_chat(&st, "sess-pub", &format!("new log {i}"), json!([])).await;
    }
    let floor = archive_room_but(&st, 1).await;
    let live = publish_chat(&st, "sess-pub", "live in the new log", json!([])).await;
    let checkpoint = {
        let blob = st.session("sess-sub").cursor_blob.expect("checkpoint");
        *brain_store::Cursor::decode(&blob)
            .unwrap()
            .positions()
            .values()
            .max()
            .unwrap()
    };
    assert!(
        checkpoint > floor,
        "old checkpoint {checkpoint} above new floor {floor}"
    );

    let notice = dispatch_err(&st, "sess-sub", "bus", json!({ "op": "inbox" })).await;
    assert!(notice.contains("archived event"), "{notice}");
    // ONE notice: the next pull delivers live events, never the
    // same archive resync again.
    let page = dispatch(&st, "sess-sub", "bus", json!({ "op": "inbox" })).await;
    assert!(
        inbox_ids(&page).contains(&live.as_str()),
        "live delivered after one notice: {page}"
    );
    ack_page(&st, "sess-sub", &page).await;
    let after = dispatch(&st, "sess-sub", "bus", json!({ "op": "inbox" })).await;
    assert!(inbox_items(&after).is_empty(), "ack advanced: {after}");
}

/// F3: events 1 and 2 are delivered, the retention sweep archives
/// only 1, and the session acks only 2. The archived eligible event
/// it was never told about is NOT silently crossed: the ack refuses
/// as a gap, the next pull surfaces the resync, and then the same
/// ack succeeds.
#[tokio::test]
async fn item69_ack_refuses_to_cross_an_eligible_archived_event_until_resync() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-pub", &["room"], &["room"], None).await;
    register(&st, "sess-sub", &["room"], &["room"], None).await;
    // Everything owed before the interesting pair is delivered and
    // acked first, so only the pair is in question.
    let setup = dispatch(&st, "sess-sub", "bus", json!({ "op": "inbox" })).await;
    ack_page(&st, "sess-sub", &setup).await;

    let first = append_aged(&st, 9101, "event one, old created_at").await;
    let second = publish_chat(&st, "sess-pub", "event two", json!([])).await;
    let page = dispatch(&st, "sess-sub", "bus", json!({ "op": "inbox" })).await;
    assert_eq!(
        inbox_ids(&page),
        vec![first.as_str(), second.as_str()],
        "{page}"
    );
    sweep_aged(&st).await; // archives only `first`

    let err = dispatch_err(
        &st,
        "sess-sub",
        "bus",
        json!({ "op": "ack", "event_ids": [second.clone()] }),
    )
    .await;
    assert!(
        err.contains("non-contiguous"),
        "no silent skip of the archived event: {err}"
    );
    // The next pull surfaces the resync for it.
    let notice = dispatch_err(&st, "sess-sub", "bus", json!({ "op": "inbox" })).await;
    assert!(notice.contains("archived event"), "{notice}");
    assert!(
        notice.contains(&first),
        "names the archived event: {notice}"
    );
    // Now told: the pull delivers the live event and its ack crosses
    // the archived slot.
    let page = dispatch(&st, "sess-sub", "bus", json!({ "op": "inbox" })).await;
    assert_eq!(inbox_ids(&page), vec![second.as_str()], "{page}");
    dispatch(
        &st,
        "sess-sub",
        "bus",
        json!({ "op": "ack", "event_ids": [second] }),
    )
    .await;
    let after = dispatch(&st, "sess-sub", "bus", json!({ "op": "inbox" })).await;
    assert!(inbox_items(&after).is_empty(), "{after}");
}

/// Eligibility is scope-relative: a resync notice covers an archived
/// event only under the subscriptions the session had WHEN it was
/// told. A session subscribed to tag X is told about archived X
/// events; once it also subscribes to Y, an archived Y event becomes
/// owed and must NOT be suppressed by the old told-through floor
/// (nor jumped by the old recovery position): the ack refuses to
/// cross it and the next pull surfaces a notice that names it.
#[tokio::test]
async fn item69_subscription_change_resets_told_archive_floor() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-pub", &["room"], &["room"], None).await;
    register(&st, "sess-a", &["room"], &["topic/x"], None).await;
    let ex = publish_chat(&st, "sess-pub", "archived x", json!(["topic/x"])).await;
    let ey = publish_chat(&st, "sess-pub", "archived y", json!(["topic/y"])).await;
    let z = publish_chat(&st, "sess-pub", "live x", json!(["topic/x"])).await;
    archive_room_but(&st, 1).await;

    // Tag X only: told about the archived X event (Y is not owed).
    let notice = dispatch_err(&st, "sess-a", "bus", json!({ "op": "inbox" })).await;
    assert!(notice.contains(&ex), "{notice}");
    assert!(!notice.contains(&ey), "Y is not owed yet: {notice}");
    let page = dispatch(&st, "sess-a", "bus", json!({ "op": "inbox" })).await;
    assert_eq!(inbox_ids(&page), vec![z.as_str()], "{page}");

    // The session now subscribes to Y as well: the archived Y event
    // is newly owed. Crossing it silently at ack is refused...
    register(&st, "sess-a", &["room"], &["topic/x", "topic/y"], None).await;
    let err = dispatch_err(
        &st,
        "sess-a",
        "bus",
        json!({ "op": "ack", "event_ids": [z.clone()] }),
    )
    .await;
    assert!(err.contains("non-contiguous"), "{err}");
    // ...and the next pull surfaces a notice covering it.
    let notice = dispatch_err(&st, "sess-a", "bus", json!({ "op": "inbox" })).await;
    assert!(notice.contains(&ey), "notice covers the Y event: {notice}");
    // Once told, the delivered event acks across it and the inbox drains.
    let page = dispatch(&st, "sess-a", "bus", json!({ "op": "inbox" })).await;
    assert_eq!(inbox_ids(&page), vec![z.as_str()], "{page}");
    ack_page(&st, "sess-a", &page).await;
    let after = dispatch(&st, "sess-a", "bus", json!({ "op": "inbox" })).await;
    assert!(inbox_items(&after).is_empty(), "{after}");
}
