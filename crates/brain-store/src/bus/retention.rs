//! The live-window sweep (E4) and the holds durable checkpoints
//! place on it (A7). An event a durable consumer is owed and has not
//! settled stays live past the age half of the window. The count
//! half bounds the hold: an owed event it forces out is named in an
//! overrun notice appended to the same log, addressed to the
//! consumer, in the transaction that archives it.

use super::*;

/// `source_event_id` prefix of an overrun notice. The rest of the key
/// is the settlement target and the checkpoint position, so a
/// checkpoint that does not move is notified once.
const NOTICE_PREFIX: &str = "retention-overrun:";

/// How many archived event refs one overrun notice lists; the seq
/// range and count in it stay exact.
const NOTICE_REFS_MAX: usize = 100;

/// Is `event` a retention overrun notice? Its `recipient_agent_id` is
/// the owner of the settlement target that lost events: the broadcast
/// owner, or `group:<name>` for a group. Only that owner is owed it.
pub fn is_retention_notice(event: &Event) -> bool {
    event
        .source_event_id
        .as_deref()
        .is_some_and(|key| key.starts_with(NOTICE_PREFIX))
}

/// SQL predicate excluding overrun notices from ingest rate windows:
/// retention appends them, so they spend no publisher's budget.
pub(super) const NOT_A_NOTICE_SQL: &str =
    "(source_event_id IS NULL OR source_event_id NOT LIKE 'retention-overrun:%')";

/// One durable consumer's claim on a source's log.
pub struct RetentionHold<'a> {
    pub target: SettlementTarget,
    /// The consumer's durable checkpoint.
    pub cursor: Cursor,
    /// Receipt keys a legacy checkpoint position may prove
    /// continuity under (see [`Bus::effective_position`]).
    pub agents: Vec<String>,
    /// Is the consumer owed this event? The predicate sees routing
    /// fields and tags, not the body.
    pub owes: Box<dyn Fn(&SourcedEvent) -> bool + 'a>,
}

/// What one sweep did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepReport {
    pub moved: usize,
    /// The overruns this sweep appended a notice for.
    pub overruns: Vec<RetentionOverrun>,
}

/// The holds resolved against one source, outside the sweep
/// transaction.
struct Resolved {
    source: BrainName,
    incarnation: String,
    local: BrainName,
    /// Per hold, its spendable checkpoint as a cursor on this source.
    checkpoints: Vec<Cursor>,
}

impl Bus<'_> {
    /// Would a sweep at `now` under `caps` have anything to consider?
    /// Lets a caller skip resolving holds when nothing is past the
    /// window.
    pub fn has_sweep_candidates(&self, now: DateTime<Utc>, caps: &BusCaps) -> Result<bool> {
        let conn = self.p.conn();
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bus_events \
                           WHERE COALESCE(admitted_at, created_at) < ?1) \
                 OR EXISTS(SELECT 1 FROM bus_events ORDER BY seq DESC LIMIT 1 OFFSET ?2)",
            params![age_cutoff(now, caps), caps.live_max_events as i64],
            |r| r.get(0),
        )?)
    }

    /// [`Bus::archive_sweep_held`] for a log no durable consumer
    /// reads. Returns how many rows moved.
    pub fn archive_sweep(&self, now: DateTime<Utc>, caps: &BusCaps) -> Result<usize> {
        Ok(self.archive_sweep_held(now, caps, &[])?.moved)
    }

    /// Move every event beyond the live window into
    /// `bus_events_archive` (E4), in ONE transaction: rows admitted
    /// more than `caps.live_days` before `now` (admission time; rows
    /// that recorded none age by `created_at`) that no hold keeps,
    /// plus the count overflow beyond the newest
    /// `caps.live_max_events`, held or not. A hold keeps an event it
    /// is owed while its checkpoint has not passed it
    /// ([`durable_checkpoint_holds`]); an owed event the count half
    /// forces out appends an overrun notice ([`retention_overrun`])
    /// in the same transaction.
    ///
    /// `seq` and every column carry over verbatim and `archived_at`
    /// stamps the move; tags and acks are keyed by `event_id` in
    /// their own tables and are NOT touched, so `space:events:<ulid>`
    /// keeps resolving live-then-archive with its full identity.
    /// Nothing is ever deleted from the archive here — that stays an
    /// explicit owner decision.
    pub fn archive_sweep_held(
        &self,
        now: DateTime<Utc>,
        caps: &BusCaps,
        holds: &[RetentionHold<'_>],
    ) -> Result<SweepReport> {
        self.p.check_writable()?;
        // Resolved BEFORE the transaction: each lookup takes its own
        // connection.
        let resolved = if holds.is_empty() {
            None
        } else {
            let source = self.canonical_source()?;
            let incarnation = self.source_incarnation()?;
            let mut checkpoints = Vec::with_capacity(holds.len());
            for hold in holds {
                let pos = self.effective_position(&hold.cursor, &hold.agents)?;
                checkpoints.push(Cursor::new().with_recovery_position(&source, pos, &incarnation));
            }
            Some(Resolved {
                local: self.p.source_name()?,
                source,
                incarnation,
                checkpoints,
            })
        };
        let cutoff = age_cutoff(now, caps);
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Every live row at or below this seq is past the count half.
        let overflow_seq: i64 = tx
            .query_row(
                "SELECT seq FROM bus_events ORDER BY seq DESC LIMIT 1 OFFSET ?1",
                params![caps.live_max_events as i64],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);
        let mut held: Vec<i64> = Vec::new();
        // Per hold, the owed (seq, event_id) pairs forced out.
        let mut lost: Vec<Vec<(i64, String)>> = holds.iter().map(|_| Vec::new()).collect();
        if let Some(resolved) = &resolved {
            for event in candidates_in(&tx, resolved, &cutoff, overflow_seq)? {
                let forced = event.event.seq <= overflow_seq;
                for (i, hold) in holds.iter().enumerate() {
                    if !durable_checkpoint_holds(
                        &resolved.checkpoints[i],
                        &resolved.source,
                        event.event.seq,
                    ) || !(hold.owes)(&event)
                    {
                        continue;
                    }
                    if forced {
                        lost[i].push((event.event.seq, event.event.event_id.clone()));
                    } else {
                        held.push(event.event.seq);
                        break;
                    }
                }
            }
        }
        let held = serde_json::Value::from(held).to_string();
        let moved = tx.execute(
            "INSERT INTO bus_events_archive \
             (seq, event_id, source_event_id, class, agent_id, recipient_agent_id, \
              item_id, reply_to, body, created_at, archived_at, admitted_at) \
             SELECT seq, event_id, source_event_id, class, agent_id, recipient_agent_id, \
                    item_id, reply_to, body, created_at, ?2, admitted_at \
             FROM bus_events \
             WHERE seq <= ?3 \
                OR (COALESCE(admitted_at, created_at) < ?1 \
                    AND seq NOT IN (SELECT value FROM json_each(?4)))",
            params![cutoff, now.to_rfc3339(), overflow_seq, held],
        )?;
        if moved > 0 {
            // Every archived id leaves the live table exactly once; an
            // id already archived by an earlier sweep is not live.
            tx.execute(
                "DELETE FROM bus_events \
                 WHERE event_id IN (SELECT event_id FROM bus_events_archive)",
                [],
            )?;
        }
        let mut overruns = Vec::new();
        if let Some(resolved) = &resolved {
            let head = head_in(&tx)?;
            for ((hold, checkpoint), lost) in holds.iter().zip(&resolved.checkpoints).zip(&lost) {
                if lost.is_empty() {
                    continue;
                }
                let Some(overrun) =
                    retention_overrun(&hold.target, checkpoint, &resolved.source, head, caps)
                else {
                    continue;
                };
                if append_notice_in(&tx, &resolved.local, &overrun, lost, now)? {
                    overruns.push(overrun);
                }
            }
        }
        tx.commit()?;
        Ok(SweepReport { moved, overruns })
    }
}

fn age_cutoff(now: DateTime<Utc>, caps: &BusCaps) -> String {
    (now - chrono::Duration::days(caps.live_days as i64)).to_rfc3339()
}

/// The live rows this sweep would archive that some checkpoint has
/// not passed, in seq order, tagged and without bodies.
fn candidates_in(
    conn: &Connection,
    resolved: &Resolved,
    cutoff: &str,
    overflow_seq: i64,
) -> Result<Vec<SourcedEvent>> {
    let passed_by_all = resolved
        .checkpoints
        .iter()
        .map(|c| c.position(&resolved.source))
        .min()
        .unwrap_or(0);
    let mut stmt = conn.prepare(
        "SELECT seq, event_id, source_event_id, class, agent_id, recipient_agent_id, \
                item_id, reply_to, '', created_at \
         FROM bus_events \
         WHERE seq > ?1 AND (seq <= ?2 OR COALESCE(admitted_at, created_at) < ?3) \
         ORDER BY seq",
    )?;
    let rows = stmt.query_map(params![passed_by_all, overflow_seq, cutoff], |r| {
        row_to_event(r, None)
    })?;
    let mut events: Vec<Event> = rows.collect::<rusqlite::Result<_>>()?;
    attach_tags(conn, &mut events)?;
    Ok(events
        .into_iter()
        .map(|event| SourcedEvent {
            source: resolved.source.clone(),
            event,
            incarnation: Some(resolved.incarnation.clone()),
        })
        .collect())
}

/// Append the overrun notice for `lost`, unless this target was
/// already notified at this checkpoint position. Returns whether a
/// notice was written.
fn append_notice_in(
    conn: &Connection,
    local: &BrainName,
    overrun: &RetentionOverrun,
    lost: &[(i64, String)],
    now: DateTime<Utc>,
) -> Result<bool> {
    let target = overrun.target.key();
    let checkpoint = overrun.needed_seq - 1;
    let key = format!("{NOTICE_PREFIX}{target}:{checkpoint}");
    if get_by_source_any(conn, &key)?.is_some() {
        return Ok(false);
    }
    let (first, last) = (lost[0].0, lost[lost.len() - 1].0);
    let range = if first == last {
        format!("seq {first}")
    } else {
        format!("seq {first}..={last}")
    };
    let refs: Vec<String> = lost
        .iter()
        .take(NOTICE_REFS_MAX)
        .map(|(_, id)| format!("{local}:events:{id}"))
        .collect();
    let more = match lost.len() - refs.len() {
        0 => String::new(),
        n => format!(" (+{n} more)"),
    };
    let body = format!(
        "retention overrun: {range} of {local} archived before {target} settled \
         (checkpoint seq {checkpoint}): {}{more}. The live window can no longer hold \
         events this checkpoint has not passed; follow the refs.",
        refs.join(", ")
    );
    let recipient = match &overrun.target {
        SettlementTarget::Broadcast { owner } => owner.clone(),
        SettlementTarget::Group { .. } => target,
    };
    conn.execute(
        "INSERT INTO bus_events (event_id, source_event_id, class, recipient_agent_id, \
         body, created_at, admitted_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
        params![
            ulid::Ulid::new().to_string(),
            key,
            EventClass::Blocker.as_str(),
            recipient,
            body,
            now.to_rfc3339(),
        ],
    )?;
    Ok(true)
}
