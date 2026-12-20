use super::*;

const RATE: i64 = 48_000;
const ORIGIN: i64 = 720_000;
const BLOCK: usize = 960;

/// 一份可控的"素材"：包络与样本都由这里给出，不碰任何宿主。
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

/// 确定性的伪随机噪声（xorshift64）：**非周期**，所以"位置"是唯一的。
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

/// 1 kHz 正弦（`48 kHz` 下周期 48 帧）—— 包络每 3 格重复一次。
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

/// **不变量：锚点就是音频实际所在的位置。**
///
/// 【现场原形】VEGAS `Render As`：渲染范围 `[15.000, 46.681]`，光标停在
/// `39.396 s`（= 1 891 012）。宿主在首块报 `projectTimeSamples = 1 891 012`，
/// 而喂进来的内容是**片段起点**（工程 720 000）。位置规则给出 `project_zero = 1 891 012`，
/// 整条渲染右移 24.396 s；内容判定给出 720 000。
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

/// **不变量：预览从播放头起播时，内容判定与位置规则给出同一个数。**
///
/// 【为什么这条必须留】它是"新判据不改变旧行为"的那一半：§1.4 的预览现场
/// （`raw=720000 tape=23728 project=743728`）无法区分"按播放头锚"与"按片段起点锚"，
/// 因为三者同值。内容判定必须让这一条**逐帧不变**。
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

/// **不变量：静音头不消耗这次机会，第一个有信号的块才定稿。**
///
/// 【现场原形】渲染范围从片段**之前**开始：前 5 块全零。静音块在任何锚点下输出都是
/// 静音，所以它不能把"这次机会"用掉 —— 否则整条渲染会退回位置规则（也就是今天
/// 那个错的答案）。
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

/// **不变量：周期性素材不许猜，必须带原因退回位置规则。**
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

/// **不变量：洞里的内容永远不算"对上了"。**
///
/// 【为什么】洞是"没有素材"的地方，而"没有素材"绝不能被当成"内容是静音" ——
/// 那会让探测在洞里给出一个自洽但错误的偏移。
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

/// **不变量：太短的块不判。**
#[test]
fn a_short_block_is_not_judged() {
    let tape = tape(noise(4 * RATE as usize, 19), Vec::new());
    let block = block_of(&tape, 0, 128);
    let verdict = run(tape, &block, 0, &[ORIGIN]);
    assert_eq!(verdict.outcome, ProbeOutcome::Undecided(ProbeReason::Short));
    assert_eq!(verdict.reason().map(ProbeReason::as_str), Some("short"));
}

/// **这条钉住第七轮那个常量错误：hop 必须小于一个宿主块。**
///
/// 【为什么它值得一条用例】第七轮把 `hop` 写成 1024、把 `PROBE_MIN_FRAMES` 写成
/// 4096，而 VEGAS 的块长是 848/960/1200 —— 两个常量各自与现场矛盾，于是"照着方案
/// 写出来的探测一次都不会运行"。这两个数必须被断言钉住，而不是靠读代码发现。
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
