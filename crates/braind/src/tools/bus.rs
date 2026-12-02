//! bus — the event-bus write/pull surface (plan/braind-next item
//! 40, M1; item 41, M2; the ratified twelfth verb). Delivery
//! semantics are E5's daemon API (`crate::bus`): `inbox` pages
//! never advance the cursor, `ack` is the only advance, `read_ack`
//! records read state without advancing, `digest` is the bounded
//! unacked summary. This module is the wire shape over that API
//! plus the writes: `publish` appends DIRECTLY into the target
//! brain's own log under its write lock (space-born classes; the
//! outbox is for source transitions, E3) — chat, blocker (requires
//! item_id; the store links its `item_blockers` row in the append
//! transaction), and owner_question (requires a recipient: an
//! agent_id or the literal addressing label `owner`, pulled by
//! owner-labeled sessions — pull-only, never pushed). An answer is
//! a publish with `reply_to` set, its class echoing the parent's;
//! `resolve` flips a blocker's gate row and threads a reply;
//! `pin` promotes ONE event to ONE decision record in the same
//! space brain, crash-paired through `bus_pins`. Delegation is M3,
//! and completion/presence_delta are daemon-emitted, never
//! published.
//!
//! A publish `request_id` dedupes through the T2b durable receipts
//! (item 28) — the same store the gRPC envelope wraps dispatch
//! with, claimed here under a `bus:`-namespaced key so the
//! arg-level and transport-level keys can never collide. A retry
//! with the same id and payload replays the stored result (the
//! original `ref`, one event) on every transport; the same id with
//! a different payload refuses. There is no second dedupe.

use brain_store::partition::PartitionKind;
use brain_store::{EventClass as StoreClass, NewEvent, ReceiptClaim};
use sha2::{Digest, Sha256};

use super::*;
use crate::bus::{BusError, EventSource, InboxDigest, InboxItem};

pub(super) fn tools() -> Vec<Tool> {
    vec![tool!(
        "bus",
        "The event bus: publish into a brain's log (chat; blocker — requires item_id and links the item's gate row in the same action; owner_question — requires recipient_agent_id, an agent_id or the literal 'owner' label pulled by owner-labeled sessions; delegation arrives in M3), pull your session's unacked inbox (a page never advances the replay cursor), ack event_ids to advance it, read_ack to mark read without advancing, digest for the bounded unacked summary, resolve a blocker event (flips its gate row, threads a reply), and pin an event into exactly one decision record in the same space brain citing the event (a retry returns the original decision). An answer is publish with reply_to=<question event_id>; its class echoes the parent's. publish takes an optional request_id: a retry with the same id and payload replays the original ref — one event. Events are space-owned rows: a bundle brain refuses, publish/pin in its space (a plain brain is its own space). The sender is stamped from session registration (null when unregistered); recipient_agent_id is routing, not confidentiality.",
        BusArgs,
        bus
    )]
}

/// Inbox page bounds when no limit is given, and the most a caller
/// may ask for (mirrors the exact-plane list bounds).
const INBOX_DEFAULT: usize = 50;
const INBOX_MAX: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum BusOp {
    /// Append one event to a brain's log.
    Publish,
    /// One page of this session's unacked inbox; never advances the cursor.
    Inbox,
    /// Advance the replay cursor over event_ids already handed to this session.
    Ack,
    /// Mark event_ids read for this session's agent; never advances the cursor.
    ReadAck,
    /// The bounded unacked summary: complete counts + top previews.
    Digest,
    /// Resolve a blocker event: flip its item_blockers row + thread a reply.
    Resolve,
    /// Promote one event to exactly one decision record citing it.
    Pin,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BusArgs {
    /// The operation.
    op: BusOp,
    #[serde(default)]
    /// publish / resolve / pin: the brain whose log holds the event (its space).
    brain: Option<String>,
    #[serde(default)]
    /// publish: the event class — chat | blocker | owner_question | delegation | completion | presence_delta. Chat, blocker and owner_question publish; delegation arrives in M3.
    class: Option<String>,
    #[serde(default)]
    /// publish: the event body (bounded by the bus body cap). pin: the decision body (default: the event body). resolve: the reply body (default: 'resolved').
    body: Option<String>,
    #[serde(default)]
    /// resolve / pin: the one event id the op acts on.
    event_id: Option<String>,
    #[serde(default)]
    /// pin: the decision title (default: the event body's first line).
    title: Option<String>,
    #[serde(default)]
    /// publish: brain/topic tags in the one subscription namespace.
    tags: Vec<String>,
    #[serde(default)]
    /// publish: route to one registered agent's inbox (routing only, never confidentiality).
    recipient_agent_id: Option<String>,
    #[serde(default)]
    /// publish: the ledger item id (in the target brain) this event joins.
    item_id: Option<i64>,
    #[serde(default)]
    /// publish: the event_id this event replies to.
    reply_to: Option<String>,
    #[serde(default)]
    /// publish: caller-chosen durable receipt key; a retry with the same id and payload replays the original ref.
    request_id: Option<String>,
    #[serde(default)]
    /// ack / read_ack: the event ids, as handed out by inbox.
    event_ids: Vec<String>,
    #[serde(default)]
    /// inbox: page size (default 50, max 500).
    limit: Option<usize>,
}

fn bus_err(e: BusError) -> ToolError {
    refuse(e.to_string())
}

fn need<T>(v: Option<T>, what: &str) -> Result<T> {
    v.ok_or_else(|| refuse(format!("bus publish requires {what}")))
}

fn item_json(item: &InboxItem) -> Value {
    json!({
        "ref": item.follow_ref,
        "event_id": item.event_id,
        "class": item.class.as_str(),
        "from": item.from,
        "item_ref": item.item_ref,
        "preview": item.preview.text(),
        "preview_truncated": item.preview.truncated(),
        "state": item.state.as_str(),
        "at": item.at,
    })
}

fn digest_json(digest: &InboxDigest) -> Value {
    let mut counts = serde_json::Map::new();
    for (class, n) in digest.counts() {
        counts.insert(class.as_str().to_string(), json!(n));
    }
    json!({
        "counts": counts,
        "items": digest.items().iter().map(item_json).collect::<Vec<_>>(),
        "truncated": digest.truncated(),
    })
}

/// The receipt payload fingerprint for one logical publish:
/// sha256 over the length-prefixed canonical publish fields (the
/// target brain in its resolved local spelling), so the same
/// request under any transport — and any-json-spacing — hashes
/// identically, and any field change mismatches.
#[allow(clippy::too_many_arguments)]
fn publish_hash(
    brain: &BrainName,
    class: StoreClass,
    body: &str,
    tags: &[String],
    recipient: Option<&str>,
    item_id: Option<i64>,
    reply_to: Option<&str>,
) -> [u8; 32] {
    fn field(h: &mut Sha256, v: &str) {
        h.update((v.len() as u64).to_be_bytes());
        h.update(v.as_bytes());
    }
    let mut h = Sha256::new();
    field(&mut h, "bus-publish");
    field(&mut h, brain.as_str());
    field(&mut h, class.as_str());
    field(&mut h, body);
    for tag in tags {
        field(&mut h, tag);
    }
    field(&mut h, "\u{1}"); // tag-list terminator: [a,b] != [a] + recipient b
    field(&mut h, recipient.unwrap_or(""));
    field(&mut h, &item_id.map(|i| i.to_string()).unwrap_or_default());
    field(&mut h, reply_to.unwrap_or(""));
    h.finalize().into()
}

pub async fn bus(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: BusArgs = parse_args(args)?;
    match a.op {
        BusOp::Publish => publish(state, session_id, a).await,
        BusOp::Inbox => {
            let limit = a.limit.unwrap_or(INBOX_DEFAULT).clamp(1, INBOX_MAX);
            let items = state.inbox_page(session_id, limit).await.map_err(bus_err)?;
            Ok(json!({
                "items": items.iter().map(item_json).collect::<Vec<_>>(),
            }))
        }
        BusOp::Ack => {
            if a.event_ids.is_empty() {
                return Err(refuse("bus ack requires event_ids"));
            }
            EventSource::ack(state, session_id, &a.event_ids)
                .await
                .map_err(bus_err)?;
            Ok(json!({ "acked": a.event_ids }))
        }
        BusOp::ReadAck => {
            if a.event_ids.is_empty() {
                return Err(refuse("bus read_ack requires event_ids"));
            }
            let events = state
                .read_ack(session_id, &a.event_ids)
                .await
                .map_err(bus_err)?;
            Ok(json!({
                "events": events.iter().map(|e| json!({
                    "ref": e.follow_ref,
                    "event_id": e.event_id,
                    "class": e.class.as_str(),
                    "tag": e.tag,
                    "preview": e.preview.text(),
                    "preview_truncated": e.preview.truncated(),
                    "at": e.at,
                })).collect::<Vec<_>>(),
            }))
        }
        BusOp::Digest => {
            let digest = state.digest(session_id).await.map_err(bus_err)?;
            Ok(digest_json(&digest))
        }
        BusOp::Resolve => resolve(state, session_id, a).await,
        BusOp::Pin => pin(state, session_id, a).await,
    }
}

async fn publish(state: &AppState, session_id: &str, a: BusArgs) -> Result<Value> {
    let brain_name = need(a.brain.as_deref(), "brain")?;
    let class_name = need(a.class.as_deref(), "class")?;
    let body = need(a.body, "body")?;
    // The class gate runs before any receipt or store write: an
    // M3 refusal never consumes the caller's request_id.
    let caller_class =
        StoreClass::parse(class_name).map_err(|e| refuse(format!("bus publish: {e}")))?;
    let mut class = caller_class;
    match class {
        StoreClass::Chat | StoreClass::Blocker | StoreClass::OwnerQuestion => {}
        StoreClass::Delegation => {
            return Err(refuse(
                "bus publish class \"delegation\" is not publishable yet: delegation arrives in M3",
            ));
        }
        StoreClass::Completion | StoreClass::PresenceDelta => {
            return Err(refuse(format!(
                "bus publish class {:?} is not publishable: completion/presence_delta are daemon-emitted, never published",
                class.as_str()
            )));
        }
    }
    if a.request_id.as_deref() == Some("") {
        return Err(refuse("bus publish request_id must be non-empty"));
    }
    let name = parse_name(state, brain_name)?;
    let brain = state.brain(&name).await?;
    if let PartitionKind::Bundle { space } = brain.partition.partition_kind()? {
        return Err(refuse(format!(
            "bus publish: {name} is a bundle of space {space} — events are \
             space-owned; publish to {space} directly"
        )));
    }
    // One request-time session snapshot stamps the sender
    // (provenance, not auth): the registered agent_id or null.
    let session = state.session(session_id);

    // Threading: an answer is a publish with reply_to set — its
    // class echoes the parent's, and recipient/item default to the
    // parent's, so `reply_to` + body is a complete answer. A reply
    // may precede its parent (the store's rule), so a missing
    // parent keeps the caller's own shape.
    let parent = match &a.reply_to {
        Some(id) => brain.partition.bus().get(id)?,
        None => None,
    };
    let mut recipient = a
        .recipient_agent_id
        .clone()
        .filter(|r| !r.trim().is_empty());
    let mut item_id = a.item_id;
    if let Some(parent) = &parent {
        if matches!(
            parent.class,
            StoreClass::Chat | StoreClass::Blocker | StoreClass::OwnerQuestion
        ) {
            class = parent.class;
        }
        if recipient.is_none() {
            recipient = parent.agent_id.clone();
        }
        if item_id.is_none() {
            item_id = parent.item_id;
        }
    }
    // The M2 class requirements, still before any receipt claim: a
    // NEW blocker must name its item (a threaded blocker reply
    // opens nothing — see the store's publish-link); an
    // owner_question must name a recipient — an agent_id, or the
    // literal 'owner' addressing label owner-labeled pull sessions
    // resolve. Pull-only: nothing here notifies anyone.
    if class == StoreClass::Blocker && a.reply_to.is_none() && item_id.is_none() {
        return Err(refuse(
            "bus publish class \"blocker\" requires item_id (the ledger item it blocks)",
        ));
    }
    if class == StoreClass::OwnerQuestion && recipient.is_none() {
        return Err(refuse(
            "bus publish class \"owner_question\" requires recipient_agent_id \
             (an agent_id, or the literal 'owner')",
        ));
    }

    // T2b receipts, claimed under a namespaced key just before the
    // append (see the module docs). The claim precedes the effect,
    // so a crash in between leaves the indeterminate signal the
    // transport layer leaves — never a repeatable request.
    let receipt_key = a.request_id.as_ref().map(|id| format!("bus:{id}"));
    if let (Some(key), Some(request_id)) = (&receipt_key, &a.request_id) {
        // The fingerprint is over the CALLER's fields exactly as
        // M1 hashed them — never the thread-echoed class/recipient/
        // item derived above: a reply that preceded its parent must
        // still replay (not mismatch) when retried after the
        // parent lands, and pre-M2 stored receipts keep matching.
        let hash = publish_hash(
            &name,
            caller_class,
            &body,
            &a.tags,
            a.recipient_agent_id.as_deref(),
            a.item_id,
            a.reply_to.as_deref(),
        );
        let claim =
            state
                .registry
                .receipt_claim(session_id, key, "bus", &hash, chrono::Utc::now())?;
        match claim {
            ReceiptClaim::Fresh => {}
            ReceiptClaim::Completed(stored) => {
                let result_json = stored.result_json.ok_or_else(|| {
                    refuse(format!(
                        "completed receipt for request_id {request_id} has no stored result"
                    ))
                })?;
                let body: Value =
                    serde_json::from_str(&result_json).map_err(|e| refuse(e.to_string()))?;
                return match stored.is_error {
                    Some(true) => Err(refuse(
                        body["error"]
                            .as_str()
                            .unwrap_or("publish refused")
                            .to_string(),
                    )),
                    Some(false) => Ok(body),
                    None => Err(refuse(format!(
                        "completed receipt for request_id {request_id} has no stored is_error"
                    ))),
                };
            }
            ReceiptClaim::InFlight(_) => {
                return Err(refuse(format!(
                    "outcome indeterminate for request_id {request_id}: retry later"
                )));
            }
            ReceiptClaim::Mismatch(_) => {
                return Err(refuse(format!(
                    "request_id {request_id} was already used in this session with a different payload"
                )));
            }
        }
    }

    let appended = append_event(
        state,
        &brain,
        &session,
        class,
        &body,
        &a.tags,
        recipient.as_deref(),
        item_id,
        a.reply_to.as_deref(),
    )
    .await;
    let outcome = appended.map(|event_id| {
        json!({
            "ref": Pointer::row(name.clone(), brain_store::collections::EVENTS, event_id)
                .to_string(),
        })
    });
    // Completion commits before the caller sees the result — for a
    // refusal too, exactly as the transport receipts store it, so
    // the retry replays the same outcome instead of re-deciding.
    if let Some(key) = &receipt_key {
        let (result_json, is_error) = match &outcome {
            Ok(v) => (v.to_string(), false),
            Err(e) => (json!({ "error": e.to_string() }).to_string(), true),
        };
        let completed = state.registry.receipt_complete(
            session_id,
            key,
            &result_json,
            is_error,
            chrono::Utc::now(),
        )?;
        if !completed {
            return Err(refuse(format!(
                "receipt for request_id {} lost its claim before completion",
                a.request_id.as_deref().unwrap_or_default()
            )));
        }
    }
    outcome
}

/// The one write: a direct append into the target brain's own log
/// under its write lock, under the daemon's `[bus]` caps (the
/// oversize/rate refusals are the store's). A blocker's
/// `item_blockers` link lands inside the store's append
/// transaction — publish and gate refuse together, never a
/// stranded unlinked blocker.
#[allow(clippy::too_many_arguments)]
async fn append_event(
    state: &AppState,
    brain: &OpenBrain,
    session: &Session,
    class: StoreClass,
    body: &str,
    tags: &[String],
    recipient_agent_id: Option<&str>,
    item_id: Option<i64>,
    reply_to: Option<&str>,
) -> Result<String> {
    let _guard = brain.write_lock().await;
    append_event_locked(
        state,
        brain,
        session,
        class,
        body,
        tags,
        recipient_agent_id,
        item_id,
        reply_to,
    )
}

/// [`append_event`] for a caller already holding the brain's write
/// lock (resolve pairs its reply append with the gate flip under
/// one lock, never two acquisitions).
#[allow(clippy::too_many_arguments)]
fn append_event_locked(
    state: &AppState,
    brain: &OpenBrain,
    session: &Session,
    class: StoreClass,
    body: &str,
    tags: &[String],
    recipient_agent_id: Option<&str>,
    item_id: Option<i64>,
    reply_to: Option<&str>,
) -> Result<String> {
    let mut ev = NewEvent::new(ulid::Ulid::new().to_string(), class, body);
    ev.agent_id = session.agent_id.clone();
    ev.recipient_agent_id = recipient_agent_id.map(str::to_string);
    ev.item_id = item_id;
    ev.reply_to = reply_to.map(str::to_string);
    ev.tags = tags.to_vec();
    let stored = brain.partition.bus().append_with_caps(
        &ev,
        &state.config.bus.caps(),
        chrono::Utc::now(),
    )?;
    Ok(stored.event_id)
}

fn event_ref(name: &BrainName, event_id: &str) -> String {
    Pointer::row(name.clone(), brain_store::collections::EVENTS, event_id).to_string()
}

/// resolve{event_id} (M2, blocker only): append the threaded reply
/// and flip the blocker's `item_blockers` row, both under the space
/// write lock — reply first, so a failure leaves the blocker OPEN
/// and visibly re-resolvable rather than silently gated-open with
/// no word said. D2 accept reads the same row this flips.
async fn resolve(state: &AppState, session_id: &str, a: BusArgs) -> Result<Value> {
    let brain_name = a
        .brain
        .as_deref()
        .ok_or_else(|| refuse("bus resolve requires brain"))?;
    let event_id = a
        .event_id
        .as_deref()
        .ok_or_else(|| refuse("bus resolve requires event_id"))?;
    let name = parse_name(state, brain_name)?;
    let brain = state.brain(&name).await?;
    if let PartitionKind::Bundle { space } = brain.partition.partition_kind()? {
        return Err(refuse(format!(
            "bus resolve: {name} is a bundle of space {space} — events are \
             space-owned; resolve in {space}"
        )));
    }
    let session = state.session(session_id);
    let _guard = brain.write_lock().await;
    let event = brain
        .partition
        .bus()
        .get(event_id)?
        .ok_or_else(|| refuse(format!("bus resolve: no event {event_id:?} in {name}")))?;
    if event.class != StoreClass::Blocker {
        return Err(refuse(format!(
            "bus resolve is for blocker events: {} is class {:?}",
            event_ref(&name, &event.event_id),
            event.class.as_str()
        )));
    }
    let item_id = event.item_id.ok_or_else(|| {
        refuse(format!(
            "bus resolve: blocker {} carries no item_id — nothing is gated on it",
            event_ref(&name, &event.event_id)
        ))
    })?;
    let open = brain.partition.ledger().unresolved_blockers(item_id)?;
    if !open.iter().any(|id| id == &event.event_id) {
        return Err(refuse(format!(
            "bus resolve: blocker {} is not open on item {item_id} \
             (already resolved, or never linked)",
            event_ref(&name, &event.event_id)
        )));
    }
    let body = a
        .body
        .as_deref()
        .filter(|b| !b.trim().is_empty())
        .unwrap_or("resolved");
    let reply_id = append_event_locked(
        state,
        &brain,
        &session,
        StoreClass::Blocker,
        body,
        &[],
        event.agent_id.as_deref(),
        Some(item_id),
        Some(&event.event_id),
    )?;
    let flipped = brain
        .partition
        .ledger()
        .resolve_blocker(item_id, &event.event_id)?;
    if !flipped {
        return Err(refuse(format!(
            "bus resolve: blocker {} lost its gate row before the flip",
            event_ref(&name, &event.event_id)
        )));
    }
    Ok(json!({
        "ref": event_ref(&name, &event.event_id),
        "resolved": true,
        "reply_ref": event_ref(&name, &reply_id),
    }))
}

/// pin{event_id, title?, body?} (M2): the ONLY event→knowledge
/// promotion. Creates exactly one decision record in the SAME
/// space brain citing the event (`space:events:<id>`, resolved
/// through the ordinary evidence path — live or archived), via
/// the shared learn-core publish. Crash-pairing: the `bus_pins`
/// row, carrying the pre-minted decision entity, is written
/// BEFORE the knowledge publish; a retry finds the row and either
/// returns the original decision (published) or completes the
/// SAME entity (half-pin) — never a second decision. A pin whose
/// decision was later forgotten refuses loudly: there is no
/// unpin verb, decisions are relearned/forgotten ordinarily and
/// the row then dangles by design (accepted v1 limit).
async fn pin(state: &AppState, session_id: &str, a: BusArgs) -> Result<Value> {
    let brain_name = a
        .brain
        .as_deref()
        .ok_or_else(|| refuse("bus pin requires brain"))?;
    let event_id = a
        .event_id
        .as_deref()
        .ok_or_else(|| refuse("bus pin requires event_id"))?;
    let name = parse_name(state, brain_name)?;
    let brain = state.brain(&name).await?;
    if let PartitionKind::Bundle { space } = brain.partition.partition_kind()? {
        return Err(refuse(format!(
            "bus pin: {name} is a bundle of space {space} — pins cite \
             space-owned evidence only; pin in {space}"
        )));
    }
    let session = state.session(session_id);
    let _guard = brain.write_lock().await;
    let event = brain
        .partition
        .bus()
        .get(event_id)?
        .ok_or_else(|| refuse(format!("bus pin: no event {event_id:?} in {name}")))?;
    let ev_ref = event_ref(&name, &event.event_id);

    // The pairing decides: an existing row whose decision is live
    // IS the answer for every retry, from any session.
    let paired = brain.partition.bus().get_pin(&event.event_id)?;
    if let Some(pin) = &paired {
        match brain.partition.resolve(&pin.decision_entity)? {
            Some(shadow) if !shadow.tombstoned => {
                return Ok(json!({
                    "ref": record_ref(&name, &pin.decision_entity),
                    "event_ref": ev_ref,
                }));
            }
            Some(_) => {
                return Err(refuse(format!(
                    "bus pin: {ev_ref} is pinned to {} which was forgotten — \
                     the pin row dangles loudly rather than re-minting \
                     (there is no unpin; decisions are relearned/forgotten \
                     by the ordinary verbs)",
                    record_ref(&name, &pin.decision_entity)
                )));
            }
            None => {} // half-pin: fall through and complete THAT entity.
        }
    }

    let title = a
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .map(str::to_string)
        .or_else(|| {
            event
                .body
                .lines()
                .next()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
        })
        .ok_or_else(|| {
            refuse("bus pin: the event body has no first line for a title; pass title")
        })?;
    let body = a.body.clone().unwrap_or_else(|| event.body.clone());
    // Title gate BEFORE the pin row: a refused pin leaves no row.
    if let Some(holder) = super::learn::title_holder(&brain, &title).await? {
        return Err(super::learn::title_taken(&title, &name, &holder));
    }
    let mut evidence = vec![brain_core::record::Evidence {
        etype: brain_core::record::EvidenceType::Record,
        reference: ev_ref.clone(),
        note: None,
        expect: None,
        interactive_ok: false,
    }];
    let verdict = check_standards(Kind::Decision, &body, &evidence, false)?;
    resolve_record_evidence(state, &mut evidence, &verdict.record_pointers).await?;

    // Pair first, publish second: from here a crash leaves a
    // discoverable half-pin the next pin completes, above.
    let entity_id = match &paired {
        Some(pin) => pin.decision_entity.clone(),
        None => {
            let minted = ulid::Ulid::new().to_string();
            brain
                .partition
                .bus()
                .put_pin_if_absent(
                    &event.event_id,
                    name.as_str(),
                    &minted,
                    session.agent_id.as_deref(),
                    &now_ts(),
                )?
                .decision_entity
        }
    };
    super::learn::publish_new_record(
        state,
        session_id,
        &session,
        &brain,
        super::learn::NewRecord {
            entity_id: entity_id.clone(),
            title,
            body,
            kind: Kind::Decision,
            kind_name: "decision".to_string(),
            tier: "learned".to_string(),
            topics: event.tags.clone(),
            tags: vec![],
            confidence: 0.7,
            needs_evidence: verdict.needs_evidence,
            evidence,
            links: vec![],
            query: None,
        },
    )
    .await?;
    Ok(json!({
        "ref": record_ref(&name, &entity_id),
        "event_ref": ev_ref,
    }))
}
