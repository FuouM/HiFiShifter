//! The edit-command commit tail in one place (refactor plan item T4).
//!
//! Every timeline edit command ended with the same steps, written out by hand about 45 times:
//! lock the timeline, take the undo checkpoint, mutate, hand the new timeline to the audio
//! engine, and build the payload (usually with the project meta). `commit_timeline` is that
//! sequence; `publish_edit` / `publish_edit_with_project` are its tail, for commands whose
//! body needs the lock guard itself (early returns, validation before the checkpoint).
//!
//! Lock order is unchanged: the timeline lock is taken here, and the project lock is taken
//! inside `project_meta_payload` while the timeline lock is held, exactly as the hand-written
//! tails did. A caller that holds `transport_lock` keeps taking it first.

use super::{AppState, HistoryOp, TimelineState};
use hifishifter_kernel::models::TimelineStatePayload;
use hifishifter_kernel::sync::MutexExt;

impl AppState {
    /// Hands the edited timeline to the audio engine and builds its payload. Call it while the
    /// timeline lock is still held, after the mutation.
    pub fn publish_edit(&self, tl: &TimelineState) -> TimelineStatePayload {
        self.audio_engine.update_timeline(tl.clone());
        self.timeline_payload(tl)
    }

    /// `publish_edit` plus the project meta: the full payload most edit commands return.
    pub fn publish_edit_with_project(&self, tl: &TimelineState) -> TimelineStatePayload {
        let mut payload = self.publish_edit(tl);
        payload.project = Some(self.project_meta_payload());
        payload
    }

    /// Lock -> checkpoint `op` -> `mutate` -> publish (with project meta), in that order.
    ///
    /// Returns the payload and whatever `mutate` returned. `mutate` must not take the timeline
    /// lock again (it already runs under it).
    pub fn commit_timeline<R>(
        &self,
        op: HistoryOp,
        mutate: impl FnOnce(&mut TimelineState) -> R,
    ) -> (TimelineStatePayload, R) {
        let mut tl = self.timeline.lock_or_recover();
        self.checkpoint_timeline(&tl, op);
        let out = mutate(&mut tl);
        let payload = self.publish_edit_with_project(&tl);
        (payload, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_timeline_checkpoints_mutates_and_publishes_with_project() {
        let state = AppState::default();
        let tracks_before = state.timeline.lock_or_recover().tracks.len();

        let (payload, out) = state.commit_timeline(HistoryOp::AddTrack, |tl| {
            tl.add_track(Some("committed".into()), None, None);
            tl.tracks.len()
        });

        assert_eq!(out, tracks_before + 1);
        assert!(
            payload.project.is_some(),
            "full payload carries the project meta"
        );
        assert!(payload.tracks.iter().any(|t| t.name == "committed"));

        // The checkpoint was taken before the mutation: undo restores the old track count.
        let undone = state.undo_timeline();
        assert!(undone.ok);
        assert_eq!(state.timeline.lock_or_recover().tracks.len(), tracks_before);
    }

    #[test]
    fn publish_edit_matches_the_hand_written_tail() {
        let state = AppState::default();
        let tl = state.timeline.lock_or_recover();
        let plain = state.publish_edit(&tl);
        let full = state.publish_edit_with_project(&tl);
        assert!(plain.project.is_none());
        assert!(full.project.is_some());
        // Each payload takes its own revision, as two timeline_payload calls did.
        assert!(full.revision > plain.revision);
    }
}
