use super::*;

const RATE: i64 = 48_000;
const ORIGIN: i64 = 720_000;
const BLOCK: usize = 960;

/// A controllable "material": envelope and samples come from here, no host involved.
struct TestTape {
    origin: i64,
    left: Vec<f32>,
    right: Vec<f32>,
    covered: Vec<Range<i64>>,
}

impl TapeSamples for TestTape {
    fn origin(&self) -> i64 {
        self.origin
    }
    fn left(&self) -> &[f32] {
        &self.left
    }
    fn right(&self) -> &[f32] {
        &self.right
    }
    fn covered(&self) -> &[Range<i64>] {
        &self.covered
    }
}

/// Deterministic pseudo-random noise (xorshift64): aperiodic, so the position is unique.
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

/// 1 kHz sine (48-frame period at 48 kHz): the envelope repeats every 3 cells.
fn sine(frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|index| (std::f32::consts::TAU * index as f32 / 48.0).sin() * 0.5)
        .collect()
}

fn tape(left: Vec<f32>, covered: Vec<Range<i64>>) -> TestTape {
    TestTape {
        origin: ORIGIN,
        left,
        right: Vec::new(),
        covered,
    }
}

fn block_of(tape: &TestTape, start: usize, frames: usize) -> Vec<f32> {
    tape.left[start..start + frames].to_vec()
}

fn run(tape: TestTape, block: &[f32], frames_before: i64, hypotheses: &[i64]) -> ProbeVerdict {
    let probe = TapeProbe::new(Arc::new(tape)).expect("素材必须能建立包络");
    let block = ProbeBlock {
        left: block,
        right: &[],
        frames_before,
    };
    locate(
        &block,
        &probe.envelope,
        probe.samples.left(),
        probe.samples.right(),
        hypotheses,
    )
}

/// Invariant: the anchor is where the audio really is.
///
/// Field case, VEGAS Render As: range `[15.000, 46.681]`, cursor left at 39.396 s
/// (1 891 012). The host reports that as `projectTimeSamples`, but the fed content is the clip
/// start (project 720 000). The position rule would shift the render right by 24.396 s; the
/// content check gives 720 000.
#[test]
fn the_anchor_is_where_the_audio_actually_is() {
    let tape = tape(noise(4 * RATE as usize, 7), Vec::new());
    let block = block_of(&tape, 0, BLOCK);
    let cursor = ORIGIN + 1_500 * 48;
    let verdict = run(tape, &block, 0, &[ORIGIN, cursor]);
    assert_eq!(verdict.outcome, ProbeOutcome::Content);
    assert_eq!(
        verdict.offset, ORIGIN,
        "内容说这一块在片段起点，宿主读数（{cursor}）只是上一次的光标"
    );
    assert!(
        verdict.score > 0.9,
        "非周期素材必须高相关：{}",
        verdict.score
    );
    assert!(
        verdict.score - verdict.second > PROBE_MIN_MARGIN,
        "次优必须明显更低：{} vs {}",
        verdict.score,
        verdict.second
    );
}

/// Invariant: a preview starting at the playhead gets the same number from the content check
/// and the position rule. Keeps old behaviour unchanged (the section 1.4 field case cannot
/// tell the two anchors apart because all three values are equal).
#[test]
fn a_preview_at_the_playhead_is_confirmed_by_the_content() {
    let tape = tape(noise(4 * RATE as usize, 11), Vec::new());
    let start = 72_000;
    let block = block_of(&tape, start, BLOCK);
    let hint = ORIGIN + start as i64;
    let verdict = run(tape, &block, 0, &[ORIGIN, hint]);
    assert_eq!(verdict.outcome, ProbeOutcome::Content);
    assert_eq!(verdict.offset, hint, "播放头在片段内时它就是答案");
}

/// Invariant: a silent head does not use up the chance; the first block with signal decides.
///
/// Field case: the render range starts before the clip, so the first 5 blocks are all zero.
/// Silence is silent under any anchor; if it used up the chance, the whole render would fall
/// back to the (wrong) position rule.
#[test]
fn a_silent_head_waits_for_the_first_signal_block() {
    let tape = tape(noise(4 * RATE as usize, 13), Vec::new());
    let silence = vec![0.0_f32; BLOCK];
    let probe = TapeProbe::new(Arc::new(tape)).expect("素材必须能建立包络");
    let locate_block = |block: &[f32], frames_before: i64| {
        let block = ProbeBlock {
            left: block,
            right: &[],
            frames_before,
        };
        locate(
            &block,
            &probe.envelope,
            probe.samples.left(),
            probe.samples.right(),
            &[ORIGIN],
        )
    };
    for index in 0..5_i64 {
        let verdict = locate_block(&silence, index * BLOCK as i64);
        assert_eq!(
            verdict.outcome,
            ProbeOutcome::Undecided(ProbeReason::Silent),
            "静音块必须如实回答 Silent（第 {index} 块）"
        );
    }
    let signal = probe.samples.left()[0..BLOCK].to_vec();
    let frames_before = 5 * BLOCK as i64;
    let verdict = locate_block(&signal, frames_before);
    assert_eq!(verdict.outcome, ProbeOutcome::Content);
    assert_eq!(
        verdict.offset,
        ORIGIN - frames_before,
        "喂入流第 0 帧在素材起点之前 5 个块"
    );
}

/// Invariant: periodic material is never guessed; it falls back to the position rule with a
/// reason.
#[test]
fn an_ambiguous_material_falls_back_with_a_reason() {
    let tape = tape(sine(4 * RATE as usize), Vec::new());
    let block = block_of(&tape, 0, BLOCK);
    let verdict = run(tape, &block, 0, &[ORIGIN]);
    assert_eq!(
        verdict.outcome,
        ProbeOutcome::Undecided(ProbeReason::Ambiguous)
    );
    assert_eq!(verdict.reason().map(ProbeReason::as_str), Some("ambiguous"));
    assert!(
        verdict.score > 0.0,
        "相似度读数必须如实给出：{}",
        verdict.score
    );
    assert!(
        verdict.second > 0.0,
        "次优读数必须如实给出：{}",
        verdict.second
    );
}

/// Invariant: content inside a hole never counts as "matched" (no material must not be taken
/// for silent content).
#[test]
fn a_tape_with_a_hole_is_never_matched_inside_the_hole() {
    let left = noise(4 * RATE as usize, 17);
    let covered = vec![ORIGIN..ORIGIN + RATE, ORIGIN + 2 * RATE..ORIGIN + 4 * RATE];
    let tape = tape(left, covered);
    let start = RATE as usize + 24_000;
    let block = block_of(&tape, start, BLOCK);
    let verdict = run(tape, &block, 0, &[ORIGIN]);
    assert_eq!(
        verdict.outcome,
        ProbeOutcome::Undecided(ProbeReason::NoMaterial)
    );
    assert_eq!(
        verdict.reason().map(ProbeReason::as_str),
        Some("no-material")
    );
}

/// Invariant: a block that is too short is not judged.
#[test]
fn a_short_block_is_not_judged() {
    let tape = tape(noise(4 * RATE as usize, 19), Vec::new());
    let block = block_of(&tape, 0, 128);
    let verdict = run(tape, &block, 0, &[ORIGIN]);
    assert_eq!(verdict.outcome, ProbeOutcome::Undecided(ProbeReason::Short));
    assert_eq!(verdict.reason().map(ProbeReason::as_str), Some("short"));
}

/// Pins the round-7 constant mistake: the hop must be smaller than a host block (round 7 used
/// hop 1024 and `PROBE_MIN_FRAMES` 4096 against VEGAS blocks of 848/960/1200, so the probe
/// never ran).
#[test]
fn the_hop_is_smaller_than_a_host_block() {
    assert!(
        (HOP_FRAMES as usize) < 848,
        "hop 必须小于 VEGAS 的最小块长 848，否则一块折不出两格"
    );
    let smallest_host_block = 848_usize;
    assert!(
        PROBE_MIN_FRAMES <= smallest_host_block,
        "判定门槛必须能被一个 848 帧的宿主块满足"
    );
}
