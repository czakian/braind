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
//! a different payload refuses. There is no second dedupe. A refusal
//! that may pass on its own (rate caps, a busy or failing store)
//! stores nothing, so the same id retries the append.

use brain_store::partition::PartitionKind;
use brain_store::{EventClass as StoreClass, NewEvent, ReceiptClaim};
use sha2::{Digest, Sha256};

use super::*;
use crate::bus::{BusError, EventSource, InboxDigest, InboxItem};

pub(super) fn tools() -> Vec<Tool> {
    vec![tool!(
        "bus",
        "Event bus: publish/inbox/ack/read_ack/digest/delegate/resolve/pin; publishing is queued durably, pulled by owner-labeled sessions, never pushed.",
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
    /// Inbox page (never advances the cursor); truncated/remaining report what it left.
    Inbox,
    /// Advance the cursor over event_ids.
    Ack,
    /// Mark read (never advances the cursor).
    ReadAck,
    /// Bounded unacked summary.
    Digest,
    // Creates a docket item + its delegation-class event (M3, item 42);
    // claim/propose/accept it via plan.
    /// Create a delegation.
    Delegate,
    /// Resolve a blocker + thread a reply.
    Resolve,
    /// Promote one event to one decision record.
    Pin,
    /// N3 wake diagnostics: adapter outcomes for this session (never ack evidence).
    WakeDiag,
    /// Subscribe/join: replace subscriptions (incl. `group:<name>=<filter>`) and join groups.
    Subscribe,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BusArgs {
    /// The operation.
    op: BusOp,
    // publish/resolve/pin: the brain whose log holds the event. Events
    // are space-owned rows: in a bundle brain, use its space (a plain
    // brain is its own space). The sender is stamped from session
    // registration (null when unregistered).
    #[serde(default)]
    /// publish/resolve/pin: log-owning brain (its space).
    brain: Option<String>,
    // Publish classes: chat | blocker | owner_question. blocker
    // requires item_id (links its gate row); owner_question requires
    // recipient_agent_id (an agent_id or 'owner'). delegation is minted
    // by delegate; completion/presence_delta are daemon-emitted. An
    // answer is a publish with reply_to set; its class echoes the
    // parent's.
    #[serde(default)]
    /// publish: chat|blocker|owner_question.
    class: Option<String>,
    #[serde(default)]
    /// publish: body. pin: decision body. resolve: reply body.
    body: Option<String>,
    #[serde(default)]
    /// resolve/pin: the event id acted on.
    event_id: Option<String>,
    // pin: the decision title (default: the event body's first line; a
    // pin retry returns the original decision). delegate: the new
    // docket item's title.
    #[serde(default)]
    /// pin/delegate: title.
    title: Option<String>,
    #[serde(default)]
    /// publish: subscription tags.
    tags: Vec<String>,
    // Routing only, never confidentiality.
    #[serde(default)]
    /// publish: recipient agent_id or 'owner'.
    recipient_agent_id: Option<String>,
    #[serde(default)]
    /// publish: ledger item id joined.
    item_id: Option<i64>,
    #[serde(default)]
    /// publish: event_id answered.
    reply_to: Option<String>,
    // Caller-chosen durable receipt key: a retry with the same id and
    // payload replays the original ref (one event).
    #[serde(default)]
    /// publish: dedupe receipt key.
    request_id: Option<String>,
    #[serde(default)]
    /// ack/read_ack: event ids from inbox.
    event_ids: Vec<String>,
    #[serde(default)]
    /// inbox: page size (default 50, max 500).
    limit: Option<usize>,
    // ── delegate (M3, item 42) ──
    #[serde(default)]
    /// delegate: agent (exclusive with to_persona).
    to_agent_id: Option<String>,
    // Addressed by persona: carried as a persona/<slug> tag, claimable
    // by any subscriber of it.
    #[serde(default)]
    /// delegate: persona addressed.
    to_persona: Option<String>,
    // The item this delegation hops from; the new item's hop_count is
    // its + 1.
    #[serde(default)]
    /// delegate: source item id.
    from_item: Option<i64>,
    #[serde(default)]
    /// delegate: assignment text.
    description: Option<String>,
    // Intended claim mode (stored on the item; an explicit plan claim
    // mode wins).
    #[serde(default)]
    /// delegate: read | ask | edit.
    mode: Option<String>,
    #[serde(default)]
    /// delegate: gate agent (default: delegator).
    gate_agent_id: Option<String>,
    #[serde(default)]
    /// delegate: item_type (default delegation).
    item_type: Option<String>,
    #[serde(default)]
    /// ack: settlement target (`group:<name>`); absent = legacy ack.
    target: Option<String>,
    #[serde(default)]
    /// ack: assignment generation for a group delivery.
    generation: Option<u64>,
    // Optional only in the schema: an omitted set is refused, so a
    // call that forgot it can never clear the stored one.
    #[serde(default)]
    /// subscribe: required; replaces the stored set (brain/prefix or `group:<name>=<filter>`), [] clears.
    subscriptions: Option<Vec<String>>,
}

fn bus_err(e: BusError) -> ToolError {
    refuse(e.to_string())
}

fn need<T>(v: Option<T>, what: &str) -> Result<T> {
    v.ok_or_else(|| refuse(format!("bus publish requires {what}")))
}

fn item_json(item: &InboxItem) -> Value {
    let mut v = json!({
        "ref": item.follow_ref,
        "event_id": item.event_id,
        "class": item.class.as_str(),
        "from": item.from,
        "item_ref": item.item_ref,
        "preview": item.preview.text(),
        "preview_truncated": item.preview.truncated(),
        "state": item.state.as_str(),
        "at": item.at,
    });
    if let Some(t) = &item.settlement_target {
        v["settlement_target"] = json!(t);
        v["generation"] = json!(item.generation);
    }
    v
}

fn digest_json(digest: &InboxDigest) -> Value {
    let mut counts = serde_json::Map::new();
    for (class, n) in digest.counts() {
        counts.insert(class.as_str().to_string(), json!(n));
    }
    let mut v = json!({
        "counts": counts,
        "items": digest.items().iter().map(item_json).collect::<Vec<_>>(),
        "truncated": digest.truncated(),
    });
    if !digest.notices().is_empty() {
        v["notices"] = json!(digest.notices());
    }
    v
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
        BusOp::Delegate => delegate(state, session_id, a).await,
        BusOp::Inbox => {
            let limit = a.limit.unwrap_or(INBOX_DEFAULT).clamp(1, INBOX_MAX);
            let page = state
                .inbox_page_with_remaining(session_id, limit)
                .await
                .map_err(bus_err)?;
            Ok(json!({
                "items": page.items.iter().map(item_json).collect::<Vec<_>>(),
                "truncated": page.remaining > 0,
                "remaining": page.remaining,
            }))
        }
        BusOp::Ack => {
            if a.event_ids.is_empty() {
                return Err(refuse("bus ack requires event_ids"));
            }
            if a.target.is_some() || a.generation.is_some() {
                state
                    .ack_targeted(
                        session_id,
                        crate::bus::TargetedAck {
                            event_ids: a.event_ids.clone(),
                            target: a.target.clone(),
                            generation: a.generation,
                        },
                    )
                    .await
                    .map_err(bus_err)?;
            } else {
                EventSource::ack(state, session_id, &a.event_ids)
                    .await
                    .map_err(bus_err)?;
            }
            Ok(json!({ "acked": a.event_ids }))
        }
        BusOp::Subscribe => {
            let subscriptions = a
                .subscriptions
                .ok_or_else(|| refuse("bus subscribe requires subscriptions (pass [] to clear)"))?;
            // Refusal-at-subscribe: validate syntax and group scope
            // BEFORE any durable subscription state is written, so a
            // refused subscribe leaves the stored set untouched.
            state
                .precheck_subscriptions(&subscriptions)
                .map_err(bus_err)?;
            state
                .set_subscriptions(session_id, subscriptions.clone())
                .map_err(|e| refuse(e.to_string()))?;
            let (groups, joins) = state
                .ensure_group_membership_at_tail_joins(session_id)
                .await
                .map_err(bus_err)?;
            let names: Vec<String> = groups
                .iter()
                .filter_map(|s| match &s.mode {
                    brain_store::DeliveryMode::Group(n) => Some(n.clone()),
                    _ => None,
                })
                .collect();
            state.leave_unsubscribed_groups(session_id, &names);
            // A11 on the wire: a (re)created ephemeral group starts
            // at the live tail — no backlog replay — stated per group.
            let starts_at_live_tail: serde_json::Map<String, Value> = joins
                .iter()
                .map(|(n, j)| (n.clone(), json!(j.starts_at_live_tail)))
                .collect();
            Ok(json!({ "subscriptions": subscriptions, "groups": names,
                        "starts_at_live_tail": starts_at_live_tail }))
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
            // Explicit pull: [bus] bounds, never the seam clamp.
            let digest = state.pull_digest(session_id).await.map_err(bus_err)?;
            Ok(digest_json(&digest))
        }
        BusOp::Resolve => resolve(state, session_id, a).await,
        BusOp::Pin => pin(state, session_id, a).await,
        BusOp::WakeDiag => {
            let recs = state.wake_outcomes_for(session_id);
            let mut counters = serde_json::Map::new();
            for r in &recs {
                let key = r.outcome.as_str().to_string();
                let n = counters.get(&key).and_then(|v| v.as_u64()).unwrap_or(0);
                counters.insert(key, json!(n + 1));
            }
            Ok(json!({
                "wake_mode": state.config.bus.wake.as_str(),
                "counters": Value::Object(counters),
                "outcomes": recs.iter().map(|r| json!({
                    "event_id": r.event_id, "delivery_id": r.delivery_id,
                    "incarnation": r.incarnation, "outcome": r.outcome.as_str(),
                    "reason": r.reason, "adapter": r.adapter,
                })).collect::<Vec<_>>(),
            }))
        }
    }
}

async fn publish(state: &AppState, session_id: &str, a: BusArgs) -> Result<Value> {
    let brain_name = need(a.brain.as_deref(), "brain")?;
    let class_name = need(a.class.as_deref(), "class")?;
    let body = need(a.body, "body")?;
    // The class gate runs before any receipt or store write: a
    // refusal never consumes the caller's request_id.
    let caller_class =
        StoreClass::parse(class_name).map_err(|e| refuse(format!("bus publish: {e}")))?;
    let mut class = caller_class;
    match class {
        StoreClass::Chat | StoreClass::Blocker | StoreClass::OwnerQuestion => {}
        StoreClass::Delegation => {
            return Err(refuse(
                "bus publish class \"delegation\" is not publishable: delegation is created by the bus delegate op (M3), never published directly",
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
    // Completion commits before the caller sees the result, for a
    // refusal the request itself decides too, so the retry replays
    // the same outcome instead of re-deciding. A passing refusal
    // wrote nothing and releases the claim, so the same id retries.
    if let Some(key) = &receipt_key {
        if matches!(&outcome, Err(ToolError::Store(e)) if e.is_transient()) {
            // A claim that cannot be released reads as indeterminate
            // on retry; the caller still gets the refusal itself.
            if let Err(e) = state.registry.receipt_release(session_id, key) {
                tracing::warn!(error = %e, "could not release a refused publish receipt");
            }
            return outcome;
        }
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
    let stored = brain
        .partition
        .bus()
        .append_with_caps_now(&ev, &state.config.bus.caps())?;
    Ok(stored.event_id)
}

// ── delegate (M3, item 42) ───────────────────────────────────────────
//
// A delegation is a SPACE docket item + a delegation-class addressed
// event. Creation order under the space write lock is frozen: the
// ITEM first, then its item_refs wiring to the (derived) event id,
// then the EVENT LAST — a subscriber can never see an event whose
// item does not exist, and a crash between item and event leaves an
// open delegation item that `plan list` surfaces. The request_id
// retry is the heal: it FIRST scans the brain's items for
// `data.request_id` (the frozen dedupe — title matching is NOT
// dedupe), returns the original item, and completes the event
// append if it never landed. The event id is derived from the
// request_id (`source_event_id_for_version` over
// `delegate:<brain>:<request_id>`), so the retry names the very
// event the first attempt would have appended, and the store's
// append idempotency collapses any double-land to one event. No
// receipts are consumed here: the item itself is the durable record.

fn data_field<'a>(data: &'a Value, key: &str) -> Option<&'a str> {
    data.get(key).and_then(|v| v.as_str())
}

fn parse_item_data(item: &brain_store::Item) -> Value {
    serde_json::from_str(&item.data).unwrap_or_else(|_| json!({}))
}

/// The `persona/<slug>` routing tag for an unaddressed delegation:
/// the label lowercased into the brain/tag namespace (any run of
/// characters outside it becomes one `-`).
fn persona_tag(persona: &str) -> Result<String> {
    let mut slug = String::new();
    for ch in persona.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '-' | '_') {
            slug.push(ch);
        } else if ch.is_ascii_uppercase() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        return Err(refuse(format!(
            "bus delegate to_persona {persona:?} names no persona tag"
        )));
    }
    Ok(format!("persona/{slug}"))
}

fn delegate_result(
    name: &BrainName,
    item: &brain_store::Item,
    event_id: &str,
    deduplicated: bool,
) -> Value {
    json!({
        "item_ref": format!("{name}:items:{}", item.id),
        "item_id": item.id,
        "item": serde_json::to_value(item).unwrap_or(Value::Null),
        "ref": Pointer::row(
            name.clone(),
            brain_store::collections::EVENTS,
            event_id.to_string(),
        )
        .to_string(),
        "event_id": event_id,
        "hop_count": item.hop_count,
        "deduplicated": deduplicated,
    })
}

async fn delegate(state: &AppState, session_id: &str, a: BusArgs) -> Result<Value> {
    let brain_name = a
        .brain
        .as_deref()
        .ok_or_else(|| refuse("bus delegate requires brain"))?;
    let title = a
        .title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| refuse("bus delegate requires a non-empty title"))?
        .to_string();
    let mode = a
        .mode
        .as_deref()
        .ok_or_else(|| refuse("bus delegate requires mode (read | ask | edit)"))?
        .to_string();
    if !brain_store::ledger::MODES.contains(&mode.as_str()) {
        return Err(refuse(format!(
            "bus delegate mode {mode:?} is not one of read | ask | edit"
        )));
    }
    if a.to_agent_id.is_some() && a.to_persona.is_some() {
        return Err(refuse(
            "bus delegate takes to_agent_id or to_persona, not both",
        ));
    }
    if a.request_id.as_deref() == Some("") {
        return Err(refuse("bus delegate request_id must be non-empty"));
    }
    let mut tags = a.tags.clone();
    if let Some(persona) = &a.to_persona {
        let tag = persona_tag(persona)?;
        if !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    let description = a.description.clone().unwrap_or_default();

    let name = parse_name(state, brain_name)?;
    let brain = state.brain(&name).await?;
    if let PartitionKind::Bundle { space } = brain.partition.partition_kind()? {
        return Err(refuse(format!(
            "bus delegate: {name} is a bundle of space {space} — delegations are \
             space-owned; delegate into {space} directly"
        )));
    }
    // One request-time session snapshot: the delegator (sender stamp
    // + who the completion is addressed back to) and the ledger actor.
    let session = state.session(session_id);
    let delegator_agent_id = session.agent_id.clone();
    let gate_agent_id = a
        .gate_agent_id
        .clone()
        .or_else(|| delegator_agent_id.clone());
    let actor = origin_json(state, session_id, &session);

    let event_id = match &a.request_id {
        Some(request_id) => {
            brain_store::bus::source_event_id_for_version(&format!("delegate:{name}:{request_id}"))
        }
        None => ulid::Ulid::new().to_string(),
    };
    let event_ref = Pointer::row(
        name.clone(),
        brain_store::collections::EVENTS,
        event_id.clone(),
    )
    .to_string();

    let _guard = brain.write_lock().await;
    reconcile_if_dirty(state, &brain).await;

    // The frozen dedupe runs FIRST: an item in this brain whose
    // data.request_id matches IS this delegation, whatever the
    // retry's other fields say.
    if let Some(request_id) = &a.request_id {
        let existing = brain
            .partition
            .ledger()
            .list(&ItemFilter::default())?
            .into_iter()
            .find(|i| data_field(&parse_item_data(i), "request_id") == Some(request_id.as_str()));
        if let Some(item) = existing {
            let data = parse_item_data(&item);
            ensure_event_ref(&brain, &item, &event_ref, &actor)?;
            if brain.partition.bus().get(&event_id)?.is_none() {
                let _ = project_deferred(
                    state,
                    &brain,
                    &crate::projection::item_ref(item.id),
                    Some(&item.projection_text()),
                )
                .await;
                // The ORIGINAL call's tags: its explicit ones (stored
                // in data at creation) plus the persona tag, exactly
                // as the first append would have carried them.
                let mut heal_tags: Vec<String> = data
                    .get("tags")
                    .and_then(|t| t.as_array())
                    .map(|t| {
                        t.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(persona) = data_field(&data, "to_persona") {
                    let tag = persona_tag(persona)?;
                    if !heal_tags.contains(&tag) {
                        heal_tags.push(tag);
                    }
                }
                append_delegation(
                    state,
                    &brain,
                    &event_id,
                    data_field(&data, "delegator_agent_id").map(str::to_string),
                    data_field(&data, "to_agent_id").map(str::to_string),
                    heal_tags,
                    &item,
                )?;
            }
            let fresh = brain.partition.ledger().get(item.id)?.item;
            return Ok(delegate_result(&name, &fresh, &event_id, true));
        }
    }

    let hop_count = match a.from_item {
        Some(from) => brain.partition.ledger().get(from)?.item.hop_count + 1,
        None => 0,
    };
    let mut data = serde_json::Map::new();
    if let Some(request_id) = &a.request_id {
        data.insert("request_id".into(), json!(request_id));
    }
    if let Some(delegator) = &delegator_agent_id {
        data.insert("delegator_agent_id".into(), json!(delegator));
    }
    if let Some(to) = &a.to_agent_id {
        data.insert("to_agent_id".into(), json!(to));
    }
    if let Some(persona) = &a.to_persona {
        data.insert("to_persona".into(), json!(persona));
    }
    // The caller's explicit routing tags are part of the original
    // call's event intent: recovery (the request_id retry that
    // completes a missing event) replays them (item 64 F9).
    if !a.tags.is_empty() {
        data.insert("tags".into(), json!(a.tags));
    }
    if let Some(from) = a.from_item {
        data.insert("from_item".into(), json!(from));
    }
    data.insert("mode".into(), json!(mode));
    if let Some(gate) = &gate_agent_id {
        data.insert("gate_agent_id".into(), json!(gate));
    }

    let item = brain.partition.ledger().add(
        &brain_store::ledger::NewItem {
            item_type: a.item_type.clone().unwrap_or_else(|| "delegation".into()),
            title,
            description,
            priority: 0,
            requires: Vec::new(),
            data: Some(Value::Object(data).to_string()),
            hop_count,
            emit: None,
        },
        &actor,
    )?;
    ensure_event_ref(&brain, &item, &event_ref, &actor)?;
    // A KEYED call keeps its item across an append refusal: the
    // request_id retry finds it and completes the event (recovery
    // below), so it is projected up front. An UNKEYED call has no
    // retry identity, so a refusal must leave nothing behind —
    // projection waits until the event has landed.
    let keyed = a.request_id.is_some();
    if keyed {
        let _ = project_deferred(
            state,
            &brain,
            &crate::projection::item_ref(item.id),
            Some(&item.projection_text()),
        )
        .await;
    }
    // The event lands LAST.
    if let Err(refused) = append_delegation(
        state,
        &brain,
        &event_id,
        delegator_agent_id,
        a.to_agent_id.clone(),
        tags,
        &item,
    ) {
        if !keyed {
            // Item 64 F9: roll the unkeyed creation back, or an
            // ordinary retry after a capacity refusal would create
            // a SECOND task for the same delegation.
            if let Err(e) = brain.partition.ledger().retract_unstarted(item.id) {
                tracing::warn!(item = item.id, error = %e, "could not retract the item of a refused unkeyed delegation");
            }
        }
        return Err(refused);
    }
    if !keyed {
        let _ = project_deferred(
            state,
            &brain,
            &crate::projection::item_ref(item.id),
            Some(&item.projection_text()),
        )
        .await;
    }
    let fresh = brain.partition.ledger().get(item.id)?.item;
    Ok(delegate_result(&name, &fresh, &event_id, false))
}

/// Wire the item to its delegation event in `item_refs` (the event
/// pointer under the `record` ref type — it is a followable record
/// pointer into the space). Idempotent: the retry path re-ensures it.
fn ensure_event_ref(
    brain: &OpenBrain,
    item: &brain_store::Item,
    event_ref: &str,
    actor: &str,
) -> Result<()> {
    let detail = brain.partition.ledger().get(item.id)?;
    if detail.refs.iter().any(|r| r.r#ref == event_ref) {
        return Ok(());
    }
    brain.partition.ledger().update(
        item.id,
        &ItemUpdate {
            add_refs: vec![("record".into(), event_ref.to_string())],
            actor: actor.to_string(),
            ..Default::default()
        },
    )?;
    Ok(())
}

/// The delegation event append, under the write lock the caller
/// already holds (event LAST): addressed when a recipient is named,
/// persona-tagged when not, always joined to its item.
fn append_delegation(
    state: &AppState,
    brain: &OpenBrain,
    event_id: &str,
    sender_agent_id: Option<String>,
    recipient_agent_id: Option<String>,
    tags: Vec<String>,
    item: &brain_store::Item,
) -> Result<()> {
    let body = if item.description.trim().is_empty() {
        format!("delegation: {}", item.title)
    } else {
        format!("delegation: {}\n\n{}", item.title, item.description)
    };
    let mut ev = NewEvent::new(event_id.to_string(), StoreClass::Delegation, body);
    ev.agent_id = sender_agent_id;
    ev.recipient_agent_id = recipient_agent_id;
    ev.item_id = Some(item.id);
    ev.tags = tags;
    brain
        .partition
        .bus()
        .append_with_caps_now(&ev, &state.config.bus.caps())?;
    Ok(())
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
                let version = &shadow.current_version_id;
                let rows = brain
                    .knowledge
                    .fetch_records(std::slice::from_ref(version))
                    .await?;
                let decision = rows
                    .first()
                    .ok_or_else(|| refuse(format!("version {version} vanished")))?;
                let unembedded = brain.knowledge.version_chunk_count(version).await?
                    - brain.knowledge.searchable_chunk_count(version).await?;
                return Ok(pin_reply(
                    &name,
                    &pin.decision_entity,
                    &ev_ref,
                    decision.needs_evidence,
                    unembedded,
                ));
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
    let grounding = ground_evidence(state, "learned", &verdict, &mut evidence, 0.7).await?;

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
    let published = super::learn::publish_new_record(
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
            confidence: grounding.confidence,
            needs_evidence: grounding.needs_evidence,
            evidence,
            links: vec![],
            query: None,
        },
    )
    .await?;
    Ok(pin_reply(
        &name,
        &entity_id,
        &ev_ref,
        grounding.needs_evidence,
        published.unembedded_chunks,
    ))
}

/// What a pin reports, on the call that publishes and on every retry.
fn pin_reply(
    name: &BrainName,
    entity_id: &str,
    event_ref: &str,
    needs_evidence: bool,
    unembedded_chunks: usize,
) -> Value {
    json!({
        "ref": record_ref(name, entity_id),
        "event_ref": event_ref,
        "needs_evidence": needs_evidence,
        "search": super::learn::search_state(unembedded_chunks),
        "unembedded_chunks": unembedded_chunks,
    })
}
