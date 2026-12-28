use super::*;
use hifishifter_capture::project_map::AnchorPolicy;
use hifishifter_capture::tape_index::{ProbeBlock, TapeSamples};

/// A non-periodic tape for the alignment cases (generator of `anchor_probe_tests`).
struct AnchorTape {
    origin: i64,
    left: Vec<f32>,
}

impl TapeSamples for AnchorTape {
    fn origin(&self) -> i64 {
        self.origin
    }
    fn left(&self) -> &[f32] {
        &self.left
    }
    fn right(&self) -> &[f32] {
        &[]
    }
    fn covered(&self) -> &[std::ops::Range<i64>] {
        &[]
    }
}

fn anchor_noise(frames: usize, seed: u64) -> Vec<f32> {
    let mut state = seed | 1;
    (0..frames)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state >> 40) as f32 / (1_u64 << 24) as f32) - 0.5
        })
        .collect()
}

/// Records a stretch at the project `start` frame and promotes it to a take (symptoms only appear
/// when the clip is not at project 0).
fn record_at(owner: &Arc<ExtensionOwner>, start: i64, frames: usize) {
    owner.capture().start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.25_f32; frames].into_boxed_slice());
    owner.capture().on_block(InputBlock {
        start,
        frames,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing: true,
    });
    owner.capture().stop().unwrap();
}

/// Invariant: a host reading outside the clip and no content match means no anchor (pass-through),
/// not the clip start (VEGAS puts the clip at 28.000 s while `projectTimeSamples` sits at 18.62 s).
#[test]
fn a_playhead_outside_the_clip_is_not_a_guess() {
    const RATE: i64 = 48_000;
    const START: i64 = 28 * RATE;
    let owner = insert_owner();
    record_at(&owner, START, RATE as usize);
    assert_eq!(
        owner.project_position_for_tape(0, 893_720, 893_720),
        super::NO_POSITION
    );
    // For A/B in the field, the clip policy still converts from the clip start.
    let forced = owner
        .capture()
        .feed_anchor(893_720, AnchorPolicy::Clip)
        .unwrap();
    assert_eq!(forced.project(0), Some(START));
    assert_eq!(forced.project(RATE / 2), Some(START + RATE / 2));
}

/// Invariant: a preview started from the playhead has no anchor without a content match: Render As
/// leaves its last cursor in the same reading. The playhead policy brings the old rule back.
#[test]
fn a_preview_that_starts_mid_item_has_no_anchor_without_position_evidence() {
    const RATE: i64 = 48_000;
    const START: i64 = 15 * RATE;
    let owner = insert_owner();
    // Clip from 15.000 s, 4 s long; the playhead is mid-clip (17.000 s).
    record_at(&owner, START, 4 * RATE as usize);
    let playhead = 17 * RATE;
    for tape_frame in [0, 9_040] {
        assert_eq!(
            owner.project_position_for_tape(tape_frame, playhead, playhead),
            super::NO_POSITION
        );
    }
    let forced = owner
        .capture()
        .feed_anchor(playhead, AnchorPolicy::Playhead)
        .unwrap();
    assert_eq!(forced.project(0), Some(playhead));
    assert_eq!(forced.project(9_040), Some(playhead + 9_040));
}

/// Invariant: an anchor past the clip end has no mapping (pass-through); it must not keep counting.
#[test]
fn an_anchor_never_runs_past_the_item_end() {
    const RATE: i64 = 48_000;
    const START: i64 = 15 * RATE;
    let owner = insert_owner();
    record_at(&owner, START, RATE as usize);
    let playhead = START + RATE / 2;
    let anchor = owner
        .capture()
        .feed_anchor(playhead, AnchorPolicy::Playhead)
        .unwrap();
    assert_eq!(anchor.project(RATE / 2 - 1), Some(playhead + RATE / 2 - 1));
    assert_eq!(anchor.project(RATE / 2), None);
}

/// Invariant: an anchor confirmed by content is constant for the whole feed stream (mid-stream
/// readings are ignored).
#[test]
fn the_anchor_is_chosen_once_per_feed() {
    const RATE: i64 = 48_000;
    const START: i64 = 15 * RATE;
    const BLOCK: usize = 960;
    let owner = insert_owner();
    record_at(&owner, START, 4 * RATE as usize);
    let left = anchor_noise(4 * RATE as usize, 23);
    owner.capture().publish_tape_probe(Arc::new(AnchorTape {
        origin: START,
        left: left.clone(),
    }));
    let playhead = 17 * RATE;
    for index in 0..2 {
        let before = index * BLOCK;
        let block = ProbeBlock {
            left: &left[before..before + BLOCK],
            right: &[],
            frames_before: before as i64,
        };
        assert_eq!(
            owner.project_position_for_stream_probed(
                ProcessStream::Realtime,
                before as i64,
                playhead,
                playhead,
                Some(block),
            ),
            START + before as i64
        );
    }
    // The host later reports another position: the confirmed anchor stays.
    assert_eq!(
        owner.project_position_for_stream_probed(ProcessStream::Realtime, 0, playhead, START, None),
        START
    );
}

/// Invariant: with no mapping the read position is "unknown", not 0 (a legal position).
#[test]
fn no_mapping_means_passthrough_not_garbage() {
    let owner = insert_owner();
    assert_eq!(
        owner.project_position_for_tape(0, 893_720, 893_720),
        super::NO_POSITION,
        "没有素材就没有映射，读位置必须是未知"
    );
}
