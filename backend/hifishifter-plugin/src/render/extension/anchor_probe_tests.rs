//! Content-anchoring integration cases: from the host-reported position to the measured one.
//! No host or audio device; the three wrong shapes (shift, old cursor, no anchor) look alike.

use super::*;
use hifishifter_capture::anchor_probe::{ProbeBlock, TapeSamples};
use hifishifter_capture::project_map::{AnchorPolicy, AnchorSource, ProjectMapSegment};

const RATE: i64 = 48_000;
/// Clip start: 15.000 s.
const CLIP_START: i64 = 15 * RATE;
/// The field's "previous cursor": 39.396 s.
const CURSOR: i64 = 1_891_012;
const BLOCK: usize = 960;

/// A controllable dry-sound material (deterministic aperiodic noise).
struct TestTape {
    left: Vec<f32>,
    covered: Vec<std::ops::Range<i64>>,
}

impl TapeSamples for TestTape {
    fn origin(&self) -> i64 {
        CLIP_START
    }
    fn left(&self) -> &[f32] {
        &self.left
    }
    fn right(&self) -> &[f32] {
        &[]
    }
    fn covered(&self) -> &[std::ops::Range<i64>] {
        &self.covered
    }
}

fn noise(frames: usize, seed: u64) -> Vec<f32> {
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

/// A 4 s material plus a mapping table that maps the whole of it to the clip [15 s, 19 s).
fn fixture() -> (Arc<ExtensionOwner>, Vec<f32>) {
    let owner = Arc::new(ExtensionOwner::default());
    let tape = TestTape {
        left: noise(4 * RATE as usize, 23),
        covered: Vec::new(),
    };
    let samples: Vec<f32> = tape.left.clone();
    owner.capture().publish_project_map_for_test(
        3,
        &[ProjectMapSegment {
            tape_start: 0,
            tape_end: 4 * RATE,
            project_start: CLIP_START,
            take: 1,
        }],
    );
    owner.capture().publish_tape_probe(Arc::new(tape));
    (owner, samples)
}

fn project(owner: &ExtensionOwner, tape_frame: i64, hint: i64, block: &[f32]) -> i64 {
    let block = ProbeBlock {
        left: block,
        right: &[],
        frames_before: 0,
    };
    owner.project_position_for_stream_probed(
        ProcessStream::Realtime,
        tape_frame,
        hint,
        hint,
        Some(block),
    )
}

fn anchor_source(owner: &ExtensionOwner) -> Option<AnchorSource> {
    AnchorSource::from_code(
        owner.streams[ProcessStream::Realtime.index()]
            .anchor_source
            .load(Ordering::Acquire),
    )
}

/// Main case: the Render As anchor moves from the cursor to the content (cursor 39.396 s, fed
/// content is the clip start; the position rule would shift the render by 24.396 s).
#[test]
fn a_render_anchored_on_the_cursor_is_moved_to_the_content() {
    let (owner, samples) = fixture();
    let block = samples[0..BLOCK].to_vec();
    // Feed-domain frame 0 is the clip start; the cursor lies inside the clip window.
    assert_eq!(project(&owner, 0, CURSOR, &block), CLIP_START);
    assert_eq!(
        anchor_source(&owner),
        Some(AnchorSource::Content),
        "锚点必须由内容判定给出，而不是位置规则"
    );
}

/// Invariant: a preview started from the playhead is unchanged frame by frame.
#[test]
fn a_preview_that_starts_mid_item_is_unchanged() {
    let (owner, samples) = fixture();
    let playhead = CLIP_START + 2 * RATE;
    let start = (playhead - CLIP_START) as usize;
    let block = samples[start..start + BLOCK].to_vec();
    assert_eq!(
        project(&owner, 0, playhead, &block),
        playhead,
        "播放头在片段内时，内容判定给出的就是播放头"
    );
    assert_eq!(anchor_source(&owner), Some(AnchorSource::Content));
}

/// Invariant: a feed stream's anchor is assigned only once.
#[test]
fn the_anchor_is_assigned_exactly_once_per_feed() {
    let (owner, samples) = fixture();
    let first = samples[0..BLOCK].to_vec();
    assert_eq!(project(&owner, 0, CURSOR, &first), CLIP_START);
    // After 150 blocks (144 000 frames, within the 4 s material) the anchor must be unchanged.
    let mut tape_frame = 0_i64;
    for index in 0..150 {
        tape_frame += BLOCK as i64;
        let offset = (index as usize * BLOCK) % (samples.len() - BLOCK);
        let block = samples[offset..offset + BLOCK].to_vec();
        // Later blocks all report the same host reading (the real shape of a pinned stream).
        let position = project(&owner, tape_frame, CURSOR, &block);
        assert_eq!(
            position,
            CLIP_START + tape_frame,
            "锚点一旦定稿，每一块都必须落在同一条时间轴上"
        );
    }
}

/// Invariant: once finalized, a content change does not re-anchor.
#[test]
fn a_decided_anchor_never_changes_mid_feed() {
    let (owner, samples) = fixture();
    let first = samples[0..BLOCK].to_vec();
    assert_eq!(project(&owner, 0, CURSOR, &first), CLIP_START);
    // Swap in unrelated content with the same host reading: the same feed stream (the cache key is
    // `(mapping generation, first_raw)`).
    let other = noise(BLOCK, 99);
    let position = project(&owner, BLOCK as i64, CURSOR, &other);
    assert_eq!(
        position,
        CLIP_START + BLOCK as i64,
        "定稿之后只按原锚点推进，内容变化不得改零点"
    );
    assert_eq!(anchor_source(&owner), Some(AnchorSource::Content));
}

/// The switch stays observable: with a forced clip the content verdict does not take part.
#[test]
fn a_forced_policy_skips_the_content_probe() {
    let (owner, samples) = fixture();
    let block = samples[0..BLOCK].to_vec();
    let probe = ProbeBlock {
        left: &block,
        right: &[],
        frames_before: 0,
    };
    let outcome = owner
        .capture()
        .feed_anchor_probed(CURSOR, AnchorPolicy::Clip, Some(probe));
    assert!(outcome.probe.is_none(), "强制策略下不许跑探测");
    assert_eq!(
        outcome.anchor.map(|anchor| anchor.source),
        Some(AnchorSource::Clip)
    );
}

/// Why the latest anchor solve of this stream found no position.
fn absence(owner: &ExtensionOwner) -> AnchorAbsence {
    AnchorAbsence::from_code(
        owner.streams[ProcessStream::Realtime.index()]
            .anchor_absent
            .load(Ordering::Acquire),
    )
}

/// A silent block having no anchor is by design and must say which kind it is (VEGAS renders start
/// with digital silence; the cause is carried out of the solve function).
#[test]
fn a_silent_head_says_why_it_has_no_anchor() {
    let (owner, _samples) = fixture();
    let silence = vec![0.0_f32; BLOCK];
    assert_eq!(project(&owner, 0, CURSOR, &silence), NO_POSITION);
    assert_eq!(absence(&owner), AnchorAbsence::Silent);
    assert!(
        absence(&owner).is_expected(),
        "静音是设计：直通输出的是同一份静音，一个样本都没变"
    );
}

/// Too-short blocks likewise: 128 frames cannot fold enough envelope cells, the probe answers
/// `short`.
#[test]
fn a_block_shorter_than_the_probe_needs_says_short() {
    let (owner, samples) = fixture();
    let short = samples[0..128].to_vec();
    assert_eq!(project(&owner, 0, CURSOR, &short), NO_POSITION);
    assert_eq!(absence(&owner), AnchorAbsence::Short);
    assert!(absence(&owner).is_expected());
}

/// A missing mapping table is a defect: the same "no position" but it stays at WARN.
#[test]
fn an_empty_map_is_never_an_expected_absence() {
    let owner = Arc::new(ExtensionOwner::default());
    let block = noise(BLOCK, 7);
    assert_eq!(project(&owner, 0, CURSOR, &block), NO_POSITION);
    assert_eq!(absence(&owner), AnchorAbsence::Mapping);
    assert!(
        !absence(&owner).is_expected(),
        "映射表没到是缺陷：它必须留在 WARN 上"
    );
}

/// Every cause has its own code and name, and only "silence / short" count as by design.
#[test]
fn every_absence_round_trips_and_only_the_expected_ones_are_quiet() {
    let all = [
        AnchorAbsence::None,
        AnchorAbsence::Mapping,
        AnchorAbsence::Silent,
        AnchorAbsence::Short,
        AnchorAbsence::NoMaterial,
        AnchorAbsence::Ambiguous,
        AnchorAbsence::Busy,
        AnchorAbsence::Unmapped,
        AnchorAbsence::NoRaw,
        AnchorAbsence::PastEnd,
    ];
    for absence in all {
        assert_eq!(
            AnchorAbsence::from_code(absence.code()),
            absence,
            "{} 的编码必须能还原",
            absence.as_str()
        );
        let expected = matches!(absence, AnchorAbsence::Silent | AnchorAbsence::Short);
        assert_eq!(absence.is_expected(), expected, "{}", absence.as_str());
    }
    let names: Vec<&str> = all.iter().map(|absence| absence.as_str()).collect();
    let unique: std::collections::BTreeSet<&str> = names.iter().copied().collect();
    assert_eq!(unique.len(), names.len(), "每个原因都必须有自己的名字");
}
