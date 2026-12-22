//! Regression of the retention rules of `assigned_timeline`.

use super::*;
use hifishifter_plugin_core::sync;

/// An empty folder track / a child track with only muted items must still exist as a parameter
/// root. Regression: the old code filtered clips by region and then dropped all tracks without
/// clips, so a track assigned a sequence but currently without clips vanished ("the track is
/// gone"), contradicting `add_group_view_tracks`.
#[test]
fn a_sequence_without_clips_still_yields_a_parameter_root() {
    let (model, owners, _ids) = crate::test_support::workspace_fixture();
    let document = model.session();
    let owner = &owners[0];
    {
        let mut timeline = document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let timeline = timeline.as_mut().unwrap();
        timeline.tracks.push(
            serde_json::from_value(
                serde_json::json!({"id":"empty","name":"empty folder","order":2}),
            )
            .unwrap(),
        );
        assert_eq!(timeline.tracks.len(), 3);
    }
    let sequence_key = 4242_u64;
    document
        .sequence_regions
        .lock_or_recover()
        .insert(sequence_key, std::collections::HashSet::new());
    document
        .sequence_track_index
        .lock_or_recover()
        .insert(sequence_key, 2);
    owner
        .sequences
        .lock_or_recover()
        .insert(owner.role.load(Ordering::Acquire), vec![sequence_key]);

    let timeline = owner.assigned_timeline(&document).unwrap();
    assert!(
        timeline.tracks.iter().any(|track| track.id == "empty"),
        "被分配 sequence 的空轨道必须留下：{:?}",
        timeline.tracks.iter().map(|t| &t.id).collect::<Vec<_>>()
    );
    assert_eq!(timeline.clips.len(), 1, "空轨道不带来任何 clip");

    // Reverse: an empty track with no assigned sequence is still dropped (the old "zero
    // assignment sees zero tracks" constraint must not be relaxed).
    document
        .sequence_track_index
        .lock_or_recover()
        .remove(&sequence_key);
    let timeline = owner.assigned_timeline(&document).unwrap();
    assert!(
        !timeline.tracks.iter().any(|track| track.id == "empty"),
        "未分配的空轨道不得留下"
    );
    document.close();
}
