//! The ledger (DESIGN-v1 §6): exact operational state — items, the
//! dependency DAG, append-only events, and the task↔artifact refs that
//! wire code to the task deterministically. Readiness is DERIVED (deps
//! done), never stored.

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;

use crate::bus::{insert_outbox_tx, validate_emit, OutboxEmit};
use crate::error::{Result, StoreError};
use crate::partition::Partition;

/// The CLOSED status list. `awaiting_review` (D1 docket) is a real
/// status — filters and CAS guards may name it — but only
/// [`Ledger::transition`] may SET it (or leave it); [`Ledger::update`]
/// refuses both directions.
pub const STATUSES: &[&str] = &[
    "open",
    "in_progress",
    "blocked",
    "awaiting_review",
    "done",
    "dropped",
];
pub const MODES: &[&str] = &["read", "ask", "edit"];
pub const REF_TYPES: &[&str] = &["commit", "record", "file"];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Item {
    pub id: i64,
    pub item_type: String,
    pub title: String,
    pub description: String,
    pub status: String,
    pub priority: i64,
    /// JSON escape hatch until a field earns a column. Stored as text,
    /// SERIALIZED as the JSON value it holds (never a double-encoded
    /// string) — a row that somehow holds non-JSON degrades to a string.
    #[serde(serialize_with = "json_text")]
    pub data: String,
    pub created_at: String,
    pub updated_at: String,
    // Docket (D1, schema v6): written ONLY by `Ledger::transition`.
    // The epoch is concurrency integrity — a proposal binds the
    // epoch it was made under, so a re-claim invalidates it — never
    // an authorization check (trusted-local). Serialized ONLY once
    // set: D1 adds no wire ops, so an item the docket never touched
    // keeps its pre-D1 result bytes exactly.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim_agent_id: Option<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub claim_epoch: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lease_until: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gate_agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub hop_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal_epoch: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal_evidence_json: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal_checklist_digest: Option<String>,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemEvent {
    pub at: String,
    pub actor: String,
    pub from_status: Option<String>,
    pub to_status: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemRef {
    pub ref_type: String,
    pub r#ref: String,
    pub at: String,
}

impl Item {
    /// The text an item's projection embeds (§6): its STABLE fields — the
    /// title, then the description when there is one. Volatile fields
    /// (status, priority, data) are never embedded, so a status flip costs
    /// no re-embed; the title always is, so an item added with a title
    /// alone is still findable.
    pub fn projection_text(&self) -> String {
        let description = self.description.trim();
        if description.is_empty() {
            self.title.clone()
        } else {
            format!("{}\n\n{description}", self.title)
        }
    }
}

/// How much of an item's history [`Ledger::get`] returns.
const EVENT_PAGE: usize = 20;

/// The dispatch contract (§6): everything an assignment is, fetched exact.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemDetail {
    #[serde(flatten)]
    pub item: Item,
    pub requires: Vec<i64>,
    pub refs: Vec<ItemRef>,
    /// The newest [`EVENT_PAGE`] events, newest first.
    pub events: Vec<ItemEvent>,
    /// Serialized, with `events_total`, only when `events` is a cut of
    /// a longer history.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub events_truncated: bool,
    /// How many events the item has in all, when `events` is cut.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub events_total: Option<usize>,
}

#[derive(Debug, Default, Clone)]
pub struct ItemUpdate {
    pub status: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub priority: Option<i64>,
    pub data: Option<String>,
    pub add_refs: Vec<(String, String)>,
    pub note: Option<String>,
    /// Optional CAS guard (§11): the update refuses unless the current
    /// status matches — for transitions that must not race.
    pub expect_status: Option<String>,
    pub actor: String,
    /// The registered agent_id of the caller, when it has one. A held
    /// claim's HOLDER (this equals `claim_agent_id`) may pause and
    /// resume its own work (`in_progress` <-> `blocked`) by plain
    /// update; nobody else, and no other move, bypasses the docket
    /// ops (item 72). Addressing, not authorization — the same
    /// trusted-local stance as the claim stamp itself.
    pub holder_agent_id: Option<String>,
    /// E3 outbox emission (item 26): written as a `bus_outbox` row in
    /// this update's ONE transaction, and ONLY when the update is a
    /// real status transition (`status` present and different) — the
    /// v1 closed emit list is transitions, so a same-status rewrite
    /// or a field-only update emits nothing however this is set.
    /// `None` (the default) is byte-identical legacy behavior.
    pub emit: Option<OutboxEmit>,
}

#[derive(Debug, Default, Clone)]
pub struct ItemFilter {
    pub item_type: Option<String>,
    pub status: Option<String>,
    /// Derived readiness: open items whose every dependency is done.
    pub ready: bool,
}

/// The frontier (§6): open, with every dependency done — appended to a
/// query over `items i`.
pub(crate) const FRONTIER_CLAUSE: &str = " AND i.status = 'open'
      AND NOT EXISTS (SELECT 1 FROM item_deps d JOIN items r ON r.id = d.requires_id
                      WHERE d.item_id = i.id AND r.status <> 'done')";

/// Emit stored JSON text as the value it encodes.
fn json_text<S: serde::Serializer>(text: &str, ser: S) -> std::result::Result<S::Ok, S::Error> {
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(v) => v.serialize(ser),
        Err(_) => ser.serialize_str(text),
    }
}

pub(crate) fn check_status(s: &str) -> Result<()> {
    if STATUSES.contains(&s) {
        Ok(())
    } else {
        Err(StoreError::UnknownVocab {
            what: "status",
            value: s.to_string(),
            expected: "open | in_progress | blocked | awaiting_review | done | dropped",
        })
    }
}

fn check_ref_type(s: &str) -> Result<()> {
    if REF_TYPES.contains(&s) {
        Ok(())
    } else {
        Err(StoreError::UnknownVocab {
            what: "ref_type",
            value: s.to_string(),
            expected: "commit | record | file",
        })
    }
}

fn row_to_item(r: &rusqlite::Row<'_>) -> rusqlite::Result<Item> {
    Ok(Item {
        id: r.get(0)?,
        item_type: r.get(1)?,
        title: r.get(2)?,
        description: r.get(3)?,
        status: r.get(4)?,
        priority: r.get(5)?,
        data: r.get(6)?,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
        claim_agent_id: r.get(9)?,
        claim_epoch: r.get(10)?,
        lease_until: r.get(11)?,
        mode: r.get(12)?,
        gate_agent_id: r.get(13)?,
        worktree: r.get(14)?,
        hop_count: r.get(15)?,
        proposal_epoch: r.get(16)?,
        proposal_evidence_json: r.get(17)?,
        proposal_checklist_digest: r.get(18)?,
    })
}

const ITEM_COLS: &str = "id, item_type, title, description, status, priority, data, \
    created_at, updated_at, claim_agent_id, claim_epoch, lease_until, mode, \
    gate_agent_id, worktree, hop_count, proposal_epoch, proposal_evidence_json, \
    proposal_checklist_digest";

fn get_item_tx(conn: &Connection, id: i64) -> Result<Option<Item>> {
    Ok(conn
        .query_row(
            &format!("SELECT {ITEM_COLS} FROM items WHERE id = ?1"),
            params![id],
            row_to_item,
        )
        .optional()?)
}

/// Would adding edge `item -> requires` close a cycle? True iff `item` is
/// reachable FROM `requires` along existing dependency edges.
fn creates_cycle(conn: &Connection, item: i64, requires: i64) -> Result<bool> {
    if item == requires {
        return Ok(true);
    }
    let mut stack = vec![requires];
    let mut seen = std::collections::HashSet::new();
    let mut stmt = conn.prepare("SELECT requires_id FROM item_deps WHERE item_id = ?1")?;
    while let Some(cur) = stack.pop() {
        if !seen.insert(cur) {
            continue;
        }
        let next: Vec<i64> = stmt
            .query_map(params![cur], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for n in next {
            if n == item {
                return Ok(true);
            }
            stack.push(n);
        }
    }
    Ok(false)
}

/// Everything a new item is (grouped so the call sites stay readable and
/// clippy's argument budget stays intact).
#[derive(Debug, Default, Clone)]
pub struct NewItem {
    pub item_type: String,
    pub title: String,
    pub description: String,
    pub priority: i64,
    pub requires: Vec<i64>,
    pub data: Option<String>,
    /// Delegation depth at creation (M3, item 42): a delegation made
    /// FROM another item carries that item's `hop_count + 1`. The
    /// column exists since D1 and claim refuses at the configured
    /// max; creation is where the chain increments. `0` (the
    /// default) is every non-delegation item ever written.
    pub hop_count: i64,
    /// E3 outbox emission (item 26): written as a `bus_outbox` row in
    /// this add's ONE transaction, with the payload's `item_id`
    /// filled from the id the add assigns. `None` (the default) is
    /// byte-identical legacy behavior.
    pub emit: Option<OutboxEmit>,
}

/// One docket checklist row (D1). The proposal digest binds exactly
/// `(idx, done, text)` — never `updated_at`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChecklistEntry {
    pub idx: i64,
    pub text: String,
    pub done: bool,
    pub updated_at: String,
}

/// One row of the frozen docket transition table (D1). `transition`
/// is the ONLY writer of the claim/proposal columns; every variant
/// appends its `item_events` row in the same Immediate transaction.
/// Epochs are concurrency integrity only — no variant checks WHO
/// the actor is (trusted-local; claim race/gate policy is D2).
#[derive(Debug, Clone, PartialEq)]
pub enum Transition {
    /// open → in_progress: epoch + 1, lease and claim context set.
    /// `expected_epoch` is the CAS guard (D2): when `Some`, the claim
    /// lands only if the row is still open at that epoch — the loser
    /// of a race gets `StatusConflict` carrying the winner's epoch.
    /// `None` claims at whatever the current epoch is (still via the
    /// same CAS UPDATE inside the transaction).
    Claim {
        agent_id: String,
        lease_until: String,
        mode: Option<String>,
        gate_agent_id: Option<String>,
        worktree: Option<String>,
        expected_epoch: Option<i64>,
    },
    /// in_progress → open: lease and claim agent cleared, epoch kept.
    Release,
    /// in_progress → blocked: lease KEPT but expiry-inert. An
    /// `event_id` records an unresolved blocker for the item.
    Block { event_id: Option<String> },
    /// blocked → in_progress: resolves the item's blockers.
    Unblock,
    /// in_progress → awaiting_review: binds the CURRENT claim epoch
    /// (callers cannot supply it), the evidence, and the checklist
    /// digest. `evidence` is record pointers, shape-checked with
    /// `Pointer::parse` at this layer and RESOLVED by the daemon
    /// before it calls here (D2); stored as a JSON array in
    /// `proposal_evidence_json`.
    Propose { evidence: Vec<String> },
    /// awaiting_review → done: revalidates epoch + digest + no
    /// unresolved blockers, else refuses with the row untouched.
    Accept,
    /// awaiting_review → in_progress: proposal columns cleared.
    Reject,
    /// Sweep step: in_progress past lease → open with epoch + 1;
    /// blocked / awaiting_review past lease are FROZEN no-ops (the
    /// row is returned byte-identical, no event appended), as is
    /// any row whose lease has not elapsed.
    Expire,
    /// Any non-terminal → dropped: the explicit repair path,
    /// including for a lease-frozen review.
    Cancel,
}

/// The claim guards (D2, item 36), threaded from the daemon's `[bus]`
/// config. Both refuse LOUDLY inside the claim transaction — a claim
/// is never queued. Defaults are the frozen config defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocketGuards {
    /// An item whose `hop_count` reaches this refuses new claims
    /// (delegation depth; epic 13 increments on delegate).
    pub max_hops: i64,
    /// An agent holding this many live claims (in progress, blocked
    /// within its lease, or awaiting review) in the partition refuses
    /// another.
    pub max_claims_per_agent: i64,
}

impl Default for DocketGuards {
    fn default() -> Self {
        DocketGuards {
            max_hops: 5,
            max_claims_per_agent: 4,
        }
    }
}

/// Inputs that must commit or roll back WITH one transition, in its
/// ONE Immediate transaction (item 64 F4) — never as a separate
/// write ahead of it, where a refused transition would still have
/// destroyed the current holder's state.
#[derive(Debug, Default, Clone)]
pub struct DocketExtras {
    /// A replace-all checklist, applied inside the `Claim` (initial
    /// checklist, after the claim holds) or `Propose` (before the
    /// digest the proposal binds) transaction. Ignored by every
    /// other transition.
    pub checklist: Option<Vec<(String, bool)>>,
    /// `Propose` only: the claim epoch the proposer worked under.
    /// Checked against the row read inside the transaction; a
    /// mismatch refuses [`StoreError::EpochStale`] before anything
    /// is written, so a stale proposal can neither replace the new
    /// holder's checklist nor bind to the new holder's epoch.
    pub expected_epoch: Option<i64>,
    /// The caller's note, stored on the transition's event row after
    /// the transition's name. A no-op `Expire` appends no row.
    pub note: Option<String>,
}

impl Transition {
    fn name(&self) -> &'static str {
        match self {
            Transition::Claim { .. } => "claim",
            Transition::Release => "release",
            Transition::Block { .. } => "block",
            Transition::Unblock => "unblock",
            Transition::Propose { .. } => "propose",
            Transition::Accept => "accept",
            Transition::Reject => "reject",
            Transition::Expire => "expire",
            Transition::Cancel => "cancel",
        }
    }

    /// The status this transition moves TOWARD (for refusal naming;
    /// `Expire` releases toward open when it acts at all).
    fn target(&self) -> &'static str {
        match self {
            Transition::Claim { .. } | Transition::Unblock | Transition::Reject => "in_progress",
            Transition::Release | Transition::Expire => "open",
            Transition::Block { .. } => "blocked",
            Transition::Propose { .. } => "awaiting_review",
            Transition::Accept => "done",
            Transition::Cancel => "dropped",
        }
    }
}

fn parse_time(s: &str) -> Result<chrono::DateTime<Utc>> {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|_| StoreError::InvalidTimestamp(s.to_string()))
}

fn check_mode(m: &str) -> Result<()> {
    if MODES.contains(&m) {
        Ok(())
    } else {
        Err(StoreError::UnknownVocab {
            what: "mode",
            value: m.to_string(),
            expected: "read | ask | edit",
        })
    }
}

/// A blocked claim past its lease is no longer held: expiry freezes
/// blocked rows, so nothing else releases it.
fn is_lapsed_block(item: &Item, now: chrono::DateTime<Utc>) -> Result<bool> {
    Ok(item.status == "blocked"
        && item
            .lease_until
            .as_deref()
            .map(parse_time)
            .transpose()?
            .is_some_and(|lease| lease <= now))
}

/// A live claim's holder still has the work, and with it a slot and
/// (for an edit claim) the worktree: running, paused and under review
/// alike. A released row keeps no claimant, whatever status it is
/// given afterwards.
fn is_live_claim(item: &Item, now: chrono::DateTime<Utc>) -> Result<bool> {
    Ok(item.claim_agent_id.is_some()
        && matches!(
            item.status.as_str(),
            "in_progress" | "blocked" | "awaiting_review"
        )
        && !is_lapsed_block(item, now)?)
}

/// Every live claim in the partition, by ascending item id.
fn live_claims_tx(conn: &Connection, now: chrono::DateTime<Utc>) -> Result<Vec<Item>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {ITEM_COLS} FROM items WHERE claim_agent_id IS NOT NULL
         AND status IN ('in_progress', 'blocked', 'awaiting_review') ORDER BY id"
    ))?;
    let mut live = Vec::new();
    for row in stmt.query_map([], row_to_item)? {
        let item = row?;
        if is_live_claim(&item, now)? {
            live.push(item);
        }
    }
    Ok(live)
}

/// Refuse when a live edit claim other than item `id`'s owns
/// `worktree`. Only EDIT claims own one (item 64 F12): a read/ask
/// holder that happens to name the same path (including rows stored
/// before this rule) never excludes an editor.
fn check_worktree_free_tx(
    conn: &Connection,
    id: i64,
    worktree: &str,
    now: chrono::DateTime<Utc>,
) -> Result<()> {
    let holder = live_claims_tx(conn, now)?.into_iter().find(|other| {
        other.id != id
            && other.mode.as_deref() == Some("edit")
            && other.worktree.as_deref() == Some(worktree)
    });
    match holder {
        Some(holder) => Err(StoreError::WorktreeHeld {
            id,
            worktree: worktree.to_string(),
            held_by: holder.id,
        }),
        None => Ok(()),
    }
}

/// The worktree guard for an edit claim that becomes live again without
/// a new `Claim`: a finished item being reopened, or a lapsed block
/// being unblocked.
fn check_resumed_claim_tx(
    conn: &Connection,
    current: &Item,
    now: chrono::DateTime<Utc>,
) -> Result<()> {
    match &current.worktree {
        Some(worktree)
            if current.claim_agent_id.is_some()
                && current.mode.as_deref() == Some("edit")
                && !is_live_claim(current, now)? =>
        {
            check_worktree_free_tx(conn, current.id, worktree, now)
        }
        _ => Ok(()),
    }
}

fn checklist_rows_tx(conn: &Connection, id: i64) -> Result<Vec<ChecklistEntry>> {
    let mut stmt = conn.prepare(
        "SELECT idx, text, done, updated_at FROM item_checklist WHERE item_id = ?1 ORDER BY idx",
    )?;
    let rows = stmt.query_map(params![id], |r| {
        Ok(ChecklistEntry {
            idx: r.get(0)?,
            text: r.get(1)?,
            done: r.get::<_, i64>(2)? != 0,
            updated_at: r.get(3)?,
        })
    })?;
    rows.map(|r| Ok(r?)).collect()
}

/// Replace-all checklist write on an open transaction (idx assigned
/// in order) — shared by [`Ledger::replace_checklist`] and the
/// docket transitions that must land it atomically.
fn replace_checklist_tx<S: AsRef<str>>(
    conn: &Connection,
    id: i64,
    entries: &[(S, bool)],
    now: &str,
) -> Result<()> {
    conn.execute("DELETE FROM item_checklist WHERE item_id = ?1", params![id])?;
    for (idx, (text, done)) in entries.iter().enumerate() {
        conn.execute(
            "INSERT INTO item_checklist (item_id, idx, text, done, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, idx as i64, text.as_ref(), *done as i64, now],
        )?;
    }
    Ok(())
}

/// Who a completion of `item` is addressed to: the delegator its
/// delegation stamped into `data.delegator_agent_id`. An item with no
/// delegator keeps the unaddressed D2 shape. A DELEGATION item whose
/// data does not decode refuses (item 64 F7): its recipient cannot
/// be established, and committing the completion anyway would strand
/// the delegator that waits on exactly this event.
fn completion_recipient(item: &Item) -> Result<Option<String>> {
    match serde_json::from_str::<serde_json::Value>(&item.data) {
        Ok(v) => Ok(v
            .get("delegator_agent_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)),
        Err(e) if item.item_type == "delegation" => Err(StoreError::TransitionRefused {
            id: item.id,
            reason: format!(
                "delegation recipient cannot be established: item data does not decode ({e})"
            ),
        }),
        Err(_) => Ok(None),
    }
}

/// The frozen proposal digest: sha256 hex over `idx|done|text`
/// lines (`done` spelled `0`/`1`), idx-ordered, `\n`-joined with no
/// trailing newline. The empty checklist digests the empty string.
fn checklist_digest_of(entries: &[ChecklistEntry]) -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    for (i, e) in entries.iter().enumerate() {
        if i > 0 {
            h.update(b"\n");
        }
        h.update(format!("{}|{}|{}", e.idx, e.done as u8, e.text).as_bytes());
    }
    format!("{:x}", h.finalize())
}

fn unresolved_blockers_tx(conn: &Connection, id: i64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT event_id FROM item_blockers WHERE item_id = ?1 AND resolved = 0 ORDER BY event_id",
    )?;
    let rows = stmt.query_map(params![id], |r| r.get(0))?;
    rows.map(|r| Ok(r?)).collect()
}

/// The exact-plane ledger of one partition (§6): one of the two exact
/// surfaces (the other is `Collections`), borrowing the partition's
/// connection — the partition owns lifecycle and the semantic plane's
/// bookkeeping, not the operational state.
pub struct Ledger<'a> {
    p: &'a Partition,
}

/// Resolve an emit's `data` against what the ledger transaction
/// itself knows (E3 review): the assigned/current item id, its
/// cross-brain pointer under the SOURCE brain, the request-time
/// actor stamping this very write, and the item's effective title
/// (a status-only update carries the stored title, never an empty
/// caller default). Callers prepare the emit BEFORE the id exists
/// (delegation creation) and without the stored row (status-only
/// updates); the payload the publisher reads must still name the
/// item, its writer, and its title. Only a JSON-object `data` is
/// patched; anything else rides verbatim.
fn resolve_emit_data(
    source: Option<&brain_core::BrainName>,
    emit: &OutboxEmit,
    item_id: i64,
    actor: &str,
    title: &str,
) -> OutboxEmit {
    let mut emit = emit.clone();
    if let Some(obj) = emit.data.as_object_mut() {
        obj.insert("item_id".into(), serde_json::json!(item_id));
        if let Some(source) = source {
            obj.insert(
                "item_ref".into(),
                serde_json::json!(format!("{source}:items:{item_id}")),
            );
        }
        obj.insert("actor".into(), serde_json::json!(actor));
        let preview: String = title.chars().take(200).collect();
        obj.insert("title".into(), serde_json::json!(preview));
    }
    emit
}

/// Read-only bundle-closeout probe over the ledger (D3, item 39):
/// item counts by status plus the unresolved `item_blockers` rows.
/// The closeout gate refuses while `in_progress`, `blocked`,
/// `awaiting_review`, or `unresolved_blockers` is nonzero; `open`
/// items are carried for the closeout record's counts and never
/// block (frozen rule).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LedgerCloseout {
    pub open: usize,
    pub in_progress: usize,
    pub blocked: usize,
    pub awaiting_review: usize,
    pub done: usize,
    pub dropped: usize,
    pub total: usize,
    pub unresolved_blockers: usize,
}

impl LedgerCloseout {
    /// Is any bundle-blocking ledger count nonzero?
    pub fn blocks(&self) -> bool {
        self.in_progress > 0
            || self.blocked > 0
            || self.awaiting_review > 0
            || self.unresolved_blockers > 0
    }

    /// The `key=value` spelling the closeout refusal and the space
    /// completion body share.
    pub fn summary(&self) -> String {
        format!(
            "items_total={} open={} in_progress={} blocked={} awaiting_review={} \
             done={} dropped={} unresolved_blockers={}",
            self.total,
            self.open,
            self.in_progress,
            self.blocked,
            self.awaiting_review,
            self.done,
            self.dropped,
            self.unresolved_blockers
        )
    }
}

impl Partition {
    pub fn ledger(&self) -> Ledger<'_> {
        Ledger { p: self }
    }
}

impl Ledger<'_> {
    pub fn count(&self) -> Result<usize> {
        let conn = self.p.conn();
        Ok(conn.query_row("SELECT COUNT(*) FROM items", [], |r| r.get::<_, i64>(0))? as usize)
    }

    /// The read-only closeout probe (D3): one grouped count over
    /// `items` (the closed status list, matched exhaustively — an
    /// unknown status still lands in `total` so the record's counts
    /// never understate the partition) plus the unresolved
    /// `item_blockers` rows on this partition's items.
    pub fn closeout_probe(&self) -> Result<LedgerCloseout> {
        let conn = self.p.conn();
        let mut out = LedgerCloseout::default();
        {
            let mut stmt = conn.prepare("SELECT status, COUNT(*) FROM items GROUP BY status")?;
            let rows = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize))
            })?;
            for row in rows {
                let (status, n) = row?;
                out.total += n;
                match status.as_str() {
                    "open" => out.open += n,
                    "in_progress" => out.in_progress += n,
                    "blocked" => out.blocked += n,
                    "awaiting_review" => out.awaiting_review += n,
                    "done" => out.done += n,
                    "dropped" => out.dropped += n,
                    _ => {}
                }
            }
        }
        out.unresolved_blockers = conn.query_row(
            "SELECT COUNT(*) FROM item_blockers b JOIN items i ON i.id = b.item_id \
             WHERE b.resolved = 0",
            [],
            |r| r.get::<_, i64>(0),
        )? as usize;
        Ok(out)
    }

    /// `(row_ref, text)` for every item — the reconcile's want-list for
    /// the ledger (§6).
    pub fn projection_texts(&self) -> Result<Vec<(String, String)>> {
        Ok(self
            .list(&ItemFilter::default())?
            .into_iter()
            .map(|i| (format!("items:{}", i.id), i.projection_text()))
            .collect())
    }

    pub fn add(&self, new: &NewItem, actor: &str) -> Result<Item> {
        let NewItem {
            item_type,
            title,
            description,
            priority,
            requires,
            data,
            hop_count,
            emit,
        } = new;
        // A malformed emit refuses before the mutation's transaction
        // opens: no item, no outbox row.
        if let Some(emit) = emit {
            validate_emit(emit)?;
        }
        if *hop_count < 0 {
            return Err(StoreError::UnknownVocab {
                what: "hop_count",
                value: hop_count.to_string(),
                expected: "a non-negative delegation depth",
            });
        }
        if item_type.trim().is_empty() || title.trim().is_empty() {
            return Err(StoreError::UnknownVocab {
                what: "item",
                value: format!("{item_type:?}/{title:?}"),
                expected: "non-empty item_type and title",
            });
        }
        // Resolved BEFORE the conn lock: the fallback identity path
        // reads the manifest through the same connection.
        let source = emit.as_ref().and_then(|_| self.p.source_name().ok());
        let now = Utc::now().to_rfc3339();
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for dep in requires {
            if get_item_tx(&tx, *dep)?.is_none() {
                return Err(StoreError::ItemNotFound(*dep));
            }
        }
        tx.execute(
            "INSERT INTO items (item_type, title, description, status, priority, data, created_at, updated_at, hop_count)
             VALUES (?1, ?2, ?3, 'open', ?4, ?5, ?6, ?6, ?7)",
            params![item_type, title, description, priority, data.as_deref().unwrap_or("{}"), now, hop_count],
        )?;
        let id = tx.last_insert_rowid();
        for dep in requires {
            tx.execute(
                "INSERT OR IGNORE INTO item_deps (item_id, requires_id) VALUES (?1, ?2)",
                params![id, dep],
            )?;
        }
        tx.execute(
            "INSERT INTO item_events (item_id, at, actor, from_status, to_status, note)
             VALUES (?1, ?2, ?3, NULL, 'open', 'created')",
            params![id, now, actor],
        )?;
        // E3: the outbox row rides THIS transaction (no second tx),
        // its payload carrying the id just assigned.
        if let Some(emit) = emit {
            let emit = resolve_emit_data(source.as_ref(), emit, id, actor, title);
            insert_outbox_tx(&tx, &emit, Some(id), &now)?;
        }
        let item = get_item_tx(&tx, id)?.expect("just inserted");
        tx.commit()?;
        Ok(item)
    }

    /// Last-write-wins field updates with an optional `expect_status` CAS;
    /// a status change or a note appends an event. Returns the updated
    /// item plus whether its projected text (title, description)
    /// changed — the caller re-projects it.
    pub fn update(&self, id: i64, u: &ItemUpdate) -> Result<(Item, bool)> {
        if let Some(s) = &u.status {
            check_status(s)?;
        }
        if let Some(s) = &u.expect_status {
            check_status(s)?;
        }
        for (t, _) in &u.add_refs {
            check_ref_type(t)?;
        }
        if let Some(emit) = &u.emit {
            validate_emit(emit)?;
        }
        // Creation's non-empty invariant holds across updates too.
        if u.title.as_ref().is_some_and(|t| t.trim().is_empty()) {
            return Err(StoreError::UnknownVocab {
                what: "title",
                value: u.title.clone().unwrap_or_default(),
                expected: "a non-empty title",
            });
        }
        let source = u.emit.as_ref().and_then(|_| self.p.source_name().ok());
        let now = Utc::now().to_rfc3339();
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = get_item_tx(&tx, id)?.ok_or(StoreError::ItemNotFound(id))?;
        if let Some(expected) = &u.expect_status {
            if &current.status != expected {
                return Err(StoreError::StatusConflict {
                    id,
                    expected: expected.clone(),
                    actual: current.status.clone(),
                    expected_epoch: None,
                    actual_epoch: Some(current.claim_epoch),
                });
            }
        }
        // Docket ownership (D1): `awaiting_review` belongs to the
        // transition table alone. A caller may neither set it (even
        // with a matching CAS guard) nor move a row OUT of it — that
        // would bypass accept's epoch/digest/blocker revalidation.
        // Claim/proposal columns have no `ItemUpdate` field at all,
        // and look-alike keys in `data` stay inert JSON.
        let mut void_lapsed_claim = false;
        // The status the row actually lands in: the requested one,
        // except that recovering a lapsed claim into `in_progress`
        // lands `open` (below).
        let mut landed_status = u.status.clone();
        if let Some(next) = &u.status {
            if next == "awaiting_review" && current.status != "awaiting_review" {
                return Err(StoreError::TransitionRefused {
                    id,
                    reason: "status 'awaiting_review' is set only by the propose transition".into(),
                });
            }
            if current.status == "awaiting_review" && next != &current.status {
                return Err(StoreError::TransitionRefused {
                    id,
                    reason: "an item in 'awaiting_review' leaves only via accept/reject/cancel"
                        .into(),
                });
            }
            // A HELD claim (a managed docket item) moves only through
            // its docket ops (item 64 F5): a plain update would skip
            // the blocker, proposal and gate checks and emit no
            // addressed completion. Ordinary items — and docket items
            // whose claim was released or expired — keep legacy update.
            //
            // Two exceptions (item 72). (1) The claim HOLDER may pause
            // (in_progress -> blocked) and resume (blocked ->
            // in_progress) its own work: the same row moves the
            // docket's Block/Unblock make, minus any blocker rows —
            // a resume never resolves a peer's gate row (only the bus
            // resolve does), so accept still revalidates them. (2) A
            // BLOCKED claim whose lease has lapsed is no longer held:
            // expiry freezes blocked rows, so without this nothing but
            // the dead holder's own session could ever move it. That
            // includes the former holder: its toggle right ends with
            // its lease, so a resume cannot revive the stale claim and
            // epoch — it recovers like any other caller and must
            // re-claim. Recovery is narrow: only `open`/`in_progress`
            // are accepted (see `lapsed_blocked`).
            // Recovery only returns the item to the claimable
            // frontier (`open`, or `in_progress` which lands `open`
            // below). `done`/`dropped` stay behind propose/accept
            // (item 64) and the explicit cancel path: a lapsed claim
            // is no licence to skip the gate's checks.
            let lapsed_blocked = matches!(next.as_str(), "open" | "in_progress")
                && is_lapsed_block(&current, Utc::now())?;
            let holder_toggle = !lapsed_blocked
                && u.holder_agent_id.is_some()
                && u.holder_agent_id == current.claim_agent_id
                && matches!(
                    (current.status.as_str(), next.as_str()),
                    ("in_progress", "blocked") | ("blocked", "in_progress")
                );
            if next != &current.status
                && current.claim_agent_id.is_some()
                && matches!(current.status.as_str(), "in_progress" | "blocked")
                && !holder_toggle
                && !lapsed_blocked
            {
                return Err(StoreError::TransitionRefused {
                    id,
                    reason: format!(
                        "item is held by a docket claim ({} -> {next} by plain update refused; \
                         only its holder may pause/resume it between in_progress and blocked): \
                         finish it with plan propose then the gate's plan accept, or hand it \
                         back with plan release",
                        current.status
                    ),
                });
            }
            void_lapsed_claim =
                lapsed_blocked && next != &current.status && current.claim_agent_id.is_some();
            // A voided claim has no holder, so `in_progress` would be
            // an unclaimable orphan (a claim starts only from `open`):
            // the work returns to the frontier, as an expired
            // in_progress claim does, and is claimed afresh.
            if void_lapsed_claim && next == "in_progress" {
                landed_status = Some("open".into());
            }
            if landed_status.as_deref().is_some_and(|landed| {
                landed != current.status && matches!(landed, "in_progress" | "blocked")
            }) {
                check_resumed_claim_tx(&tx, &current, Utc::now())?;
            }
        }

        tx.execute(
            "UPDATE items SET
               title = COALESCE(?2, title),
               description = COALESCE(?3, description),
               status = COALESCE(?4, status),
               priority = COALESCE(?5, priority),
               data = COALESCE(?6, data),
               updated_at = ?7,
               claim_agent_id = CASE WHEN ?8 THEN NULL ELSE claim_agent_id END,
               lease_until = CASE WHEN ?8 THEN NULL ELSE lease_until END,
               claim_epoch = claim_epoch + ?8
             WHERE id = ?1",
            // `?8` voids a lapsed blocked claim being recovered: agent
            // and lease cleared, epoch advanced (as the expiry sweep
            // does) so the dead holder's later propose can never bind.
            params![
                id,
                u.title,
                u.description,
                landed_status,
                u.priority,
                u.data,
                now,
                void_lapsed_claim
            ],
        )?;
        let next = landed_status.as_deref().unwrap_or(&current.status);
        let transitioned = next != current.status;
        // A note is history in its own right: without a transition it
        // is appended with the status unchanged.
        if transitioned || u.note.is_some() {
            tx.execute(
                "INSERT INTO item_events (item_id, at, actor, from_status, to_status, note)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, now, u.actor, current.status, next, u.note],
            )?;
        }
        // E3: the emit rides the REAL transition, in this same
        // transaction — a CAS failure above returned before any of
        // this, and the dropped tx rolled the whole update (emit
        // included) back.
        if let Some(emit) = u.emit.as_ref().filter(|_| transitioned) {
            let effective_title = u.title.as_deref().unwrap_or(&current.title);
            let emit = resolve_emit_data(source.as_ref(), emit, id, &u.actor, effective_title);
            insert_outbox_tx(&tx, &emit, Some(id), &now)?;
        }
        for (t, r) in &u.add_refs {
            tx.execute(
                "INSERT OR IGNORE INTO item_refs (item_id, ref_type, ref, at) VALUES (?1, ?2, ?3, ?4)",
                params![id, t, r, now],
            )?;
        }
        let item = get_item_tx(&tx, id)?.expect("updated");
        tx.commit()?;
        let reproject = item.projection_text() != current.projection_text();
        Ok((item, reproject))
    }

    /// The dispatch contract: row + deps + refs + recent events, exact.
    /// A history longer than one page reports its total.
    pub fn get(&self, id: i64) -> Result<ItemDetail> {
        let conn = self.p.conn();
        let item = get_item_tx(&conn, id)?.ok_or(StoreError::ItemNotFound(id))?;
        let mut stmt = conn
            .prepare("SELECT requires_id FROM item_deps WHERE item_id = ?1 ORDER BY requires_id")?;
        let requires: Vec<i64> = stmt
            .query_map(params![id], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut stmt =
            conn.prepare("SELECT ref_type, ref, at FROM item_refs WHERE item_id = ?1 ORDER BY at")?;
        let refs: Vec<ItemRef> = stmt
            .query_map(params![id], |r| {
                Ok(ItemRef {
                    ref_type: r.get(0)?,
                    r#ref: r.get(1)?,
                    at: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut stmt = conn.prepare(
            "SELECT at, actor, from_status, to_status, note FROM item_events
             WHERE item_id = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let events: Vec<ItemEvent> = stmt
            .query_map(params![id, EVENT_PAGE as i64], |r| {
                Ok(ItemEvent {
                    at: r.get(0)?,
                    actor: r.get(1)?,
                    from_status: r.get(2)?,
                    to_status: r.get(3)?,
                    note: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let total = conn.query_row(
            "SELECT COUNT(*) FROM item_events WHERE item_id = ?1",
            params![id],
            |r| r.get::<_, i64>(0),
        )? as usize;
        let events_truncated = total > events.len();
        Ok(ItemDetail {
            item,
            requires,
            refs,
            events,
            events_truncated,
            events_total: events_truncated.then_some(total),
        })
    }

    /// The items whose `record` refs name one of these record pointers, or
    /// a chunk or range of one — the row → record backlinks (§8.3).
    pub fn citing_items(&self, records: &[String]) -> Result<Vec<i64>> {
        let conn = self.p.conn();
        // `'$'` follows `'#'`, so the range holds exactly `<ref>#…`, and
        // both halves of the match use the index on `ref`.
        let mut stmt = conn.prepare(
            "SELECT item_id FROM item_refs WHERE ref_type = 'record'
             AND (ref = ?1 OR (ref >= ?1 || '#' AND ref < ?1 || '$'))",
        )?;
        let mut ids = std::collections::BTreeSet::new();
        for record in records {
            for id in stmt.query_map(params![record], |r| r.get::<_, i64>(0))? {
                ids.insert(id?);
            }
        }
        Ok(ids.into_iter().collect())
    }

    pub fn list(&self, f: &ItemFilter) -> Result<Vec<Item>> {
        if let Some(s) = &f.status {
            check_status(s)?;
        }
        let conn = self.p.conn();
        let mut sql = format!("SELECT {ITEM_COLS} FROM items i WHERE 1=1");
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(t) = &f.item_type {
            sql.push_str(" AND i.item_type = ?");
            args.push(Box::new(t.clone()));
        }
        if let Some(s) = &f.status {
            sql.push_str(" AND i.status = ?");
            args.push(Box::new(s.clone()));
        }
        if f.ready {
            sql.push_str(FRONTIER_CLAUSE);
        }
        sql.push_str(" ORDER BY i.priority DESC, i.id");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())),
            row_to_item,
        )?;
        rows.map(|r| Ok(r?)).collect()
    }

    /// Undo a creation that never took effect (item 64 F9): remove an
    /// item together with its own rows, in one transaction, but ONLY
    /// while it is still the pristine creation — `open`, never
    /// claimed, and no other item depending on it. Anything else
    /// refuses and is left untouched.
    pub fn retract_unstarted(&self, id: i64) -> Result<()> {
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let item = get_item_tx(&tx, id)?.ok_or(StoreError::ItemNotFound(id))?;
        let depended_on: i64 = tx.query_row(
            "SELECT COUNT(*) FROM item_deps WHERE requires_id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        if item.status != "open"
            || item.claim_epoch != 0
            || item.claim_agent_id.is_some()
            || depended_on > 0
        {
            return Err(StoreError::TransitionRefused {
                id,
                reason: "only a pristine, unclaimed, undepended-on item can be retracted".into(),
            });
        }
        for table in [
            "item_deps",
            "item_events",
            "item_refs",
            "item_checklist",
            "item_blockers",
        ] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE item_id = ?1"),
                params![id],
            )?;
        }
        tx.execute("DELETE FROM items WHERE id = ?1", params![id])?;
        tx.commit()?;
        Ok(())
    }

    /// Add dependency edges; refuses cycles (the DAG is a correctness
    /// constraint, not a suggestion).
    pub fn link(&self, id: i64, requires: &[i64]) -> Result<()> {
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        get_item_tx(&tx, id)?.ok_or(StoreError::ItemNotFound(id))?;
        for dep in requires {
            get_item_tx(&tx, *dep)?.ok_or(StoreError::ItemNotFound(*dep))?;
            if creates_cycle(&tx, id, *dep)? {
                return Err(StoreError::DependencyCycle {
                    item: id,
                    requires: *dep,
                });
            }
            tx.execute(
                "INSERT OR IGNORE INTO item_deps (item_id, requires_id) VALUES (?1, ?2)",
                params![id, dep],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    // ── Docket (D1): checklists, blockers, the transition table ─────

    /// Insert or replace one checklist entry. NOT a claim-column
    /// write: entries are ordinary exact state; only the proposal
    /// digest they feed is transition-owned.
    pub fn upsert_checklist_entry(&self, id: i64, idx: i64, text: &str, done: bool) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        get_item_tx(&tx, id)?.ok_or(StoreError::ItemNotFound(id))?;
        tx.execute(
            "INSERT INTO item_checklist (item_id, idx, text, done, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(item_id, idx) DO UPDATE SET
               text = excluded.text, done = excluded.done, updated_at = excluded.updated_at",
            params![id, idx, text, done as i64, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Replace the item's WHOLE checklist (M3 wire semantics:
    /// `checklist[{text,done}]` is replace-all, idx assigned in
    /// order) in one transaction. Like the single upsert this is
    /// ordinary exact state — the digest it feeds is bound only at
    /// propose — so replacing after a proposal makes accept refuse
    /// with `ChecklistChanged` until a re-propose rebinds it.
    pub fn replace_checklist(&self, id: i64, entries: &[(&str, bool)]) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        get_item_tx(&tx, id)?.ok_or(StoreError::ItemNotFound(id))?;
        replace_checklist_tx(&tx, id, entries, &now)?;
        tx.commit()?;
        Ok(())
    }

    pub fn checklist(&self, id: i64) -> Result<Vec<ChecklistEntry>> {
        let conn = self.p.conn();
        get_item_tx(&conn, id)?.ok_or(StoreError::ItemNotFound(id))?;
        checklist_rows_tx(&conn, id)
    }

    /// The frozen digest over the item's CURRENT checklist.
    pub fn checklist_digest(&self, id: i64) -> Result<String> {
        Ok(checklist_digest_of(&self.checklist(id)?))
    }

    /// Record an unresolved blocker event against the item (the bus
    /// event itself lives in the space partition; this is the exact
    /// gate state accept revalidates).
    pub fn add_blocker(&self, id: i64, event_id: &str) -> Result<()> {
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        get_item_tx(&tx, id)?.ok_or(StoreError::ItemNotFound(id))?;
        tx.execute(
            "INSERT INTO item_blockers (item_id, event_id, resolved) VALUES (?1, ?2, 0)
             ON CONFLICT(item_id, event_id) DO UPDATE SET resolved = 0",
            params![id, event_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Mark one blocker resolved; false when it was not recorded.
    pub fn resolve_blocker(&self, id: i64, event_id: &str) -> Result<bool> {
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        get_item_tx(&tx, id)?.ok_or(StoreError::ItemNotFound(id))?;
        let n = tx.execute(
            "UPDATE item_blockers SET resolved = 1 WHERE item_id = ?1 AND event_id = ?2",
            params![id, event_id],
        )?;
        tx.commit()?;
        Ok(n > 0)
    }

    pub fn unresolved_blockers(&self, id: i64) -> Result<Vec<String>> {
        let conn = self.p.conn();
        get_item_tx(&conn, id)?.ok_or(StoreError::ItemNotFound(id))?;
        unresolved_blockers_tx(&conn, id)
    }

    /// The ONE writer of claim/proposal columns: run a single
    /// frozen-table row against `id` in one Immediate transaction,
    /// under the default [`DocketGuards`] and with no bus emission.
    /// Illegal (from, transition) pairs refuse naming from/to with
    /// the row untouched; a no-op `Expire` returns the row as-is
    /// and appends no event.
    pub fn transition(&self, id: i64, t: Transition, actor: &str, now: &str) -> Result<Item> {
        self.transition_guarded(id, t, actor, now, &DocketGuards::default(), None)
    }

    /// [`Ledger::transition`] with explicit claim guards and an
    /// optional E3 outbox emission (D2). The emit is consumed ONLY
    /// by `Accept` and `Cancel` (the completion seam): its row is
    /// written in this same transaction, so the completion event
    /// commits iff the transition does — crash-exactly-once is the
    /// outbox's (E3), asserted once here. Every check — claim CAS,
    /// worktree/hop/slot guards, accept revalidation — reads and
    /// writes inside the ONE Immediate transaction; there is no
    /// check-then-act outside it.
    pub fn transition_guarded(
        &self,
        id: i64,
        t: Transition,
        actor: &str,
        now: &str,
        guards: &DocketGuards,
        emit: Option<&OutboxEmit>,
    ) -> Result<Item> {
        self.transition_with(id, t, actor, now, guards, emit, &DocketExtras::default())
    }

    /// [`Ledger::transition_guarded`] plus the [`DocketExtras`] that
    /// ride the same transaction: the propose epoch check, the
    /// replace-all checklist of a claim or propose, and the caller's
    /// note.
    #[allow(clippy::too_many_arguments)]
    pub fn transition_with(
        &self,
        id: i64,
        t: Transition,
        actor: &str,
        now: &str,
        guards: &DocketGuards,
        emit: Option<&OutboxEmit>,
        extras: &DocketExtras,
    ) -> Result<Item> {
        // Validate caller-shaped inputs before opening the tx.
        let now_ts = parse_time(now)?;
        if let Transition::Claim {
            agent_id,
            lease_until,
            mode,
            ..
        } = &t
        {
            if agent_id.trim().is_empty() {
                return Err(StoreError::UnknownVocab {
                    what: "claim_agent_id",
                    value: agent_id.clone(),
                    expected: "a non-empty agent id",
                });
            }
            parse_time(lease_until)?;
            if let Some(m) = mode {
                check_mode(m)?;
            }
        }
        if let Transition::Propose { evidence } = &t {
            // Shape only: each citation must parse as a pointer.
            // Resolution (the target is live) is the daemon layer's.
            for ev in evidence {
                brain_core::Pointer::parse(ev)?;
            }
        }
        let emit = match (&t, emit) {
            (Transition::Accept | Transition::Cancel, Some(e)) => {
                validate_emit(e)?;
                Some(e)
            }
            _ => None,
        };
        // Resolved BEFORE the conn lock, like add/update: the
        // fallback identity path reads the manifest through it.
        let source = emit.and_then(|_| self.p.source_name().ok());
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = get_item_tx(&tx, id)?.ok_or(StoreError::ItemNotFound(id))?;
        let from = current.status.as_str();
        let illegal = || StoreError::IllegalTransition {
            id,
            from: from.to_string(),
            to: t.target().to_string(),
            transition: t.name(),
        };
        // The claim CAS loser (D2): a claim that named its expected
        // epoch and finds the row claimed (or re-epoched) loses to
        // whoever committed first — named as a status conflict
        // carrying the WINNER's epoch, never a bare illegal pair.
        // Read inside this Immediate tx, so the winner's commit is
        // fully visible; the CAS UPDATE below is the belt on top.
        if let Transition::Claim {
            expected_epoch: Some(expected),
            ..
        } = &t
        {
            if from != "open" || current.claim_epoch != *expected {
                return Err(StoreError::StatusConflict {
                    id,
                    expected: "open".to_string(),
                    actual: from.to_string(),
                    expected_epoch: Some(*expected),
                    actual_epoch: Some(current.claim_epoch),
                });
            }
        }
        // A proposer that names the epoch it worked under loses
        // loudly when that claim no longer holds (item 64 F4). Read
        // inside this Immediate tx, BEFORE any write: nothing — not
        // the checklist, not the proposal columns — can bind to a
        // successor's claim.
        if let (Transition::Propose { .. }, Some(expected)) = (&t, extras.expected_epoch) {
            if current.claim_epoch != expected {
                return Err(StoreError::EpochStale {
                    id,
                    proposal_epoch: Some(expected),
                    claim_epoch: current.claim_epoch,
                });
            }
        }
        // The epoch the claim UPDATE's WHERE clause binds (the CAS);
        // `None` for every non-claim row.
        let mut claim_cas_epoch: Option<i64> = None;
        // The mutation, as (UPDATE assignment SQL, params) plus the
        // status it lands in. `None` = the frozen/no-op expire row.
        let applied: Option<(&str, Vec<Box<dyn rusqlite::ToSql>>)> = match (&t, from) {
            (
                Transition::Claim {
                    agent_id,
                    lease_until,
                    mode,
                    gate_agent_id,
                    worktree,
                    expected_epoch,
                },
                "open",
            ) => {
                // The D2 guards, all inside this tx, all loud.
                if current.hop_count >= guards.max_hops {
                    return Err(StoreError::HopLimit {
                        id,
                        hop_count: current.hop_count,
                        max: guards.max_hops,
                    });
                }
                let held = live_claims_tx(&tx, now_ts)?
                    .iter()
                    .filter(|c| c.claim_agent_id.as_deref() == Some(agent_id.as_str()))
                    .count() as i64;
                if held >= guards.max_claims_per_agent {
                    return Err(StoreError::SlotLimit {
                        agent: agent_id.clone(),
                        held,
                        max: guards.max_claims_per_agent,
                    });
                }
                if mode.as_deref() == Some("edit") {
                    let Some(wt) = worktree.as_deref().filter(|w| !w.trim().is_empty()) else {
                        return Err(StoreError::TransitionRefused {
                            id,
                            reason: "an edit claim requires a worktree".into(),
                        });
                    };
                    check_worktree_free_tx(&tx, id, wt, now_ts)?;
                }
                // read/ask claims ignore worktree entirely: none is
                // stored (item 64 F12), so they never appear as an
                // owner. The CAS binds the epoch this tx read (==
                // expected when the caller named one, checked above).
                claim_cas_epoch = Some(expected_epoch.unwrap_or(current.claim_epoch));
                let owned_worktree = if mode.as_deref() == Some("edit") {
                    worktree.clone()
                } else {
                    None
                };
                Some((
                    "status = 'in_progress', claim_agent_id = ?2, claim_epoch = claim_epoch + 1, \
                     lease_until = ?3, mode = ?4, gate_agent_id = ?5, worktree = ?6, \
                     proposal_epoch = NULL, proposal_evidence_json = NULL, \
                     proposal_checklist_digest = NULL",
                    vec![
                        Box::new(agent_id.clone()) as Box<dyn rusqlite::ToSql>,
                        Box::new(lease_until.clone()),
                        Box::new(mode.clone()),
                        Box::new(gate_agent_id.clone()),
                        Box::new(owned_worktree),
                    ],
                ))
            }
            (Transition::Release, "in_progress") => Some((
                "status = 'open', claim_agent_id = NULL, lease_until = NULL",
                vec![],
            )),
            (Transition::Block { event_id }, "in_progress") => {
                if let Some(ev) = event_id {
                    tx.execute(
                        "INSERT INTO item_blockers (item_id, event_id, resolved) VALUES (?1, ?2, 0)
                         ON CONFLICT(item_id, event_id) DO UPDATE SET resolved = 0",
                        params![id, ev],
                    )?;
                }
                // lease_until deliberately untouched: paused, not cleared.
                Some(("status = 'blocked'", vec![]))
            }
            (Transition::Unblock, "blocked") => {
                check_resumed_claim_tx(&tx, &current, now_ts)?;
                tx.execute(
                    "UPDATE item_blockers SET resolved = 1 WHERE item_id = ?1 AND resolved = 0",
                    params![id],
                )?;
                Some(("status = 'in_progress'", vec![]))
            }
            (Transition::Propose { evidence }, "in_progress") => {
                // proposal_epoch = claim_epoch in the UPDATE itself:
                // the binding is the CURRENT epoch by construction,
                // whatever the caller believed it was.
                // The replace-all checklist lands HERE, in this tx
                // and only once the transition is legal, so the
                // digest bound below is this list's and a refusal
                // above leaves the holder's checklist untouched.
                if let Some(entries) = &extras.checklist {
                    replace_checklist_tx(&tx, id, entries, now)?;
                }
                let digest = checklist_digest_of(&checklist_rows_tx(&tx, id)?);
                let evidence_json =
                    serde_json::to_string(evidence).expect("a Vec<String> always serializes");
                Some((
                    "status = 'awaiting_review', proposal_epoch = claim_epoch, \
                     proposal_evidence_json = ?2, proposal_checklist_digest = ?3",
                    vec![
                        Box::new(Some(evidence_json)) as Box<dyn rusqlite::ToSql>,
                        Box::new(digest),
                    ],
                ))
            }
            (Transition::Accept, "awaiting_review") => {
                // Revalidate against CURRENT state, in this one tx:
                // the proposal must still bind this claim, this
                // checklist, and no open blocker may have landed
                // since. Each refusal NAMES its check (D2) and
                // leaves the proposal frozen in awaiting_review.
                // Mode never gates accept; no actor identity is
                // consulted (trusted-local).
                if current.proposal_epoch != Some(current.claim_epoch) {
                    return Err(StoreError::EpochStale {
                        id,
                        proposal_epoch: current.proposal_epoch,
                        claim_epoch: current.claim_epoch,
                    });
                }
                let digest = checklist_digest_of(&checklist_rows_tx(&tx, id)?);
                if current.proposal_checklist_digest.as_deref() != Some(&*digest) {
                    return Err(StoreError::ChecklistChanged { id });
                }
                let open = unresolved_blockers_tx(&tx, id)?;
                if !open.is_empty() {
                    return Err(StoreError::BlockersOpen {
                        id,
                        count: open.len(),
                        event_ids: open,
                    });
                }
                Some(("status = 'done', lease_until = NULL", vec![]))
            }
            (Transition::Reject, "awaiting_review") => Some((
                "status = 'in_progress', proposal_epoch = NULL, \
                 proposal_evidence_json = NULL, proposal_checklist_digest = NULL",
                vec![],
            )),
            (Transition::Expire, _) => {
                // FROZEN EXPIRY: only in_progress past its lease
                // releases (epoch + 1, so the stale holder's later
                // proposal can never bind). Blocked and
                // awaiting_review are inert whatever the clock says.
                let due = from == "in_progress"
                    && current
                        .lease_until
                        .as_deref()
                        .map(parse_time)
                        .transpose()?
                        .is_some_and(|lease| lease <= now_ts);
                if due {
                    Some((
                        "status = 'open', claim_agent_id = NULL, \
                         claim_epoch = claim_epoch + 1, lease_until = NULL",
                        vec![],
                    ))
                } else {
                    None
                }
            }
            (Transition::Cancel, "done" | "dropped") => return Err(illegal()),
            (Transition::Cancel, _) => Some((
                "status = 'dropped', lease_until = NULL, proposal_epoch = NULL, \
                 proposal_evidence_json = NULL, proposal_checklist_digest = NULL",
                vec![],
            )),
            _ => return Err(illegal()),
        };
        let Some((assignments, extra)) = applied else {
            // Frozen / not-due expire: byte-identical means no
            // UPDATE, no event, not even updated_at.
            drop(tx);
            return Ok(current);
        };
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(id)];
        args.extend(extra);
        let now_idx = args.len() + 1;
        args.push(Box::new(now.to_string()));
        // The claim UPDATE is the CAS itself (D2): it lands only on
        // the still-open row at the bound epoch. Inside the
        // Immediate tx the guarded reads above already decided the
        // race; a 0-row CAS here can only mean the row moved under
        // us some other way — refuse as the same conflict, freshly
        // read, never write over the winner.
        let changed = match claim_cas_epoch {
            Some(epoch) => {
                let epoch_idx = args.len() + 1;
                args.push(Box::new(epoch));
                tx.execute(
                    &format!(
                        "UPDATE items SET {assignments}, updated_at = ?{now_idx} \
                         WHERE id = ?1 AND status = 'open' AND claim_epoch = ?{epoch_idx}"
                    ),
                    rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())),
                )?
            }
            None => tx.execute(
                &format!("UPDATE items SET {assignments}, updated_at = ?{now_idx} WHERE id = ?1"),
                rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())),
            )?,
        };
        if let Some(epoch) = claim_cas_epoch {
            if changed == 0 {
                let now_row = get_item_tx(&tx, id)?.ok_or(StoreError::ItemNotFound(id))?;
                return Err(StoreError::StatusConflict {
                    id,
                    expected: "open".to_string(),
                    actual: now_row.status,
                    expected_epoch: Some(epoch),
                    actual_epoch: Some(now_row.claim_epoch),
                });
            }
        }
        let event_note = match &extras.note {
            Some(note) => format!("{}: {note}", t.name()),
            None => t.name().to_string(),
        };
        tx.execute(
            "INSERT INTO item_events (item_id, at, actor, from_status, to_status, note)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, now, actor, current.status, t.target(), event_note],
        )?;
        // A claim's initial checklist lands once the claim holds —
        // in this same tx, so a claim never commits half-initialized.
        if let (Transition::Claim { .. }, Some(entries)) = (&t, &extras.checklist) {
            replace_checklist_tx(&tx, id, entries, now)?;
        }
        // Completion seam (D2 on E3): accept/cancel write their
        // outbox row in THIS transaction — a refusal above rolled
        // the whole thing back, emit included. The recipient is
        // derived from the row THIS transaction read (item 64 F7),
        // never from an earlier lookup whose failure could have
        // been swallowed into an unaddressed completion.
        if let Some(emit) = emit {
            let mut emit = resolve_emit_data(source.as_ref(), emit, id, actor, &current.title);
            if emit.recipient_agent_id.is_none() {
                emit.recipient_agent_id = completion_recipient(&current)?;
            }
            insert_outbox_tx(&tx, &emit, Some(id), now)?;
        }
        let item = get_item_tx(&tx, id)?.expect("transitioned");
        tx.commit()?;
        Ok(item)
    }

    /// The expiry sweep: run the `Expire` row over every item
    /// holding a lease, returning the ids actually released (frozen
    /// blocked/awaiting_review rows never appear). Each release is
    /// its own transition transaction.
    pub fn expire_leases(&self, actor: &str, now: &str) -> Result<Vec<i64>> {
        parse_time(now)?;
        let ids: Vec<i64> = {
            let conn = self.p.conn();
            let mut stmt =
                conn.prepare("SELECT id FROM items WHERE lease_until IS NOT NULL ORDER BY id")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.map(|r| Ok(r?)).collect::<Result<Vec<i64>>>()?
        };
        let mut released = Vec::new();
        for id in ids {
            let before = self.get(id)?.item;
            let after = self.transition(id, Transition::Expire, actor, now)?;
            if after != before {
                released.push(id);
            }
        }
        Ok(released)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::partition::Manifest;
    use brain_core::{BrainName, HostOrigin};

    fn partition() -> (tempfile::TempDir, Partition) {
        let dir = tempfile::tempdir().unwrap();
        let m = Manifest {
            brain: BrainName::parse("plan/b").unwrap(),
            description: String::new(),
            origin: HostOrigin::new("tester", "testhost").unwrap(),
            model: "m".into(),
            model_revision: "r".into(),
            model_dim: 8,
            pinned: false,
            default_window_days: None,
            created_at: Utc::now(),
        };
        let p = Partition::create(&dir.path().join("b"), &m).unwrap();
        (dir, p)
    }

    #[test]
    fn update_refuses_blank_titles_and_data_serializes_as_json() {
        let (_d, p) = partition();
        let a = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "bug".into(),
                    title: "flaky test".into(),
                    data: Some(r#"{"severity":"high","count":2}"#.into()),
                    ..Default::default()
                },
                "test",
            )
            .unwrap();
        let v = serde_json::to_value(&a).unwrap();
        assert_eq!(v["data"]["severity"], "high", "data is a JSON value: {v}");
        assert_eq!(v["data"]["count"], 2);
        let detail = serde_json::to_value(p.ledger().get(a.id).unwrap()).unwrap();
        assert_eq!(detail["data"]["count"], 2, "flattened detail agrees");

        for blank in ["", "   ", "\t"] {
            let err = p
                .ledger()
                .update(
                    a.id,
                    &ItemUpdate {
                        title: Some(blank.into()),
                        actor: "test".into(),
                        ..Default::default()
                    },
                )
                .unwrap_err();
            assert!(
                matches!(err, StoreError::UnknownVocab { what: "title", .. }),
                "{err}"
            );
        }
        assert_eq!(p.ledger().get(a.id).unwrap().item.title, "flaky test");
    }

    #[test]
    fn add_get_update_with_events_and_refs() {
        let (_d, p) = partition();
        let a = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "phase".into(),
                    title: "build the thing".into(),
                    description: "make it real".into(),
                    priority: 5,
                    requires: vec![],
                    ..Default::default()
                },
                "test",
            )
            .unwrap();
        assert_eq!((a.status.as_str(), a.priority), ("open", 5));

        let (updated, reproject) = p
            .ledger()
            .update(
                a.id,
                &ItemUpdate {
                    status: Some("in_progress".into()),
                    add_refs: vec![("commit".into(), "abc123".into())],
                    note: Some("dispatched".into()),
                    actor: "orchestrator".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(updated.status, "in_progress");
        assert!(!reproject, "status flips never re-project");

        let detail = p.ledger().get(a.id).unwrap();
        assert_eq!(detail.refs.len(), 1);
        assert_eq!(detail.refs[0].r#ref, "abc123");
        // created + transition events, newest first.
        assert_eq!(detail.events.len(), 2);
        assert_eq!(detail.events[0].to_status.as_deref(), Some("in_progress"));
        assert_eq!(detail.events[0].note.as_deref(), Some("dispatched"));

        // Description change flags re-projection.
        let (_, reproject) = p
            .ledger()
            .update(
                a.id,
                &ItemUpdate {
                    description: Some("make it real, but better".into()),
                    actor: "test".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(reproject);
    }

    #[test]
    fn a_note_without_a_status_change_is_appended_to_the_history() {
        let (_d, p) = partition();
        let a = add_task(&p, "reviewed");
        for status in [None, Some("open".to_string())] {
            p.ledger()
                .update(
                    a.id,
                    &ItemUpdate {
                        status: status.clone(),
                        note: Some(format!("verdict with status {status:?}")),
                        actor: "reviewer".into(),
                        ..Default::default()
                    },
                )
                .unwrap();
            let latest = p.ledger().get(a.id).unwrap().events.remove(0);
            assert_eq!(latest.note, Some(format!("verdict with status {status:?}")));
            assert_eq!(latest.actor, "reviewer");
            assert_eq!(latest.from_status.as_deref(), Some("open"));
            assert_eq!(latest.to_status.as_deref(), Some("open"));
        }
        assert_eq!(p.ledger().get(a.id).unwrap().events.len(), 3);
    }

    #[test]
    fn cas_guard_refuses_racing_transitions() {
        let (_d, p) = partition();
        let a = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "task".into(),
                    title: "t".into(),
                    description: "".into(),
                    priority: 0,
                    requires: vec![],
                    ..Default::default()
                },
                "test",
            )
            .unwrap();
        p.ledger()
            .update(
                a.id,
                &ItemUpdate {
                    status: Some("in_progress".into()),
                    actor: "one".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let err = p
            .ledger()
            .update(
                a.id,
                &ItemUpdate {
                    status: Some("in_progress".into()),
                    expect_status: Some("open".into()),
                    actor: "two".into(),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::StatusConflict { .. }), "{err}");
    }

    #[test]
    fn frontier_is_derived_from_deps() {
        let (_d, p) = partition();
        let a = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "phase".into(),
                    title: "a".into(),
                    description: "".into(),
                    priority: 2,
                    requires: vec![],
                    ..Default::default()
                },
                "t",
            )
            .unwrap();
        let b = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "phase".into(),
                    title: "b".into(),
                    description: "".into(),
                    priority: 1,
                    requires: vec![a.id],
                    ..Default::default()
                },
                "t",
            )
            .unwrap();
        let c = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "phase".into(),
                    title: "c".into(),
                    description: "".into(),
                    priority: 3,
                    requires: vec![],
                    ..Default::default()
                },
                "t",
            )
            .unwrap();

        let ready = p
            .ledger()
            .list(&ItemFilter {
                ready: true,
                ..Default::default()
            })
            .unwrap();
        let ids: Vec<i64> = ready.iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![c.id, a.id], "priority order; b blocked by a");

        p.ledger()
            .update(
                a.id,
                &ItemUpdate {
                    status: Some("done".into()),
                    actor: "t".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let ready = p
            .ledger()
            .list(&ItemFilter {
                ready: true,
                ..Default::default()
            })
            .unwrap();
        let ids: Vec<i64> = ready.iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![c.id, b.id], "b unblocked once a is done");
    }

    #[test]
    fn cycles_and_unknown_vocab_are_refused() {
        let (_d, p) = partition();
        let a = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "t".into(),
                    title: "a".into(),
                    description: "".into(),
                    priority: 0,
                    requires: vec![],
                    ..Default::default()
                },
                "t",
            )
            .unwrap();
        let b = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "t".into(),
                    title: "b".into(),
                    description: "".into(),
                    priority: 0,
                    requires: vec![a.id],
                    ..Default::default()
                },
                "t",
            )
            .unwrap();
        let c = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "t".into(),
                    title: "c".into(),
                    description: "".into(),
                    priority: 0,
                    requires: vec![b.id],
                    ..Default::default()
                },
                "t",
            )
            .unwrap();
        // a -> b -> c exists as deps of; adding a requires c closes the loop.
        let err = p.ledger().link(a.id, &[c.id]).unwrap_err();
        assert!(matches!(err, StoreError::DependencyCycle { .. }), "{err}");
        let err = p.ledger().link(a.id, &[a.id]).unwrap_err();
        assert!(matches!(err, StoreError::DependencyCycle { .. }), "{err}");

        let err = p
            .ledger()
            .update(
                a.id,
                &ItemUpdate {
                    status: Some("ready".into()),
                    actor: "t".into(),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::UnknownVocab { .. }), "{err}");
        let err = p
            .ledger()
            .update(
                a.id,
                &ItemUpdate {
                    add_refs: vec![("branch".into(), "x".into())],
                    actor: "t".into(),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::UnknownVocab { .. }), "{err}");
        let err = p.ledger().get(999).unwrap_err();
        assert!(matches!(err, StoreError::ItemNotFound(999)), "{err}");
    }

    // ── D1 (item 27): docket transition table ──────────────────────────

    const T0: &str = "2026-01-01T00:00:00Z";
    const T_LEASE: &str = "2026-01-01T01:00:00Z";
    const T_PAST: &str = "2026-01-01T02:00:00Z";

    fn add_task(p: &Partition, title: &str) -> Item {
        p.ledger()
            .add(
                &NewItem {
                    item_type: "task".into(),
                    title: title.into(),
                    ..Default::default()
                },
                "orch",
            )
            .unwrap()
    }

    fn claim(p: &Partition, id: i64) -> Item {
        p.ledger()
            .transition(
                id,
                Transition::Claim {
                    agent_id: "agent-1".into(),
                    lease_until: T_LEASE.into(),
                    mode: Some("edit".into()),
                    gate_agent_id: Some("gate-1".into()),
                    // Per-item worktree: D2's edit-claim exclusivity
                    // would refuse a second simultaneous "/wt/1".
                    worktree: Some(format!("/wt/{id}")),
                    expected_epoch: None,
                },
                "agent-1",
                T0,
            )
            .unwrap()
    }

    #[test]
    fn d1_legal_walk_claim_block_unblock_propose_accept() {
        let (_d, p) = partition();
        let a = add_task(&p, "walk");
        assert_eq!(a.claim_epoch, 0);
        assert_eq!(a.claim_agent_id, None);

        let claimed = claim(&p, a.id);
        assert_eq!(claimed.status, "in_progress");
        assert_eq!(claimed.claim_epoch, 1, "claim bumps epoch");
        assert_eq!(claimed.claim_agent_id.as_deref(), Some("agent-1"));
        assert_eq!(claimed.lease_until.as_deref(), Some(T_LEASE));
        assert_eq!(claimed.mode.as_deref(), Some("edit"));
        assert_eq!(claimed.gate_agent_id.as_deref(), Some("gate-1"));
        assert_eq!(claimed.worktree.as_deref(), Some("/wt/1"));

        p.ledger()
            .upsert_checklist_entry(a.id, 0, "write tests", true)
            .unwrap();
        p.ledger()
            .upsert_checklist_entry(a.id, 1, "implement", true)
            .unwrap();

        let blocked = p
            .ledger()
            .transition(
                a.id,
                Transition::Block {
                    event_id: Some("01M8DBLOCKER000000000001".into()),
                },
                "agent-1",
                T0,
            )
            .unwrap();
        assert_eq!(blocked.status, "blocked");
        assert_eq!(
            blocked.lease_until.as_deref(),
            Some(T_LEASE),
            "block keeps (pauses) the lease"
        );
        assert_eq!(blocked.claim_epoch, 1);
        assert_eq!(
            p.ledger().unresolved_blockers(a.id).unwrap(),
            ["01M8DBLOCKER000000000001"]
        );

        let unblocked = p
            .ledger()
            .transition(a.id, Transition::Unblock, "orch", T0)
            .unwrap();
        assert_eq!(unblocked.status, "in_progress");
        assert_eq!(unblocked.claim_epoch, 1);
        assert!(
            p.ledger().unresolved_blockers(a.id).unwrap().is_empty(),
            "unblock resolves the item's blockers"
        );

        let proposed = p
            .ledger()
            .transition(
                a.id,
                Transition::Propose {
                    evidence: vec!["plan/b:items:1".into()],
                },
                "agent-1",
                T0,
            )
            .unwrap();
        assert_eq!(proposed.status, "awaiting_review");
        assert_eq!(proposed.proposal_epoch, Some(1), "binds current epoch");
        assert_eq!(
            proposed.proposal_evidence_json.as_deref(),
            Some(r#"["plan/b:items:1"]"#)
        );
        let digest = p.ledger().checklist_digest(a.id).unwrap();
        assert_eq!(
            proposed.proposal_checklist_digest.as_deref(),
            Some(&*digest)
        );

        let accepted = p
            .ledger()
            .transition(a.id, Transition::Accept, "gate-1", T0)
            .unwrap();
        assert_eq!(accepted.status, "done");
        assert_eq!(accepted.claim_epoch, 1);

        // A bundle item references space state BY REFERENCE: the
        // existing record ref_type carries `space:items:n` /
        // `space:events:id` pointers — no new ref_type (D1 frozen).
        p.ledger()
            .update(
                a.id,
                &ItemUpdate {
                    add_refs: vec![
                        ("record".into(), "space:items:7".into()),
                        (
                            "record".into(),
                            "space:events:01M8DEVENT00000000000009".into(),
                        ),
                    ],
                    actor: "orch".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let detail = p.ledger().get(a.id).unwrap();
        let mut refs: Vec<&str> = detail.refs.iter().map(|r| r.r#ref.as_str()).collect();
        refs.sort_unstable();
        assert_eq!(
            refs,
            ["space:events:01M8DEVENT00000000000009", "space:items:7"]
        );

        // Every transition appended an item_event in the same tx.
        let detail = p.ledger().get(a.id).unwrap();
        let tos: Vec<&str> = detail
            .events
            .iter()
            .filter_map(|e| e.to_status.as_deref())
            .collect();
        assert_eq!(
            tos,
            [
                "done",
                "awaiting_review",
                "in_progress",
                "blocked",
                "in_progress",
                "open"
            ],
            "newest-first event trail"
        );
    }

    #[test]
    fn d1_illegal_transitions_refuse_and_leave_row_unchanged() {
        let (_d, p) = partition();
        let a = add_task(&p, "illegal");
        // From open: everything but claim/cancel is illegal.
        for t in [
            Transition::Release,
            Transition::Block { event_id: None },
            Transition::Unblock,
            Transition::Propose { evidence: vec![] },
            Transition::Accept,
            Transition::Reject,
        ] {
            let before = p.ledger().get(a.id).unwrap().item;
            let err = p.ledger().transition(a.id, t, "x", T0).unwrap_err();
            assert!(
                matches!(err, StoreError::IllegalTransition { ref from, .. } if from == "open"),
                "{err}"
            );
            assert_eq!(
                p.ledger().get(a.id).unwrap().item,
                before,
                "row unchanged after refusal"
            );
        }
        // Double claim refuses naming from/to.
        claim(&p, a.id);
        let err = p
            .ledger()
            .transition(
                a.id,
                Transition::Claim {
                    agent_id: "agent-2".into(),
                    lease_until: T_LEASE.into(),
                    mode: None,
                    gate_agent_id: None,
                    worktree: None,
                    expected_epoch: None,
                },
                "agent-2",
                T0,
            )
            .unwrap_err();
        match &err {
            StoreError::IllegalTransition { from, to, .. } => {
                assert_eq!((from.as_str(), to.as_str()), ("in_progress", "in_progress"));
            }
            other => panic!("expected IllegalTransition, got {other}"),
        }
        // Terminal rows refuse everything, including cancel.
        p.ledger()
            .transition(a.id, Transition::Cancel, "orch", T0)
            .unwrap();
        assert_eq!(p.ledger().get(a.id).unwrap().item.status, "dropped");
        let err = p
            .ledger()
            .transition(a.id, Transition::Cancel, "orch", T0)
            .unwrap_err();
        assert!(matches!(err, StoreError::IllegalTransition { .. }), "{err}");
        // Bad mode / bad lease refuse before any mutation.
        let b = add_task(&p, "bad mode");
        let err = p
            .ledger()
            .transition(
                b.id,
                Transition::Claim {
                    agent_id: "a".into(),
                    lease_until: T_LEASE.into(),
                    mode: Some("write".into()),
                    gate_agent_id: None,
                    worktree: None,
                    expected_epoch: None,
                },
                "a",
                T0,
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::UnknownVocab { .. }), "{err}");
        assert_eq!(p.ledger().get(b.id).unwrap().item.status, "open");
        let err = p
            .ledger()
            .transition(
                b.id,
                Transition::Claim {
                    agent_id: "a".into(),
                    lease_until: "not-a-time".into(),
                    mode: None,
                    gate_agent_id: None,
                    worktree: None,
                    expected_epoch: None,
                },
                "a",
                T0,
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::InvalidTimestamp(_)), "{err}");
    }

    #[test]
    fn d1_release_keeps_epoch_and_reject_clears_proposal() {
        let (_d, p) = partition();
        let a = add_task(&p, "release");
        claim(&p, a.id);
        let released = p
            .ledger()
            .transition(a.id, Transition::Release, "agent-1", T0)
            .unwrap();
        assert_eq!(released.status, "open");
        assert_eq!(released.claim_epoch, 1, "release leaves epoch unchanged");
        assert_eq!(released.lease_until, None);
        assert_eq!(released.claim_agent_id, None);
        // Re-claim bumps again.
        let reclaimed = claim(&p, a.id);
        assert_eq!(reclaimed.claim_epoch, 2);
        let proposed = p
            .ledger()
            .transition(
                a.id,
                Transition::Propose { evidence: vec![] },
                "agent-1",
                T0,
            )
            .unwrap();
        assert_eq!(proposed.proposal_epoch, Some(2));
        let rejected = p
            .ledger()
            .transition(a.id, Transition::Reject, "gate-1", T0)
            .unwrap();
        assert_eq!(rejected.status, "in_progress");
        assert_eq!(rejected.proposal_epoch, None, "reject clears proposal");
        assert_eq!(rejected.proposal_evidence_json, None);
        assert_eq!(rejected.proposal_checklist_digest, None);
        assert_eq!(rejected.claim_epoch, 2, "epoch survives reject");
    }

    #[test]
    fn d1_frozen_expiry_releases_only_in_progress() {
        let (_d, p) = partition();
        let running = add_task(&p, "running");
        let blocked = add_task(&p, "blocked");
        let review = add_task(&p, "review");
        claim(&p, running.id);
        claim(&p, blocked.id);
        claim(&p, review.id);
        p.ledger()
            .transition(
                blocked.id,
                Transition::Block { event_id: None },
                "agent-1",
                T0,
            )
            .unwrap();
        p.ledger()
            .transition(
                review.id,
                Transition::Propose { evidence: vec![] },
                "agent-1",
                T0,
            )
            .unwrap();
        let blocked_before = p.ledger().get(blocked.id).unwrap();
        let review_before = p.ledger().get(review.id).unwrap();

        // Sweep at lease + 1h.
        let released = p.ledger().expire_leases("sweeper", T_PAST).unwrap();
        assert_eq!(released, [running.id], "only in_progress releases");
        let after = p.ledger().get(running.id).unwrap().item;
        assert_eq!(after.status, "open");
        assert_eq!(after.claim_epoch, 2, "expiry bumps epoch");
        assert_eq!(after.lease_until, None);
        assert_eq!(after.claim_agent_id, None);

        // Blocked and awaiting_review are byte-identical (rows + events).
        assert_eq!(p.ledger().get(blocked.id).unwrap(), blocked_before);
        assert_eq!(p.ledger().get(review.id).unwrap(), review_before);

        // Direct expire on a frozen row is a no-op returning the row,
        // and expire before the lease elapses is a no-op too.
        let frozen = p
            .ledger()
            .transition(review.id, Transition::Expire, "sweeper", T_PAST)
            .unwrap();
        assert_eq!(frozen, review_before.item);
        let fresh = add_task(&p, "fresh");
        claim(&p, fresh.id);
        let noop = p
            .ledger()
            .transition(fresh.id, Transition::Expire, "sweeper", T0)
            .unwrap();
        assert_eq!(noop.status, "in_progress");
        assert_eq!(noop.claim_epoch, 1);
        let released = p.ledger().expire_leases("sweeper", T_PAST).unwrap();
        assert_eq!(released, [fresh.id]);
        assert!(
            p.ledger()
                .expire_leases("sweeper", T_PAST)
                .unwrap()
                .is_empty(),
            "sweep is idempotent"
        );
    }

    #[test]
    fn d1_update_cannot_set_awaiting_review_or_claim_columns() {
        let (_d, p) = partition();
        let a = add_task(&p, "caller");
        claim(&p, a.id);
        // status='awaiting_review' refuses even with a matching CAS guard.
        let err = p
            .ledger()
            .update(
                a.id,
                &ItemUpdate {
                    status: Some("awaiting_review".into()),
                    expect_status: Some("in_progress".into()),
                    actor: "agent-1".into(),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::TransitionRefused { .. }), "{err}");
        assert_eq!(p.ledger().get(a.id).unwrap().item.status, "in_progress");
        // Claim/proposal columns are unreachable through the data hatch:
        // keys named like the columns ride as inert JSON only.
        let (item, _) = p
            .ledger()
            .update(
                a.id,
                &ItemUpdate {
                    data: Some(
                        r#"{"claim_epoch":99,"claim_agent_id":"evil","proposal_epoch":7,"lease_until":"2999-01-01T00:00:00Z"}"#
                            .into(),
                    ),
                    actor: "agent-1".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(item.claim_epoch, 1);
        assert_eq!(item.claim_agent_id.as_deref(), Some("agent-1"));
        assert_eq!(item.proposal_epoch, None);
        assert_eq!(item.lease_until.as_deref(), Some(T_LEASE));
        // Once proposed, update cannot move status at all (only the
        // transition table may end a review).
        p.ledger()
            .transition(
                a.id,
                Transition::Propose { evidence: vec![] },
                "agent-1",
                T0,
            )
            .unwrap();
        let err = p
            .ledger()
            .update(
                a.id,
                &ItemUpdate {
                    status: Some("done".into()),
                    expect_status: Some("awaiting_review".into()),
                    actor: "gate-1".into(),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::TransitionRefused { .. }), "{err}");
        assert_eq!(p.ledger().get(a.id).unwrap().item.status, "awaiting_review");
        // Field-only updates under review still work.
        let (item, _) = p
            .ledger()
            .update(
                a.id,
                &ItemUpdate {
                    priority: Some(9),
                    expect_status: Some("awaiting_review".into()),
                    actor: "orch".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(item.priority, 9);
    }

    #[test]
    fn d1_checklist_digest_changes_iff_idx_text_done_changes() {
        let (_d, p) = partition();
        let a = add_task(&p, "digest");
        let empty = p.ledger().checklist_digest(a.id).unwrap();
        assert_eq!(
            empty, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "sha256 of the empty checklist"
        );
        p.ledger()
            .upsert_checklist_entry(a.id, 0, "one", false)
            .unwrap();
        let d1 = p.ledger().checklist_digest(a.id).unwrap();
        assert_ne!(d1, empty);
        // Re-upserting the identical entry changes nothing.
        p.ledger()
            .upsert_checklist_entry(a.id, 0, "one", false)
            .unwrap();
        assert_eq!(p.ledger().checklist_digest(a.id).unwrap(), d1);
        // done flip changes it.
        p.ledger()
            .upsert_checklist_entry(a.id, 0, "one", true)
            .unwrap();
        let d2 = p.ledger().checklist_digest(a.id).unwrap();
        assert_ne!(d2, d1);
        // text change changes it.
        p.ledger()
            .upsert_checklist_entry(a.id, 0, "uno", true)
            .unwrap();
        assert_ne!(p.ledger().checklist_digest(a.id).unwrap(), d2);
        // idx change changes it (same text at a new position).
        let d3 = p.ledger().checklist_digest(a.id).unwrap();
        p.ledger()
            .upsert_checklist_entry(a.id, 5, "uno", true)
            .unwrap();
        assert_ne!(p.ledger().checklist_digest(a.id).unwrap(), d3);
        // Exact frozen spelling: 'idx|done|text' lines, done as 0|1.
        let entries = p.ledger().checklist(a.id).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            (entries[0].idx, entries[0].done, entries[0].text.as_str()),
            (0, true, "uno")
        );
    }

    #[test]
    fn d1_accept_revalidates_digest_and_blockers() {
        let (_d, p) = partition();
        let a = add_task(&p, "stale");
        claim(&p, a.id);
        p.ledger()
            .upsert_checklist_entry(a.id, 0, "done thing", true)
            .unwrap();
        p.ledger()
            .transition(
                a.id,
                Transition::Propose { evidence: vec![] },
                "agent-1",
                T0,
            )
            .unwrap();
        // Checklist mutated after proposal: digest no longer binds.
        p.ledger()
            .upsert_checklist_entry(a.id, 1, "sneaky", false)
            .unwrap();
        let err = p
            .ledger()
            .transition(a.id, Transition::Accept, "gate-1", T0)
            .unwrap_err();
        // D2: the refusal NAMES the failed check.
        assert!(matches!(err, StoreError::ChecklistChanged { .. }), "{err}");
        assert_eq!(p.ledger().get(a.id).unwrap().item.status, "awaiting_review");
        // Reject, re-propose (fresh digest), then an unresolved blocker
        // recorded mid-review also refuses accept.
        p.ledger()
            .transition(a.id, Transition::Reject, "gate-1", T0)
            .unwrap();
        p.ledger()
            .transition(
                a.id,
                Transition::Propose { evidence: vec![] },
                "agent-1",
                T0,
            )
            .unwrap();
        p.ledger()
            .add_blocker(a.id, "01M8DBLOCKER000000000002")
            .unwrap();
        let err = p
            .ledger()
            .transition(a.id, Transition::Accept, "gate-1", T0)
            .unwrap_err();
        assert!(
            matches!(err, StoreError::BlockersOpen { count: 1, .. }),
            "{err}"
        );
        assert!(p
            .ledger()
            .resolve_blocker(a.id, "01M8DBLOCKER000000000002")
            .unwrap());
        let accepted = p
            .ledger()
            .transition(a.id, Transition::Accept, "gate-1", T0)
            .unwrap();
        assert_eq!(accepted.status, "done");
    }

    #[test]
    fn d1_cancel_any_non_terminal_including_frozen_review() {
        let (_d, p) = partition();
        let a = add_task(&p, "cancel me");
        claim(&p, a.id);
        p.ledger()
            .transition(
                a.id,
                Transition::Propose { evidence: vec![] },
                "agent-1",
                T0,
            )
            .unwrap();
        // Frozen past lease, but the owner can still cancel (repair path).
        let cancelled = p
            .ledger()
            .transition(a.id, Transition::Cancel, "owner", T_PAST)
            .unwrap();
        assert_eq!(cancelled.status, "dropped");
        assert_eq!(cancelled.lease_until, None);
        assert_eq!(cancelled.proposal_epoch, None);
    }

    // ── D2 (item 36): claim race, guards, typed gate refusals ─────────

    fn claim_as(
        p: &Partition,
        id: i64,
        agent: &str,
        mode: Option<&str>,
        worktree: Option<String>,
        expected_epoch: Option<i64>,
    ) -> Result<Item> {
        p.ledger().transition(
            id,
            Transition::Claim {
                agent_id: agent.into(),
                lease_until: T_LEASE.into(),
                mode: mode.map(str::to_string),
                gate_agent_id: Some("gate-1".into()),
                worktree,
                expected_epoch,
            },
            agent,
            T0,
        )
    }

    fn propose(p: &Partition, id: i64, agent: &str) -> Result<Item> {
        p.ledger().transition(
            id,
            Transition::Propose {
                evidence: vec!["plan/b:items:1".into()],
            },
            agent,
            T0,
        )
    }

    // (a) Two SEPARATE Partition connections race one item from two
    // threads released on one barrier: exactly one holder, the loser
    // sees the winner's epoch, and one claim event row exists.
    #[test]
    fn d2_double_claim_two_connections_exactly_one_holder() {
        use std::sync::{Arc, Barrier};
        let dir = tempfile::tempdir().unwrap();
        let m = Manifest {
            brain: BrainName::parse("plan/b").unwrap(),
            description: String::new(),
            origin: HostOrigin::new("tester", "testhost").unwrap(),
            model: "m".into(),
            model_revision: "r".into(),
            model_dim: 8,
            pinned: false,
            default_window_days: None,
            created_at: Utc::now(),
        };
        let path = dir.path().join("b");
        let p1 = Arc::new(Partition::create(&path, &m).unwrap());
        let a = add_task(&p1, "race me");
        // A second, independent connection to the same state.sqlite.
        let p2 = Arc::new(Partition::open(&path).unwrap());

        let barrier = Arc::new(Barrier::new(2));
        let race = |p: Arc<Partition>, agent: &'static str| {
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                claim_as(&p, a.id, agent, Some("read"), None, Some(0))
                    .map(|i| (agent, i.claim_epoch))
            })
        };
        let h1 = race(p1.clone(), "agent-1");
        let h2 = race(p2.clone(), "agent-2");
        let results = [h1.join().unwrap(), h2.join().unwrap()];

        let winners: Vec<_> = results.iter().filter_map(|r| r.as_ref().ok()).collect();
        let losers: Vec<_> = results.iter().filter_map(|r| r.as_ref().err()).collect();
        assert_eq!(winners.len(), 1, "exactly one holder: {results:?}");
        assert_eq!(losers.len(), 1, "exactly one loser: {results:?}");
        assert_eq!(winners[0].1, 1, "winner holds epoch 1");
        match losers[0] {
            StoreError::StatusConflict {
                actual_epoch: Some(1),
                ..
            } => {}
            other => panic!("loser must see the winner's epoch, got {other}"),
        }
        let detail = p1.ledger().get(a.id).unwrap();
        assert_eq!(
            detail.item.claim_agent_id.as_deref(),
            Some(winners[0].0),
            "the stored holder is the CAS winner"
        );
        let claims = detail
            .events
            .iter()
            .filter(|e| e.note.as_deref() == Some("claim"))
            .count();
        assert_eq!(claims, 1, "exactly one claim event row");
        // Classification data (OUT clause): ready_at / first_claim are
        // the created (->open) and first claim item_events — no table.
        assert!(
            detail
                .events
                .iter()
                .any(|e| e.from_status.is_none() && e.to_status.as_deref() == Some("open")),
            "creation event stamps the item's ready origin"
        );
    }

    // (b) Stale epoch: a proposal bound to epoch 1 cannot be accepted
    // once the claim has been reassigned (epoch 2); the new holder
    // rejects the stale proposal, re-proposes at epoch 2, accepts.
    // Plus the real expire+reclaim walk on a second item.
    #[test]
    fn d2_stale_epoch_proposal_refused_then_new_holder_accepts() {
        let (_d, p) = partition();
        let a = add_task(&p, "stale epoch");
        claim_as(&p, a.id, "agent-1", Some("read"), None, Some(0)).unwrap();
        propose(&p, a.id, "agent-1").unwrap();
        // Simulate a reassign that bumped the epoch under the frozen
        // proposal (the hazard epoch binding exists for; the pure
        // transition table never produces it, a repair path could).
        {
            let conn = p.conn();
            conn.execute(
                "UPDATE items SET claim_epoch = 2, claim_agent_id = 'agent-2' WHERE id = ?1",
                params![a.id],
            )
            .unwrap();
        }
        let err = p
            .ledger()
            .transition(a.id, Transition::Accept, "gate-1", T0)
            .unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::EpochStale {
                    proposal_epoch: Some(1),
                    claim_epoch: 2,
                    ..
                }
            ),
            "{err}"
        );
        assert_eq!(
            p.ledger().get(a.id).unwrap().item.status,
            "awaiting_review",
            "proposal stays frozen for disposition"
        );
        // Gate rejects the stale proposal; epoch-2 holder re-proposes
        // at the SAME (current) epoch and accepts cleanly.
        p.ledger()
            .transition(a.id, Transition::Reject, "gate-1", T0)
            .unwrap();
        let reproposed = propose(&p, a.id, "agent-2").unwrap();
        assert_eq!(reproposed.proposal_epoch, Some(2));
        let accepted = p
            .ledger()
            .transition(a.id, Transition::Accept, "gate-1", T0)
            .unwrap();
        assert_eq!(accepted.status, "done");

        // Real expire+reclaim: epoch advances, new holder binds fresh.
        let b = add_task(&p, "expire reclaim");
        claim_as(&p, b.id, "agent-1", Some("read"), None, Some(0)).unwrap();
        let released = p.ledger().expire_leases("sweeper", T_PAST).unwrap();
        assert_eq!(released, [b.id]);
        let reclaimed = claim_as(&p, b.id, "agent-2", Some("read"), None, Some(2)).unwrap();
        assert_eq!(reclaimed.claim_epoch, 3);
        propose(&p, b.id, "agent-2").unwrap();
        assert_eq!(
            p.ledger()
                .transition(b.id, Transition::Accept, "gate-1", T0)
                .unwrap()
                .status,
            "done"
        );
    }

    // (c) Checklist flip and blocker landing after propose refuse
    // accept with the NAMED check; re-propose / resolve unblocks.
    #[test]
    fn d2_accept_names_checklist_and_blocker_refusals() {
        let (_d, p) = partition();
        let a = add_task(&p, "gate checks");
        claim_as(&p, a.id, "agent-1", Some("read"), None, None).unwrap();
        p.ledger()
            .upsert_checklist_entry(a.id, 0, "thing", true)
            .unwrap();
        propose(&p, a.id, "agent-1").unwrap();
        p.ledger()
            .upsert_checklist_entry(a.id, 0, "thing", false)
            .unwrap();
        let err = p
            .ledger()
            .transition(a.id, Transition::Accept, "gate-1", T0)
            .unwrap_err();
        assert!(matches!(err, StoreError::ChecklistChanged { .. }), "{err}");
        p.ledger()
            .transition(a.id, Transition::Reject, "gate-1", T0)
            .unwrap();
        propose(&p, a.id, "agent-1").unwrap();
        p.ledger()
            .add_blocker(a.id, "01M8DBLOCKER000000000099")
            .unwrap();
        let err = p
            .ledger()
            .transition(a.id, Transition::Accept, "gate-1", T0)
            .unwrap_err();
        assert!(
            matches!(err, StoreError::BlockersOpen { count: 1, .. }),
            "{err}"
        );
        p.ledger()
            .resolve_blocker(a.id, "01M8DBLOCKER000000000099")
            .unwrap();
        assert_eq!(
            p.ledger()
                .transition(a.id, Transition::Accept, "gate-1", T0)
                .unwrap()
                .status,
            "done"
        );
    }

    // (d) Read-intent holders propose/accept; edit claims need and
    // exclusively hold a worktree; read claims ignore it.
    #[test]
    fn d2_worktree_guards_and_read_mode_walk() {
        let (_d, p) = partition();
        let a = add_task(&p, "editor");
        let b = add_task(&p, "second editor");
        let c = add_task(&p, "reader");
        // Edit without a worktree refuses.
        let err = claim_as(&p, a.id, "agent-1", Some("edit"), None, None).unwrap_err();
        assert!(matches!(err, StoreError::TransitionRefused { .. }), "{err}");
        assert_eq!(p.ledger().get(a.id).unwrap().item.status, "open");
        claim_as(
            &p,
            a.id,
            "agent-1",
            Some("edit"),
            Some("/wt/shared".into()),
            None,
        )
        .unwrap();
        // Same worktree, second edit claim: held.
        let err = claim_as(
            &p,
            b.id,
            "agent-2",
            Some("edit"),
            Some("/wt/shared".into()),
            None,
        )
        .unwrap_err();
        assert!(
            matches!(err, StoreError::WorktreeHeld { held_by, .. } if held_by == a.id),
            "{err}"
        );
        // A read claim naming the same worktree passes, then walks
        // propose -> accept (mode never gates propose/accept).
        claim_as(
            &p,
            c.id,
            "agent-3",
            Some("read"),
            Some("/wt/shared".into()),
            None,
        )
        .unwrap();
        propose(&p, c.id, "agent-3").unwrap();
        assert_eq!(
            p.ledger()
                .transition(c.id, Transition::Accept, "gate-1", T0)
                .unwrap()
                .status,
            "done"
        );
    }

    // ── item 64 (review codex-20261204-060313-de0a, bus) ───────────────

    // F12: worktree ownership belongs to EDIT claims alone, in either
    // claim order, and a read row that already carries a worktree
    // (stored before this rule) never excludes an editor either.
    #[test]
    fn i64_read_claim_never_blocks_editor_in_either_order() {
        let (_d, p) = partition();
        let (r1, e1, r2, e2) = (
            add_task(&p, "reader first"),
            add_task(&p, "editor after reader"),
            add_task(&p, "legacy reader row"),
            add_task(&p, "editor after legacy row"),
        );
        // Reader first, then an editor on the same path.
        claim_as(
            &p,
            r1.id,
            "agent-r",
            Some("read"),
            Some("/wt/a".into()),
            None,
        )
        .unwrap();
        claim_as(
            &p,
            e1.id,
            "agent-e",
            Some("edit"),
            Some("/wt/a".into()),
            None,
        )
        .expect("a read holder never owns the worktree");
        // Editor first, then a reader (already legal) — and a second
        // editor still conflicts with the real owner.
        let err = claim_as(
            &p,
            add_task(&p, "e").id,
            "agent-x",
            Some("edit"),
            Some("/wt/a".into()),
            None,
        )
        .unwrap_err();
        assert!(
            matches!(err, StoreError::WorktreeHeld { held_by, .. } if held_by == e1.id),
            "the edit owner, not the reader, is named: {err}"
        );
        // A pre-existing read row carrying a worktree string.
        claim_as(&p, r2.id, "agent-r2", Some("read"), None, None).unwrap();
        p.conn()
            .execute(
                "UPDATE items SET worktree = '/wt/legacy' WHERE id = ?1",
                params![r2.id],
            )
            .unwrap();
        claim_as(
            &p,
            e2.id,
            "agent-e2",
            Some("edit"),
            Some("/wt/legacy".into()),
            None,
        )
        .expect("a legacy read row with a worktree never excludes an editor");
        // Read/ask claims no longer store a worktree at all.
        assert_eq!(p.ledger().get(r1.id).unwrap().item.worktree, None);
    }

    fn edit(p: &Partition, id: i64, agent: &str) -> Result<Item> {
        claim_as(p, id, agent, Some("edit"), Some("/wt/shared".into()), None)
    }

    /// A plain status update by the claim holder `agent`.
    fn set_status(p: &Partition, id: i64, agent: &str, status: &str) -> Result<(Item, bool)> {
        p.ledger().update(
            id,
            &ItemUpdate {
                status: Some(status.into()),
                actor: agent.into(),
                holder_agent_id: Some(agent.into()),
                ..Default::default()
            },
        )
    }

    fn editors_of_shared(p: &Partition) -> i64 {
        p.conn()
            .query_row(
                "SELECT COUNT(*) FROM items WHERE status = 'in_progress' \
                 AND mode = 'edit' AND worktree = '/wt/shared'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }

    // A claim that is paused or under review still owns its worktree:
    // its holder resumes (or the gate rejects) without re-claiming.
    #[test]
    fn paused_and_proposed_edit_claims_keep_their_worktree() {
        for pause in ["blocked", "awaiting_review"] {
            let (_d, p) = partition();
            let (a, b) = (add_task(&p, "first"), add_task(&p, "second"));
            // A lease far beyond the wall clock `update` reads.
            p.ledger()
                .transition(
                    a.id,
                    Transition::Claim {
                        agent_id: "agent-1".into(),
                        lease_until: "2999-01-01T00:00:00Z".into(),
                        mode: Some("edit".into()),
                        gate_agent_id: None,
                        worktree: Some("/wt/shared".into()),
                        expected_epoch: None,
                    },
                    "agent-1",
                    T0,
                )
                .unwrap();
            if pause == "blocked" {
                set_status(&p, a.id, "agent-1", "blocked").unwrap();
            } else {
                propose(&p, a.id, "agent-1").unwrap();
            }
            let err = edit(&p, b.id, "agent-2").unwrap_err();
            assert!(
                matches!(err, StoreError::WorktreeHeld { held_by, .. } if held_by == a.id),
                "{pause}: {err}"
            );
            if pause == "blocked" {
                set_status(&p, a.id, "agent-1", "in_progress").unwrap();
            } else {
                p.ledger()
                    .transition(a.id, Transition::Reject, "gate-1", T0)
                    .unwrap();
            }
            assert_eq!(editors_of_shared(&p), 1, "{pause}");
        }
    }

    // A lapsed blocked claim no longer holds its worktree, so it
    // cannot come back over the editor who took it.
    #[test]
    fn lapsed_blocked_claim_frees_its_worktree_and_cannot_unblock_over_it() {
        let (_d, p) = partition();
        let (a, b) = (add_task(&p, "lapsed"), add_task(&p, "successor"));
        edit(&p, a.id, "agent-1").unwrap();
        p.ledger()
            .transition(a.id, Transition::Block { event_id: None }, "agent-1", T0)
            .unwrap();
        p.ledger()
            .transition(
                b.id,
                Transition::Claim {
                    agent_id: "agent-2".into(),
                    lease_until: "2999-01-01T00:00:00Z".into(),
                    mode: Some("edit".into()),
                    gate_agent_id: None,
                    worktree: Some("/wt/shared".into()),
                    expected_epoch: None,
                },
                "agent-2",
                T_PAST,
            )
            .unwrap();
        let err = p
            .ledger()
            .transition(a.id, Transition::Unblock, "orch", T_PAST)
            .unwrap_err();
        assert!(
            matches!(err, StoreError::WorktreeHeld { held_by, .. } if held_by == b.id),
            "{err}"
        );
        assert_eq!(editors_of_shared(&p), 1);
    }

    // A finished item keeps its claim columns, so reopening it by
    // plain update takes the worktree back and meets the same guard.
    #[test]
    fn reopening_a_finished_edit_claim_respects_the_worktree_holder() {
        let (_d, p) = partition();
        let (a, b) = (add_task(&p, "done"), add_task(&p, "next"));
        edit(&p, a.id, "agent-1").unwrap();
        propose(&p, a.id, "agent-1").unwrap();
        p.ledger()
            .transition(a.id, Transition::Accept, "gate-1", T0)
            .unwrap();
        edit(&p, b.id, "agent-2").unwrap();
        for status in ["in_progress", "blocked"] {
            let err = set_status(&p, a.id, "agent-1", status).unwrap_err();
            assert!(
                matches!(err, StoreError::WorktreeHeld { held_by, .. } if held_by == b.id),
                "{status}: {err}"
            );
        }
        assert_eq!(p.ledger().get(a.id).unwrap().item.status, "done");
        assert_eq!(editors_of_shared(&p), 1);
    }

    // Release ends the claim: the mode and worktree it leaves on the
    // row hold nothing, whatever status the item is given next.
    #[test]
    fn a_released_claim_holds_no_worktree() {
        let (_d, p) = partition();
        for status in ["in_progress", "blocked"] {
            let (a, b) = (add_task(&p, "released"), add_task(&p, "next"));
            edit(&p, a.id, "agent-1").unwrap();
            p.ledger()
                .transition(a.id, Transition::Release, "agent-1", T0)
                .unwrap();
            set_status(&p, a.id, "agent-1", status).unwrap();
            edit(&p, b.id, "agent-2").unwrap();
            p.ledger()
                .transition(b.id, Transition::Release, "agent-2", T0)
                .unwrap();
        }
    }

    // Paused and proposed claims still occupy their holder's slots.
    #[test]
    fn slot_limit_counts_paused_and_proposed_claims() {
        let (_d, p) = partition();
        let guards = DocketGuards {
            max_hops: 5,
            max_claims_per_agent: 2,
        };
        let claim = |id: i64| {
            p.ledger().transition_guarded(
                id,
                Transition::Claim {
                    agent_id: "agent-1".into(),
                    lease_until: T_LEASE.into(),
                    mode: Some("read".into()),
                    gate_agent_id: None,
                    worktree: None,
                    expected_epoch: None,
                },
                "agent-1",
                T0,
                &guards,
                None,
            )
        };
        let (a, b, c) = (
            add_task(&p, "blocked"),
            add_task(&p, "proposed"),
            add_task(&p, "third"),
        );
        claim(a.id).unwrap();
        claim(b.id).unwrap();
        p.ledger()
            .transition(a.id, Transition::Block { event_id: None }, "agent-1", T0)
            .unwrap();
        propose(&p, b.id, "agent-1").unwrap();
        let err = claim(c.id).unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::SlotLimit {
                    held: 2,
                    max: 2,
                    ..
                }
            ),
            "{err}"
        );
    }

    // F4: the epoch check, the checklist replacement and the proposal
    // are ONE transaction — a stale propose leaves the holder's
    // checklist and row untouched; a fresh one binds this checklist.
    #[test]
    fn i64_propose_epoch_and_checklist_are_one_guarded_transaction() {
        let (_d, p) = partition();
        let a = add_task(&p, "guarded propose");
        claim_as(&p, a.id, "agent-1", Some("read"), None, None).unwrap();
        p.ledger()
            .replace_checklist(a.id, &[("holder item", false)])
            .unwrap();
        let propose_with = |epoch: Option<i64>, checklist: Vec<(String, bool)>| {
            p.ledger().transition_with(
                a.id,
                Transition::Propose {
                    evidence: vec!["plan/b:items:1".into()],
                },
                "agent-1",
                T0,
                &DocketGuards::default(),
                None,
                &DocketExtras {
                    checklist: Some(checklist),
                    expected_epoch: epoch,
                    note: None,
                },
            )
        };
        let err = propose_with(Some(7), vec![("stale".into(), true)]).unwrap_err();
        assert!(
            matches!(err, StoreError::EpochStale { claim_epoch: 1, .. }),
            "{err}"
        );
        let after = p.ledger().get(a.id).unwrap();
        assert_eq!(after.item.status, "in_progress");
        assert_eq!(after.item.proposal_epoch, None);
        let texts: Vec<_> = p
            .ledger()
            .checklist(a.id)
            .unwrap()
            .into_iter()
            .map(|e| e.text)
            .collect();
        assert_eq!(texts, ["holder item"], "refusal wrote nothing");

        let ok = propose_with(Some(1), vec![("fresh".into(), true)]).unwrap();
        assert_eq!(ok.status, "awaiting_review");
        assert_eq!(ok.proposal_epoch, Some(1));
        assert_eq!(
            ok.proposal_checklist_digest.as_deref(),
            Some(p.ledger().checklist_digest(a.id).unwrap().as_str()),
            "the digest bound is the replaced list's"
        );
        // An illegal propose (not in_progress) with a checklist
        // leaves the checklist alone too.
        let err = propose_with(None, vec![("again".into(), true)]).unwrap_err();
        assert!(matches!(err, StoreError::IllegalTransition { .. }), "{err}");
        assert_eq!(p.ledger().checklist(a.id).unwrap()[0].text, "fresh");
    }

    // F4: a claim's initial checklist commits with the claim, and a
    // refused claim leaves the checklist alone.
    #[test]
    fn i64_claim_checklist_rides_the_claim_transaction() {
        let (_d, p) = partition();
        let a = add_task(&p, "claim with checklist");
        let claim = |agent: &str| {
            p.ledger().transition_with(
                a.id,
                Transition::Claim {
                    agent_id: agent.into(),
                    lease_until: T_LEASE.into(),
                    mode: Some("read".into()),
                    gate_agent_id: None,
                    worktree: None,
                    expected_epoch: None,
                },
                agent,
                T0,
                &DocketGuards::default(),
                None,
                &DocketExtras {
                    checklist: Some(vec![(format!("{agent}-step"), false)]),
                    ..Default::default()
                },
            )
        };
        claim("agent-1").unwrap();
        assert_eq!(p.ledger().checklist(a.id).unwrap()[0].text, "agent-1-step");
        assert!(claim("agent-2").is_err(), "already held");
        assert_eq!(
            p.ledger().checklist(a.id).unwrap()[0].text,
            "agent-1-step",
            "the refused claim never replaced the holder's checklist"
        );
    }

    // F7: the completion recipient comes from the row read INSIDE the
    // transition tx; an undecodable delegation refuses, and ordinary
    // items keep the unaddressed shape.
    #[test]
    fn i64_completion_recipient_is_derived_in_the_transition_tx() {
        use crate::bus::EventClass;
        let (_d, p) = partition();
        p.set_source_name(BrainName::parse("plan/b").unwrap());
        let mk = |title: &str, item_type: &str, data: &str| {
            p.ledger()
                .add(
                    &NewItem {
                        item_type: item_type.into(),
                        title: title.into(),
                        data: Some(data.into()),
                        ..Default::default()
                    },
                    "orch",
                )
                .unwrap()
        };
        let emit = |id: &str| {
            let mut e = OutboxEmit::new(id, "plan/b", EventClass::Completion, "done");
            e.data = serde_json::json!({"transition": "accept"});
            e
        };
        let accept = |item: &Item, e: &OutboxEmit| {
            p.ledger().transition_guarded(
                item.id,
                Transition::Accept,
                "gate-1",
                T0,
                &DocketGuards::default(),
                Some(e),
            )
        };
        let ready = |item: &Item| {
            claim_as(&p, item.id, "agent-1", Some("read"), None, None).unwrap();
            propose(&p, item.id, "agent-1").unwrap();
        };
        let delegated = mk("d", "delegation", r#"{"delegator_agent_id":"dlg-1"}"#);
        ready(&delegated);
        accept(&delegated, &emit("01M8D2000000000000000000B1")).unwrap();
        let rows = p.bus().drain_outbox(10).unwrap();
        let payload: serde_json::Value = serde_json::from_str(&rows[0].payload_json).unwrap();
        assert_eq!(payload["recipient_agent_id"], "dlg-1");
        p.bus()
            .mark_published(&rows[0].source_event_id, "01M8D2000000000000000000C1")
            .unwrap();

        let plain = mk("p", "task", "{}");
        ready(&plain);
        accept(&plain, &emit("01M8D2000000000000000000B2")).unwrap();
        let rows = p.bus().drain_outbox(10).unwrap();
        let payload: serde_json::Value = serde_json::from_str(&rows[0].payload_json).unwrap();
        assert_eq!(payload["recipient_agent_id"], serde_json::Value::Null);
        p.bus()
            .mark_published(&rows[0].source_event_id, "01M8D2000000000000000000C2")
            .unwrap();

        let broken = mk("b", "delegation", "not json {");
        ready(&broken);
        let err = accept(&broken, &emit("01M8D2000000000000000000B3")).unwrap_err();
        assert!(matches!(err, StoreError::TransitionRefused { .. }), "{err}");
        assert_eq!(
            p.ledger().get(broken.id).unwrap().item.status,
            "awaiting_review"
        );
        assert!(p.bus().drain_outbox(10).unwrap().is_empty());
    }

    // F5: a held claim moves only through its docket ops; released
    // and ordinary items keep legacy update.
    #[test]
    fn i64_update_refuses_status_moves_of_a_held_claim() {
        let (_d, p) = partition();
        let a = add_task(&p, "held");
        claim_as(&p, a.id, "agent-1", Some("read"), None, None).unwrap();
        let set = |id: i64, s: &str| {
            p.ledger().update(
                id,
                &ItemUpdate {
                    status: Some(s.into()),
                    actor: "x".into(),
                    ..Default::default()
                },
            )
        };
        for target in ["done", "open", "dropped", "blocked"] {
            let err = set(a.id, target).unwrap_err();
            assert!(
                matches!(&err, StoreError::TransitionRefused { reason, .. }
                    if reason.contains("propose") && reason.contains("accept")),
                "{target}: {err}"
            );
        }
        assert_eq!(p.ledger().get(a.id).unwrap().item.status, "in_progress");
        // Same-status rewrite and non-status fields stay legal.
        set(a.id, "in_progress").unwrap();
        // Released: legacy update applies again.
        p.ledger()
            .transition(a.id, Transition::Release, "agent-1", T0)
            .unwrap();
        assert_eq!(set(a.id, "dropped").unwrap().0.status, "dropped");
        // Ordinary item.
        let b = add_task(&p, "plain");
        assert_eq!(set(b.id, "done").unwrap().0.status, "done");
    }

    // Item 72 (F16): the claim HOLDER pauses/resumes a held item by
    // plain update — nobody else, nothing else — and a resume never
    // resolves a peer's gate row. A lapsed blocked claim (frozen by
    // expiry) is voided by whoever recovers it.
    #[test]
    fn i72_holder_toggles_held_claim_only() {
        let (_d, p) = partition();
        let a = add_task(&p, "held");
        p.ledger()
            .transition(
                a.id,
                Transition::Claim {
                    agent_id: "agent-1".into(),
                    lease_until: "2999-01-01T00:00:00Z".into(),
                    mode: Some("read".into()),
                    gate_agent_id: None,
                    worktree: None,
                    expected_epoch: None,
                },
                "agent-1",
                T0,
            )
            .unwrap();
        p.ledger().add_blocker(a.id, "ev-1").unwrap();
        let set = |who: Option<&str>, s: &str| {
            p.ledger().update(
                a.id,
                &ItemUpdate {
                    status: Some(s.into()),
                    actor: "x".into(),
                    holder_agent_id: who.map(str::to_string),
                    ..Default::default()
                },
            )
        };
        // Non-holders (anonymous, or another agent) are refused.
        for who in [None, Some("agent-2")] {
            assert!(matches!(
                set(who, "blocked").unwrap_err(),
                StoreError::TransitionRefused { .. }
            ));
        }
        // The holder pauses; claim columns are untouched.
        let paused = set(Some("agent-1"), "blocked").unwrap().0;
        assert_eq!(paused.status, "blocked");
        assert_eq!(paused.claim_agent_id.as_deref(), Some("agent-1"));
        assert_eq!(paused.claim_epoch, 1);
        assert_eq!(paused.lease_until.as_deref(), Some("2999-01-01T00:00:00Z"));
        // Only the holder resumes; a resume leaves the gate row open.
        assert!(set(Some("agent-2"), "in_progress").is_err());
        assert!(set(None, "in_progress").is_err());
        for target in ["done", "dropped", "open", "awaiting_review"] {
            assert!(set(Some("agent-1"), target).is_err(), "{target}");
        }
        assert_eq!(
            set(Some("agent-1"), "in_progress").unwrap().0.status,
            "in_progress"
        );
        assert_eq!(p.ledger().unresolved_blockers(a.id).unwrap(), ["ev-1"]);
        for target in ["done", "dropped", "open", "awaiting_review"] {
            assert!(
                set(Some("agent-1"), target).is_err(),
                "in_progress {target}"
            );
        }
    }

    #[test]
    fn i72_lapsed_blocked_claim_is_voided_by_recovery() {
        let (_d, p) = partition();
        let a = add_task(&p, "lapsed");
        // T_LEASE is long past the wall clock `update` reads.
        claim_as(&p, a.id, "agent-1", Some("read"), None, None).unwrap();
        p.ledger()
            .transition(a.id, Transition::Block { event_id: None }, "agent-1", T0)
            .unwrap();
        // Expiry leaves it frozen blocked.
        p.ledger().expire_leases("sweeper", T_PAST).unwrap();
        assert_eq!(p.ledger().get(a.id).unwrap().item.status, "blocked");
        let reopened = p
            .ledger()
            .update(
                a.id,
                &ItemUpdate {
                    status: Some("open".into()),
                    actor: "orch".into(),
                    ..Default::default()
                },
            )
            .unwrap()
            .0;
        assert_eq!(reopened.status, "open");
        assert_eq!(reopened.claim_agent_id, None);
        assert_eq!(reopened.lease_until, None);
        assert_eq!(
            reopened.claim_epoch, 2,
            "stale holder's epoch can no longer bind"
        );
        // A live (unlapsed) blocked claim stays held against non-holders
        // — covered by i72_holder_toggles_held_claim_only.
    }

    // Codex P2 on 0b1d75f: the former holder's toggle right ends with
    // its lease — resuming a lapsed blocked claim is a recovery.
    #[test]
    fn i72_former_holder_resume_of_lapsed_blocked_claim_recovers() {
        let (_d, p) = partition();
        let a = add_task(&p, "lapsed holder");
        // T_LEASE is long past the wall clock `update` reads; nothing
        // sweeps.
        claim_as(&p, a.id, "agent-1", Some("read"), None, None).unwrap();
        p.ledger()
            .transition(a.id, Transition::Block { event_id: None }, "agent-1", T0)
            .unwrap();
        let resumed = p
            .ledger()
            .update(
                a.id,
                &ItemUpdate {
                    status: Some("in_progress".into()),
                    actor: "agent-1".into(),
                    holder_agent_id: Some("agent-1".into()),
                    ..Default::default()
                },
            )
            .unwrap()
            .0;
        assert_eq!(resumed.status, "open", "recovery, not a revived claim");
        assert_eq!(resumed.claim_agent_id, None);
        assert_eq!(resumed.lease_until, None);
        assert_eq!(resumed.claim_epoch, 2);
        // The late propose under the old epoch cannot bind.
        assert!(propose(&p, a.id, "agent-1").is_err());
        // Re-claiming lands a newer epoch and holds again.
        let again = claim_as(&p, a.id, "agent-1", Some("read"), None, Some(2)).unwrap();
        assert_eq!(again.status, "in_progress");
        assert_eq!(again.claim_epoch, 3);
    }

    // Codex P2 on e6613f6: recovering a lapsed blocked claim may only
    // return the item to the claimable frontier. `done`/`dropped` stay
    // behind propose/accept (item 64) and the explicit cancel path.
    #[test]
    fn i72_lapsed_blocked_claim_recovers_only_to_open() {
        let (_d, p) = partition();
        let lapsed = |title: &str| {
            let a = add_task(&p, title);
            // T_LEASE is long past the wall clock `update` reads.
            claim_as(&p, a.id, "agent-1", Some("read"), None, None).unwrap();
            p.ledger()
                .transition(a.id, Transition::Block { event_id: None }, "agent-1", T0)
                .unwrap();
            a.id
        };
        let set = |id: i64, s: &str| {
            p.ledger().update(
                id,
                &ItemUpdate {
                    status: Some(s.into()),
                    actor: "orch".into(),
                    ..Default::default()
                },
            )
        };
        // done / dropped: refused, the claim and epoch untouched.
        for target in ["done", "dropped"] {
            let id = lapsed(target);
            let err = set(id, target).unwrap_err();
            assert!(
                matches!(&err, StoreError::TransitionRefused { reason, .. }
                    if reason.contains("propose") && reason.contains("accept")),
                "{target}: {err}"
            );
            let row = p.ledger().get(id).unwrap().item;
            assert_eq!(row.status, "blocked", "{target}");
            assert_eq!(row.claim_agent_id.as_deref(), Some("agent-1"), "{target}");
            assert_eq!(row.claim_epoch, 1, "{target}");
        }
        // open / in_progress: both land `open` with the claim voided
        // (an in_progress row without a holder would be unclaimable).
        for target in ["open", "in_progress"] {
            let id = lapsed(&format!("recover-{target}"));
            let row = set(id, target).unwrap().0;
            assert_eq!(row.status, "open", "{target}");
            assert_eq!(row.claim_agent_id, None, "{target}");
            assert_eq!(row.lease_until, None, "{target}");
            assert_eq!(row.claim_epoch, 2, "{target}");
        }
    }

    // F9 support: only a pristine creation can be retracted.
    #[test]
    fn i64_retract_unstarted_only_for_pristine_items() {
        let (_d, p) = partition();
        let a = add_task(&p, "pristine");
        p.ledger().retract_unstarted(a.id).unwrap();
        assert!(matches!(
            p.ledger().get(a.id),
            Err(StoreError::ItemNotFound(_))
        ));
        let b = add_task(&p, "claimed");
        claim_as(&p, b.id, "agent-1", Some("read"), None, None).unwrap();
        assert!(matches!(
            p.ledger().retract_unstarted(b.id),
            Err(StoreError::TransitionRefused { .. })
        ));
        assert_eq!(p.ledger().get(b.id).unwrap().item.status, "in_progress");
    }

    // (e) Hop and slot caps refuse loudly (never queue), per-agent.
    #[test]
    fn d2_hop_and_slot_limits_refuse() {
        let (_d, p) = partition();
        let guards = DocketGuards {
            max_hops: 5,
            max_claims_per_agent: 2,
        };
        let deep = add_task(&p, "deep delegation");
        {
            let conn = p.conn();
            conn.execute(
                "UPDATE items SET hop_count = 5 WHERE id = ?1",
                params![deep.id],
            )
            .unwrap();
        }
        let err = p
            .ledger()
            .transition_guarded(
                deep.id,
                Transition::Claim {
                    agent_id: "agent-1".into(),
                    lease_until: T_LEASE.into(),
                    mode: Some("read".into()),
                    gate_agent_id: None,
                    worktree: None,
                    expected_epoch: None,
                },
                "agent-1",
                T0,
                &guards,
                None,
            )
            .unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::HopLimit {
                    hop_count: 5,
                    max: 5,
                    ..
                }
            ),
            "{err}"
        );
        // Slot cap: two held claims, the third refuses for THIS agent.
        let i1 = add_task(&p, "slot1");
        let i2 = add_task(&p, "slot2");
        let i3 = add_task(&p, "slot3");
        for id in [i1.id, i2.id] {
            p.ledger()
                .transition_guarded(
                    id,
                    Transition::Claim {
                        agent_id: "agent-1".into(),
                        lease_until: T_LEASE.into(),
                        mode: Some("read".into()),
                        gate_agent_id: None,
                        worktree: None,
                        expected_epoch: None,
                    },
                    "agent-1",
                    T0,
                    &guards,
                    None,
                )
                .unwrap();
        }
        let err = p
            .ledger()
            .transition_guarded(
                i3.id,
                Transition::Claim {
                    agent_id: "agent-1".into(),
                    lease_until: T_LEASE.into(),
                    mode: Some("read".into()),
                    gate_agent_id: None,
                    worktree: None,
                    expected_epoch: None,
                },
                "agent-1",
                T0,
                &guards,
                None,
            )
            .unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::SlotLimit {
                    held: 2,
                    max: 2,
                    ..
                }
            ),
            "{err}"
        );
        // Another agent is unaffected.
        p.ledger()
            .transition_guarded(
                i3.id,
                Transition::Claim {
                    agent_id: "agent-2".into(),
                    lease_until: T_LEASE.into(),
                    mode: Some("read".into()),
                    gate_agent_id: None,
                    worktree: None,
                    expected_epoch: None,
                },
                "agent-2",
                T0,
                &guards,
                None,
            )
            .unwrap();
    }

    // Evidence pointers are shape-checked at the store layer
    // (Pointer::parse only — resolution is the daemon's job).
    #[test]
    fn d2_propose_refuses_malformed_evidence_pointers() {
        let (_d, p) = partition();
        let a = add_task(&p, "evidence");
        claim_as(&p, a.id, "agent-1", Some("read"), None, None).unwrap();
        let err = p
            .ledger()
            .transition(
                a.id,
                Transition::Propose {
                    evidence: vec!["not a pointer".into()],
                },
                "agent-1",
                T0,
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::Core(_)), "{err}");
        assert_eq!(p.ledger().get(a.id).unwrap().item.status, "in_progress");
        let ok = propose(&p, a.id, "agent-1").unwrap();
        assert_eq!(
            ok.proposal_evidence_json.as_deref(),
            Some(r#"["plan/b:items:1"]"#)
        );
    }

    // (f) Accept emits exactly one completion outbox row in the same
    // tx; a crash before drain (partition dropped + reopened) keeps
    // exactly that row; publishing it twice dedupes to one event.
    #[test]
    fn d2_accept_and_cancel_emit_exactly_one_completion() {
        use crate::bus::{EventClass, NewEvent};
        let dir = tempfile::tempdir().unwrap();
        let m = Manifest {
            brain: BrainName::parse("plan/b").unwrap(),
            description: String::new(),
            origin: HostOrigin::new("tester", "testhost").unwrap(),
            model: "m".into(),
            model_revision: "r".into(),
            model_dim: 8,
            pinned: false,
            default_window_days: None,
            created_at: Utc::now(),
        };
        let path = dir.path().join("b");
        let id;
        {
            let p = Partition::create(&path, &m).unwrap();
            p.set_source_name(BrainName::parse("plan/b").unwrap());
            let a = add_task(&p, "emit on accept");
            id = a.id;
            claim_as(&p, a.id, "agent-1", Some("read"), None, None).unwrap();
            propose(&p, a.id, "agent-1").unwrap();
            let mut emit = OutboxEmit::new(
                "01M8D2000000000000000000A1",
                "plan/b",
                EventClass::Completion,
                "item done",
            );
            emit.data = serde_json::json!({"transition": "accept"});
            p.ledger()
                .transition_guarded(
                    a.id,
                    Transition::Accept,
                    "gate-1",
                    T0,
                    &DocketGuards::default(),
                    Some(&emit),
                )
                .unwrap();
            let rows = p.bus().drain_outbox(10).unwrap();
            assert_eq!(rows.len(), 1, "one outbox row rides the accept tx");
            assert_eq!(rows[0].class, EventClass::Completion);
            let payload: serde_json::Value = serde_json::from_str(&rows[0].payload_json).unwrap();
            assert_eq!(
                payload["data"]["item_ref"],
                serde_json::json!(format!("plan/b:items:{id}")),
                "payload names space:items:id"
            );
            // CRASH before drain: partition drops here, unpublished.
        }
        let p = Partition::open(&path).unwrap();
        p.set_source_name(BrainName::parse("plan/b").unwrap());
        assert_eq!(p.ledger().get(id).unwrap().item.status, "done");
        let rows = p.bus().drain_outbox(10).unwrap();
        assert_eq!(rows.len(), 1, "still exactly one row after crash");
        // Publish it (the publisher's append, twice — a re-drain after
        // a crash between append and stamp): one logical event.
        let row = rows[0].clone();
        let publish = |p: &Partition| {
            let payload: serde_json::Value = serde_json::from_str(&row.payload_json).unwrap();
            let body =
                crate::bus::encode_outbox_body(payload["body"].as_str().unwrap(), &payload["data"]);
            let mut ev = NewEvent::new(row.source_event_id.clone(), row.class, body);
            ev.source_event_id = Some(row.source_event_id.clone());
            ev.item_id = payload["item_id"].as_i64();
            ev.created_at = Some(row.created_at.clone());
            p.bus().append(&ev).unwrap()
        };
        let first = publish(&p);
        let second = publish(&p);
        assert_eq!(first.event_id, second.event_id, "dedupe: one event");
        assert!(p
            .bus()
            .mark_published(&row.source_event_id, &first.event_id)
            .unwrap());
        assert!(p.bus().drain_outbox(10).unwrap().is_empty());
        // A second accept is illegal and emits nothing more.
        let mut emit2 = OutboxEmit::new(
            "01M8D2000000000000000000A2",
            "plan/b",
            EventClass::Completion,
            "item done again",
        );
        emit2.data = serde_json::json!({"transition": "accept"});
        assert!(p
            .ledger()
            .transition_guarded(
                id,
                Transition::Accept,
                "gate-1",
                T0,
                &DocketGuards::default(),
                Some(&emit2),
            )
            .is_err());
        assert!(p.bus().drain_outbox(10).unwrap().is_empty());

        // Cancel emits through the same seam.
        let b = add_task(&p, "emit on cancel");
        claim_as(&p, b.id, "agent-1", Some("read"), None, None).unwrap();
        let mut emit3 = OutboxEmit::new(
            "01M8D2000000000000000000A3",
            "plan/b",
            EventClass::Completion,
            "item cancelled",
        );
        emit3.data = serde_json::json!({"transition": "cancel"});
        p.ledger()
            .transition_guarded(
                b.id,
                Transition::Cancel,
                "owner",
                T0,
                &DocketGuards::default(),
                Some(&emit3),
            )
            .unwrap();
        let rows = p.bus().drain_outbox(10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].source_event_id, "01M8D2000000000000000000A3");
    }
}
