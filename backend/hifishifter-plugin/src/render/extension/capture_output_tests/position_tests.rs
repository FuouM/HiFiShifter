use super::*;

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

/// Invariant: the read position follows the clip's project position, not the host playhead (VEGAS
/// puts the clip at 28.000 s while `projectTimeSamples` sits at 18.62 s).
#[test]
fn project_position_follows_the_clip_not_the_playhead() {
    const RATE: i64 = 48_000;
    const START: i64 = 28 * RATE;
    let owner = insert_owner();
    record_at(&owner, START, RATE as usize);
    // The host reading (893 720 = 18.62 s) is only a disambiguation hint, never part of the
    // conversion.
    assert_eq!(
        owner.project_position_for_tape(0, 893_720, 893_720),
        START,
        "磁带第 0 帧在工程 28.000 s"
    );
    assert_eq!(
        owner.project_position_for_tape(RATE / 2, 893_720, 893_720),
        START + RATE / 2,
        "逐帧跟随，步长就是 1:1"
    );
}

/// Invariant: a preview started from the playhead reads from the playhead, not the clip start (the
/// pre-roll feeds from the playhead).
#[test]
fn a_preview_that_starts_mid_item_reads_from_the_playhead() {
    const RATE: i64 = 48_000;
    const START: i64 = 15 * RATE;
    let owner = insert_owner();
    // Clip from 15.000 s, 4 s long; the playhead is mid-clip (17.000 s).
    record_at(&owner, START, 4 * RATE as usize);
    let playhead = 17 * RATE;
    assert_eq!(
        owner.project_position_for_tape(0, playhead, playhead),
        playhead,
        "喂入域第 0 帧就是播放头那一刻"
    );
    assert_eq!(
        owner.project_position_for_tape(9_040, playhead, playhead),
        playhead + 9_040,
        "逐帧跟随，步长 1:1"
    );
}

/// Invariant: an anchor past the clip end has no mapping (pass-through); it must not keep counting.
#[test]
fn an_anchor_never_runs_past_the_item_end() {
    const RATE: i64 = 48_000;
    const START: i64 = 15 * RATE;
    let owner = insert_owner();
    record_at(&owner, START, RATE as usize);
    let playhead = START + RATE / 2;
    assert_eq!(
        owner.project_position_for_tape(RATE / 2 - 1, playhead, playhead),
        playhead + RATE / 2 - 1
    );
    assert_eq!(
        owner.project_position_for_tape(RATE / 2, playhead, playhead),
        super::NO_POSITION,
        "片段末尾之后没有映射"
    );
}

/// Invariant: the anchor is constant for a whole feed stream (mid-stream readings are ignored).
#[test]
fn the_anchor_is_chosen_once_per_feed() {
    const RATE: i64 = 48_000;
    const START: i64 = 15 * RATE;
    let owner = insert_owner();
    record_at(&owner, START, 4 * RATE as usize);
    let playhead = 17 * RATE;
    let first = owner.project_position_for_tape(0, playhead, playhead);
    // The host later reports another position: the first-block reading stays the anchor.
    let later = owner.project_position_for_tape(0, playhead, START);
    assert_eq!(first, playhead);
    assert_eq!(later, first, "同一条流中途改读数不许挪动锚点");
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
