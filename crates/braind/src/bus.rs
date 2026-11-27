//! T3a (plan/braind-next item 23): the daemon-side event-bus seam —
//! the [`EventSource`] trait + [`BusEvent`] contract that epic 8
//! implements over its event log/cursor and the T3b Session stream
//! service consumes. This slice freezes TYPES AND SEMANTICS ONLY:
//! no event storage, no cursor format (epic 8 owns `cursor_blob`
//! semantics), no fanout.
//!
//! ACK LAW (streaming contract, final, no exceptions): the replay
//! cursor advances ONLY when the agent explicitly acknowledges
//! `event_ids` it has already received — contiguous per source.
//! Receiving, previewing, digest inclusion, flush and hook
//! injection NEVER advance it. [`EventSource::read`] (explicit
//! read for blocker/delegation) is a distinct non-advancing state.
//! Unacked events remain replayable; redelivery of the same stable
//! `event_id`s before ack is correct, never a logical duplicate.

use tokio::sync::mpsc;

/// One ordered delivery stream for one session: events in
/// per-source order, as they become deliverable from the cursor
/// given to [`EventSource::subscribe`].
pub type BusEventReceiver = mpsc::Receiver<Result<BusEvent, BusError>>;

/// The frozen preview cap (chars). An [`EventPreview`] never
/// carries more; the full payload is reached via the event's
/// `follow_ref`, never inline.
pub const PREVIEW_MAX_CHARS: usize = 200;

/// Cap on `oldest_unacked_event_ids` in a digest (counts stay
/// complete; the id list truncates loudly).
pub const DIGEST_OLDEST_MAX: usize = 20;

/// Opaque multi-source replay cursor. Its bytes are meaningful
/// only to the [`EventSource`] implementation that issued them
/// (epic 8 owns the format); every other layer carries it verbatim.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpaqueCursor(pub Vec<u8>);

impl OpaqueCursor {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// The CLOSED event-class list (frozen, one list). There is no
/// default: an unspecified/unknown wire value refuses via
/// [`EventClass::from_wire_value`], never maps to `Chat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventClass {
    Chat,
    Blocker,
    OwnerQuestion,
    Delegation,
    Completion,
    PresenceDelta,
}

impl EventClass {
    /// Every class, in wire order.
    pub const ALL: [EventClass; 6] = [
        EventClass::Chat,
        EventClass::Blocker,
        EventClass::OwnerQuestion,
        EventClass::Delegation,
        EventClass::Completion,
        EventClass::PresenceDelta,
    ];

    /// The wire name (proto enum suffix / contract spelling).
    pub fn as_str(&self) -> &'static str {
        match self {
            EventClass::Chat => "chat",
            EventClass::Blocker => "blocker",
            EventClass::OwnerQuestion => "owner_question",
            EventClass::Delegation => "delegation",
            EventClass::Completion => "completion",
            EventClass::PresenceDelta => "presence_delta",
        }
    }

    /// Map a wire enum value (`braind.v1.EventClass`) to the domain
    /// class. 0 (unspecified) and any unknown value REFUSE.
    pub fn from_wire_value(value: i32) -> Result<EventClass, BusError> {
        Ok(match value {
            1 => EventClass::Chat,
            2 => EventClass::Blocker,
            3 => EventClass::OwnerQuestion,
            4 => EventClass::Delegation,
            5 => EventClass::Completion,
            6 => EventClass::PresenceDelta,
            other => return Err(BusError::UnknownClass(other)),
        })
    }

    /// The wire enum value for this class.
    pub fn to_wire_value(&self) -> i32 {
        match self {
            EventClass::Chat => 1,
            EventClass::Blocker => 2,
            EventClass::OwnerQuestion => 3,
            EventClass::Delegation => 4,
            EventClass::Completion => 5,
            EventClass::PresenceDelta => 6,
        }
    }
}

/// A bounded preview of an event body — a distinct type so a
/// preview can never be confused with (or substituted for) the
/// full payload, which is reached only via `follow_ref`. The
/// underlying record is never truncated; only the preview elides,
/// and `truncated` says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventPreview {
    pub text: String,
    pub truncated: bool,
}

impl EventPreview {
    /// Build a preview from a full body, eliding past
    /// [`PREVIEW_MAX_CHARS`] on a char boundary.
    pub fn new(body: &str) -> EventPreview {
        let mut chars = body.char_indices();
        match chars.nth(PREVIEW_MAX_CHARS) {
            None => EventPreview {
                text: body.to_string(),
                truncated: false,
            },
            Some((byte, _)) => EventPreview {
                text: body[..byte].to_string(),
                truncated: true,
            },
        }
    }
}

/// One deliverable event, mirroring the wire `EventFrame` 1:1
/// minus wire types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusEvent {
    /// Stable across redelivery.
    pub event_id: String,
    pub class: EventClass,
    /// The subscription namespace tag (brain name / topic path).
    pub tag: String,
    pub preview: EventPreview,
    /// Followable space-row pointer — THE payload path.
    pub follow_ref: String,
    /// RFC 3339 timestamp.
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BusError {
    /// An ack/read named an event_id the source does not know.
    #[error("unknown event_id: {0}")]
    UnknownEvent(String),
    /// An ack/read named an event not delivered to this session.
    #[error("event_id not delivered to this session: {0}")]
    ForeignEvent(String),
    /// An ack skipped an earlier delivered event from the same
    /// source: acks are contiguous per source or refused whole.
    #[error("non-contiguous ack at event_id: {0}")]
    NonContiguousAck(String),
    /// A wire class value outside the closed list (0 included).
    #[error("unknown event class wire value: {0}")]
    UnknownClass(i32),
    /// The supplied cursor can no longer be honored; the caller
    /// must surface a resync (never a silent skip) and replay
    /// from `cursor`.
    #[error("resync required: {reason}")]
    ResyncRequired {
        reason: String,
        cursor: OpaqueCursor,
    },
    #[error("bus: {0}")]
    Internal(String),
}

/// The contract epic 8 fills and the T3b stream service consumes.
/// Inbox/digest queries stay epic 8 (not this trait).
#[allow(clippy::double_must_use)] // async_trait boxes futures (cf. grpc.rs pb)
#[async_trait::async_trait]
pub trait EventSource: Send + Sync {
    /// Deliver, in per-source order, every event matching
    /// `prefixes` (bare brain = exact, trailing slash = subtree)
    /// after `cursor`, then live events as they arrive. Subscribing
    /// NEVER advances any cursor.
    async fn subscribe(
        &self,
        session_id: &str,
        prefixes: &[String],
        cursor: Option<&OpaqueCursor>,
    ) -> Result<BusEventReceiver, BusError>;

    /// Advance the session's replay cursor over `event_ids` —
    /// each must already have been delivered TO THIS SESSION and
    /// the ack must be contiguous per source, else the whole ack
    /// refuses (`UnknownEvent`/`ForeignEvent`/`NonContiguousAck`)
    /// and the cursor is unchanged. Returns the new opaque cursor.
    async fn ack(&self, session_id: &str, event_ids: &[String]) -> Result<OpaqueCursor, BusError>;

    /// Mark `event_ids` explicitly read (blocker/delegation) and
    /// return them. Distinct from ack: the replay cursor does
    /// NOT advance.
    async fn read(&self, session_id: &str, event_ids: &[String])
        -> Result<Vec<BusEvent>, BusError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    fn ev(id: &str, class: EventClass, tag: &str) -> BusEvent {
        BusEvent {
            event_id: id.into(),
            class,
            tag: tag.into(),
            preview: EventPreview {
                text: format!("body of {id}"),
                truncated: false,
            },
            follow_ref: format!("space:events:{id}"),
            at: "2026-11-27T00:00:00Z".into(),
        }
    }

    /// In-memory EventSource: finite per-session delivery in order;
    /// cursor = count of contiguously acked events (u64 LE) — a
    /// TEST format only (epic 8 owns the real one).
    #[derive(Default)]
    struct FakeSource {
        /// session_id -> (ordered deliverable events, acked count)
        inner: Mutex<HashMap<String, (Vec<BusEvent>, usize)>>,
    }

    impl FakeSource {
        fn seed(&self, session: &str, events: Vec<BusEvent>) {
            self.inner
                .lock()
                .unwrap()
                .insert(session.into(), (events, 0));
        }
        fn cursor_of(&self, session: &str) -> OpaqueCursor {
            let n = self.inner.lock().unwrap()[session].1 as u64;
            OpaqueCursor(n.to_le_bytes().to_vec())
        }
    }

    #[allow(clippy::double_must_use)] // async_trait boxes futures (cf. grpc.rs pb)
    #[async_trait::async_trait]
    impl EventSource for FakeSource {
        async fn subscribe(
            &self,
            session_id: &str,
            _prefixes: &[String],
            cursor: Option<&OpaqueCursor>,
        ) -> Result<BusEventReceiver, BusError> {
            let from = match cursor {
                Some(c) if c.0.len() == 8 => {
                    u64::from_le_bytes(c.0[..8].try_into().unwrap()) as usize
                }
                _ => 0,
            };
            let events: Vec<BusEvent> = {
                let g = self.inner.lock().unwrap();
                let (all, _) = g
                    .get(session_id)
                    .ok_or_else(|| BusError::Internal("unknown session".into()))?;
                all[from.min(all.len())..].to_vec()
            };
            let (tx, rx) = mpsc::channel(events.len().max(1));
            for e in events {
                let _ = tx.send(Ok(e)).await;
            }
            Ok(rx)
        }

        async fn ack(
            &self,
            session_id: &str,
            event_ids: &[String],
        ) -> Result<OpaqueCursor, BusError> {
            let mut g = self.inner.lock().unwrap();
            // Unknown anywhere in the fake's world refuses as unknown;
            // known-but-another-session's refuses as foreign.
            let known: Vec<String> = g
                .values()
                .flat_map(|(evs, _)| evs.iter().map(|e| e.event_id.clone()))
                .collect();
            let (all, acked) = g
                .get_mut(session_id)
                .ok_or_else(|| BusError::Internal("unknown session".into()))?;
            for id in event_ids {
                if !known.contains(id) {
                    return Err(BusError::UnknownEvent(id.clone()));
                }
                if !all.iter().any(|e| &e.event_id == id) {
                    return Err(BusError::ForeignEvent(id.clone()));
                }
            }
            for id in event_ids {
                match all.get(*acked) {
                    Some(e) if &e.event_id == id => *acked += 1,
                    _ => return Err(BusError::NonContiguousAck(id.clone())),
                }
            }
            Ok(OpaqueCursor((*acked as u64).to_le_bytes().to_vec()))
        }

        async fn read(
            &self,
            session_id: &str,
            event_ids: &[String],
        ) -> Result<Vec<BusEvent>, BusError> {
            let g = self.inner.lock().unwrap();
            let (all, _) = g
                .get(session_id)
                .ok_or_else(|| BusError::Internal("unknown session".into()))?;
            let mut out = Vec::new();
            for id in event_ids {
                match all.iter().find(|e| &e.event_id == id) {
                    Some(e) => out.push(e.clone()),
                    None => return Err(BusError::ForeignEvent(id.clone())),
                }
            }
            Ok(out)
        }
    }

    #[test]
    fn preview_elides_at_the_cap_on_char_boundaries() {
        let body = "é".repeat(PREVIEW_MAX_CHARS + 50);
        let p = EventPreview::new(&body);
        assert!(p.truncated);
        assert_eq!(p.text.chars().count(), PREVIEW_MAX_CHARS);
        let short = EventPreview::new("hi");
        assert!(!short.truncated);
        assert_eq!(short.text, "hi");
    }

    #[test]
    fn wire_class_values_round_trip_and_unknown_refuses() {
        for class in EventClass::ALL {
            assert_eq!(
                EventClass::from_wire_value(class.to_wire_value()).unwrap(),
                class
            );
        }
        // 0 = unspecified, 999 = from the future: both refuse,
        // never default to Chat.
        assert_eq!(
            EventClass::from_wire_value(0),
            Err(BusError::UnknownClass(0))
        );
        assert_eq!(
            EventClass::from_wire_value(999),
            Err(BusError::UnknownClass(999))
        );
    }

    #[tokio::test]
    async fn fake_source_subscribe_ack_advances_cursor() {
        let src = FakeSource::default();
        src.seed(
            "s1",
            vec![
                ev("e1", EventClass::Chat, "bus/"),
                ev("e2", EventClass::Blocker, "bus/"),
            ],
        );
        let mut rx = src.subscribe("s1", &["bus/".into()], None).await.unwrap();
        let first = rx.recv().await.unwrap().unwrap();
        let second = rx.recv().await.unwrap().unwrap();
        assert_eq!(first.event_id, "e1");
        assert_eq!(second.event_id, "e2");
        assert!(rx.recv().await.is_none(), "finite fake stream ends");

        let before = src.cursor_of("s1");
        let after = src.ack("s1", &["e1".into(), "e2".into()]).await.unwrap();
        assert_ne!(before, after, "ack advances the cursor");
        // Re-subscribing from the new cursor redelivers nothing.
        let mut rx2 = src
            .subscribe("s1", &["bus/".into()], Some(&after))
            .await
            .unwrap();
        assert!(rx2.recv().await.is_none());
        // …while the pre-ack cursor still replays both (redelivery
        // of unacked events is correct).
        let mut rx3 = src
            .subscribe("s1", &["bus/".into()], Some(&before))
            .await
            .unwrap();
        assert_eq!(rx3.recv().await.unwrap().unwrap().event_id, "e1");
    }

    #[tokio::test]
    async fn ack_of_unknown_or_foreign_ids_refuses_and_holds_cursor() {
        let src = FakeSource::default();
        src.seed("s1", vec![ev("e1", EventClass::Chat, "bus/")]);
        src.seed("s2", vec![ev("x1", EventClass::Chat, "bus/")]);
        let before = src.cursor_of("s1");
        assert_eq!(
            src.ack("s1", &["nope".into()]).await,
            Err(BusError::UnknownEvent("nope".into()))
        );
        assert_eq!(
            src.ack("s1", &["x1".into()]).await,
            Err(BusError::ForeignEvent("x1".into())),
            "another session's event is foreign, not ackable"
        );
        assert_eq!(src.cursor_of("s1"), before, "refused ack moves nothing");
    }

    #[tokio::test]
    async fn read_marks_without_advancing_the_cursor() {
        let src = FakeSource::default();
        src.seed("s1", vec![ev("b1", EventClass::Blocker, "bus/")]);
        let before = src.cursor_of("s1");
        let got = src.read("s1", &["b1".into()]).await.unwrap();
        assert_eq!(got[0].class, EventClass::Blocker);
        assert_eq!(src.cursor_of("s1"), before, "read never acks");
        // And the event still replays (unacked) on re-subscribe.
        let mut rx = src.subscribe("s1", &[], Some(&before)).await.unwrap();
        assert_eq!(rx.recv().await.unwrap().unwrap().event_id, "b1");
    }

    #[tokio::test]
    async fn non_contiguous_ack_refuses_whole() {
        let src = FakeSource::default();
        src.seed(
            "s1",
            vec![
                ev("e1", EventClass::Chat, "bus/"),
                ev("e2", EventClass::Chat, "bus/"),
            ],
        );
        assert_eq!(
            src.ack("s1", &["e2".into()]).await,
            Err(BusError::NonContiguousAck("e2".into()))
        );
        assert_eq!(
            src.cursor_of("s1"),
            OpaqueCursor(0u64.to_le_bytes().to_vec())
        );
    }
}
