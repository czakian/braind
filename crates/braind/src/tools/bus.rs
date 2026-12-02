//! bus — the event-bus write/pull surface (plan/braind-next item
//! 40, M1; the ratified twelfth verb). Delivery semantics are E5's
//! daemon API (`crate::bus`): `inbox` pages never advance the
//! cursor, `ack` is the only advance, `read_ack` records read state
//! without advancing, `digest` is the bounded unacked summary.
//! This module is only the wire shape over that API plus the one
//! write: `publish` appends a chat DIRECTLY into the target brain's
//! own log under its write lock (chat is space-born; the outbox is
//! for source transitions, E3). Other classes refuse in M1 naming
//! the slice that owns them — blocker is M2, delegation is M3, and
//! completion/presence_delta are daemon-emitted, never published.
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
        "The event bus: publish a chat event into a brain's log (chat only in this slice; blocker and delegation arrive in later slices), pull your session's unacked inbox (a page never advances the replay cursor), ack event_ids to advance it, read_ack to mark read without advancing, and digest for the bounded unacked summary. publish takes an optional request_id: a retry with the same id and payload replays the original ref — one event. Events are space-owned rows: a bundle brain refuses, publish to its space (a plain brain is its own space). The sender is stamped from session registration (null when unregistered); recipient_agent_id is routing, not confidentiality.",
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
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BusArgs {
    /// The operation.
    op: BusOp,
    #[serde(default)]
    /// publish: the brain whose log receives the event (its space).
    brain: Option<String>,
    #[serde(default)]
    /// publish: the event class — chat | blocker | owner_question | delegation | completion | presence_delta. Only chat publishes in this slice; blocker arrives in M2, delegation in M3.
    class: Option<String>,
    #[serde(default)]
    /// publish: the event body (bounded by the bus body cap).
    body: Option<String>,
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
            // Explicit pull: [bus] bounds, never the seam clamp.
            let digest = state.pull_digest(session_id).await.map_err(bus_err)?;
            Ok(digest_json(&digest))
        }
    }
}

async fn publish(state: &AppState, session_id: &str, a: BusArgs) -> Result<Value> {
    let brain_name = need(a.brain.as_deref(), "brain")?;
    let class_name = need(a.class.as_deref(), "class")?;
    let body = need(a.body, "body")?;
    // The class gate runs before any receipt or store write: an
    // M2/M3 refusal never consumes the caller's request_id.
    let class = StoreClass::parse(class_name).map_err(|e| refuse(format!("bus publish: {e}")))?;
    if class != StoreClass::Chat {
        let phase = match class {
            StoreClass::Blocker | StoreClass::OwnerQuestion => {
                "blocker/owner_question arrive in M2"
            }
            StoreClass::Delegation => "delegation arrives in M3",
            StoreClass::Completion | StoreClass::PresenceDelta => {
                "completion/presence_delta are daemon-emitted, never published"
            }
            StoreClass::Chat => unreachable!("chat handled above"),
        };
        return Err(refuse(format!(
            "bus publish class {:?} is not publishable in M1 (chat only): {phase}",
            class.as_str()
        )));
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

    // T2b receipts, claimed under a namespaced key just before the
    // append (see the module docs). The claim precedes the effect,
    // so a crash in between leaves the indeterminate signal the
    // transport layer leaves — never a repeatable request.
    let receipt_key = a.request_id.as_ref().map(|id| format!("bus:{id}"));
    if let (Some(key), Some(request_id)) = (&receipt_key, &a.request_id) {
        let hash = publish_hash(
            &name,
            class,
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

    let appended = append_chat(
        state,
        &brain,
        &session,
        &body,
        &a.tags,
        a.recipient_agent_id.as_deref(),
        a.item_id,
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
/// oversize/rate refusals are the store's).
#[allow(clippy::too_many_arguments)]
async fn append_chat(
    state: &AppState,
    brain: &OpenBrain,
    session: &Session,
    body: &str,
    tags: &[String],
    recipient_agent_id: Option<&str>,
    item_id: Option<i64>,
    reply_to: Option<&str>,
) -> Result<String> {
    let mut ev = NewEvent::new(ulid::Ulid::new().to_string(), StoreClass::Chat, body);
    ev.agent_id = session.agent_id.clone();
    ev.recipient_agent_id = recipient_agent_id.map(str::to_string);
    ev.item_id = item_id;
    ev.reply_to = reply_to.map(str::to_string);
    ev.tags = tags.to_vec();
    let _guard = brain.write_lock().await;
    let stored = brain.partition.bus().append_with_caps(
        &ev,
        &state.config.bus.caps(),
        chrono::Utc::now(),
    )?;
    Ok(stored.event_id)
}
