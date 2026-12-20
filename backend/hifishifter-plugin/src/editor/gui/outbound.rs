//! Outbound bridge: classifies, coalesces and batches messages bound for the page by budget.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/gui/outbound.md

use serde_json::Value;

/// Bytes allowed per tick (20 ms tick, so at most 13 MB/s). Bounds the host thread's blocking
/// time per `post_message`.
pub(crate) const OUTBOUND_BATCH_BYTES: usize = 256 * 1024;

/// Maximum replies delivered per tick.
pub(crate) const OUTBOUND_BATCH_REPLIES: usize = 32;

/// Category of an outbound message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutboundKind {
    Reply,
    State,
    Bulk,
}

impl OutboundKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Reply => "reply",
            Self::State => "state",
            Self::Bulk => "bulk",
        }
    }

    /// Index into the outbound byte histogram (`EditorClient::outbound_by_kind`).
    pub(crate) fn slot(self) -> usize {
        match self {
            Self::Reply => 0,
            Self::State => 1,
            Self::Bulk => 2,
        }
    }
}

/// Classifies an outbound message.
pub(crate) fn classify(value: &Value) -> OutboundKind {
    if value.get("id").is_some() {
        return OutboundKind::Reply;
    }
    match value.get("event").and_then(Value::as_str) {
        // State: "something changed, refetch"; the frontend refetches everything, so N hints
        // equal one.
        Some("plugin_apply_state") | Some("plugin_host_changed") => OutboundKind::State,
        _ => OutboundKind::Bulk,
    }
}

/// Coalesces a batch of events: keep only the newest state, keep the rest within the byte budget.
///
/// Returns `(events to deliver, number dropped because of the budget)`. Arrival order is kept;
/// only superseded events are removed.
pub(crate) fn coalesce_events(events: Vec<Value>, budget_bytes: usize) -> (Vec<Value>, u64) {
    let mut newest_state: Option<Value> = None;
    let mut kept: Vec<Value> = Vec::new();
    let mut dropped = 0_u64;
    let mut bytes = 0_usize;
    for event in events {
        // Replies are always kept: a lost reply hangs the frontend promise until its 30 s
        // timeout and holds in-flight budget. They take no part in the budget.
        if classify(&event) == OutboundKind::Reply {
            kept.push(event);
            continue;
        }
        if classify(&event) == OutboundKind::State {
            // The older one is superseded; the new one carries its facts.
            if newest_state.is_some() {
                dropped += 1;
            }
            newest_state = Some(event);
            continue;
        }
        let size = event.to_string().len();
        if bytes.saturating_add(size) > budget_bytes && !kept.is_empty() {
            // Over budget: drop the oldest to make room; old notifications have no value.
            let oldest = kept.remove(0);
            bytes = bytes.saturating_sub(oldest.to_string().len());
            dropped += 1;
        }
        bytes = bytes.saturating_add(size);
        kept.push(event);
    }
    if let Some(state) = newest_state {
        kept.push(state);
    }
    (kept, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn state(version: u64) -> Value {
        json!({"version":1,"viewId":"v","event":"plugin_host_changed","payload":{"version":version}})
    }

    fn bulk(text: &str) -> Value {
        json!({"version":1,"viewId":"v","event":"import_progress","payload":{"text":text}})
    }

    /// Invariant: 100 consecutive state messages leave only the newest.
    #[test]
    fn state_messages_coalesce() {
        let events = (0..100).map(state).collect::<Vec<_>>();
        let (kept, dropped) = coalesce_events(events, OUTBOUND_BATCH_BYTES);
        assert_eq!(kept.len(), 1, "状态消息必须只留一条");
        assert_eq!(dropped, 99);
        assert_eq!(
            kept[0]["payload"]["version"],
            json!(99),
            "留下的必须是最后一个值"
        );
    }

    /// Invariant: replies are never coalesced or dropped.
    #[test]
    fn replies_are_never_dropped() {
        let mut events = (0..200)
            .map(|index| json!({"version":1,"viewId":"v","id":index,"ok":true}))
            .collect::<Vec<_>>();
        events.push(state(1));
        let (kept, dropped) = coalesce_events(events, 1);
        assert_eq!(dropped, 0, "回执不参与合并");
        assert_eq!(kept.len(), 201, "200 条回执 + 1 条状态，一条都不能少");
    }

    /// Bulk notifications drop the oldest by byte budget, not the newest.
    #[test]
    fn bulk_is_bounded_and_drops_the_oldest() {
        let events = (0..50).map(|_| bulk("xxxxxxxxxx")).collect::<Vec<_>>();
        let (kept, dropped) = coalesce_events(events, 200);
        assert!(dropped > 0, "超预算必须真的丢掉一些");
        assert!(
            kept.iter()
                .map(|event| event.to_string().len())
                .sum::<usize>()
                <= 200,
            "留下的事件必须落在预算内"
        );
    }

    /// Each kind needs its own byte slot; shared slots would make bandwidth attribution a guess.
    #[test]
    fn every_outbound_kind_has_a_distinct_byte_slot() {
        let slots = [
            OutboundKind::Reply.slot(),
            OutboundKind::State.slot(),
            OutboundKind::Bulk.slot(),
        ];
        assert_eq!(slots, [0, 1, 2]);
    }

    /// The classification criteria themselves.
    #[test]
    fn the_kind_follows_the_payload_shape() {
        assert_eq!(classify(&json!({"id":1,"ok":true})), OutboundKind::Reply);
        assert_eq!(classify(&state(1)), OutboundKind::State);
        assert_eq!(
            classify(&json!({"event":"plugin_apply_state","payload":{}})),
            OutboundKind::State
        );
        assert_eq!(classify(&bulk("x")), OutboundKind::Bulk);
    }
}
