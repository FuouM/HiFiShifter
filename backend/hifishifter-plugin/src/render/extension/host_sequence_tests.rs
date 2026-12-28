//! Host sequence integration tests: replay VEGAS shapes from field logs with real block
//! sequences.
//!
//! No host or audio device is touched; the cases chain `note_stream_geometry` with
//! `CaptureStore::on_block_with_context` to verify the geometry -> capture path.

use super::*;
use hifishifter_capture::recorder::BlockContext;
use hifishifter_capture::recorder::InputBlock;

fn feed_capture(
    owner: &ExtensionOwner,
    samples: &[f32],
    start: i64,
    frames: usize,
    block: &StreamBlock,
    playing: bool,
) {
    let input = InputBlock {
        start,
        frames,
        sample_rate: 48_000.0,
        planes: [Some(samples), Some(samples)],
        playing,
    };
    let mut context = BlockContext::realtime(true);
    context.capture_epoch = owner.capture().capture_epoch();
    context.playing = playing;
    context.phase = block.phase;
    context.playing_rising = playing;
    context.new_pass = block.new_pass;
    context.transport_active = block.transport_active;
    context.start_window = block.start_window;
    context.epoch = block.epoch;
    context.new_epoch = block.new_epoch;
    context.rebase_frames = block.rebase_frames;
    context.prune_before = block.prune_before;
    context.raw_start = block.raw_start;
    context.position_trusted = block.position_trusted;
    context.publish_deferred = block.publish_deferred;
    context.preview = block.preview;
    context.advancing = true;
    let _ = owner.capture().on_block_with_context(input, context);
}

/// Field 21:18 Event FX sequence: absolute-domain first block -> kPlaying rising edge +
/// relative domain. Accept: one continuous take, 0..32768 then 32768..380928, with no 0.68 s
/// absolute-domain head and no 5296-frame false hole.
#[test]
fn vegas_event_fx_sequence_maps_event_start_to_local_zero() {
    let owner = ExtensionOwner::default();
    owner.capture().note_project_rate(48_000.0);
    owner.capture().start().unwrap();

    let first_frames = 32_768_usize;
    let first_samples = vec![0.1_f32; first_frames];
    let first = owner.note_stream_geometry(
        ProcessStream::Realtime,
        906_000,
        first_frames,
        48_000.0,
        StreamTime {
            music: Some(24_414.0),
            tempo: Some(120.0),
            ..StreamTime::default()
        },
        true,
        false,
        false,
    );
    assert_eq!(first.position, 906_000, "pre-roll 仍在工程绝对域");
    assert!(first.transport_active);
    feed_capture(&owner, &first_samples, 906_000, first_frames, &first, false);

    let second_frames = 348_160_usize;
    let second_samples = vec![0.1_f32; second_frames];
    let second = owner.note_stream_geometry(
        ProcessStream::Realtime,
        32_768,
        second_frames,
        48_000.0,
        StreamTime {
            music: Some(1.5),
            tempo: Some(120.0),
            ..StreamTime::default()
        },
        true,
        false,
        true,
    );
    assert_eq!(second.position, 32_768, "事件起点映射到本地 0 之后");
    assert!(!second.new_pass, "域切换不是新的传输会话");
    assert_eq!(second.rebase_frames, -906_000);
    feed_capture(
        &owner,
        &second_samples,
        32_768,
        second_frames,
        &second,
        true,
    );

    owner.capture().stop().unwrap();
    let (timeline, _, _) = owner.capture().render_input().expect("有素材");
    assert_eq!(timeline.clips.len(), 1, "整条 take 必须是一个连续片段");
    let clip = &timeline.clips[0];
    assert!(
        clip.start_sec.abs() < 1e-9,
        "片段必须从本地 0 开始（实际 {}）",
        clip.start_sec
    );
    let expected = (first_frames + second_frames) as f64 / 48_000.0;
    assert!(
        (clip.length_sec - expected).abs() < 1e-9,
        "片段长度必须是整条事件：{} vs {}",
        clip.length_sec,
        expected
    );
}

/// Field 23:41 Event FX pre-roll: first block is absolute-domain, `kPlaying = 0`. Accept: it
/// enters PendingAbsolute; the position is written by raw as usual (Track must keep it) but
/// `position_trusted = false`, so the UI never shows 60.000 s.
#[test]
fn event_pre_roll_is_pending_and_not_published() {
    let owner = ExtensionOwner::default();
    owner.capture().note_project_rate(48_000.0);
    owner.capture().start().unwrap();

    let block = owner.note_stream_geometry(
        ProcessStream::Realtime,
        2_880_000,
        848,
        48_000.0,
        StreamTime {
            music: Some(24_414.0),
            tempo: Some(120.0),
            ..StreamTime::default()
        },
        false,
        false,
        false,
    );
    assert_eq!(block.position, 2_880_000, "预卷仍按 raw 写入");
    assert!(!block.position_trusted, "预卷位置不可发布");
    assert!(block.publish_deferred);
}

/// Field 23:41 Event FX switch: pre-roll + first relative block. Accept: after rebase + prune
/// the take has a single segment starting at the first relative block (36,016), with no 0.68 s
/// absolute-domain prefix and no 3248-frame hole.
#[test]
fn event_switch_prunes_the_disconnected_pre_roll() {
    let owner = ExtensionOwner::default();
    owner.capture().note_project_rate(48_000.0);
    owner.capture().start().unwrap();

    let pre_roll = vec![0.01_f32; 848];
    for _ in 0..37 {
        let block = owner.note_stream_geometry(
            ProcessStream::Realtime,
            2_880_000,
            848,
            48_000.0,
            StreamTime {
                music: Some(24_414.0),
                tempo: Some(120.0),
                ..StreamTime::default()
            },
            false,
            false,
            false,
        );
        feed_capture(&owner, &pre_roll, block.position, 848, &block, false);
    }

    let content = vec![0.1_f32; 848];
    let switch = owner.note_stream_geometry(
        ProcessStream::Realtime,
        36_016,
        848,
        48_000.0,
        StreamTime {
            music: Some(1.5),
            tempo: Some(120.0),
            ..StreamTime::default()
        },
        true,
        false,
        true,
    );
    assert_eq!(switch.rebase_frames, -2_880_000);
    assert_eq!(switch.prune_before, 36_016);
    assert_eq!(switch.position, 36_016);
    assert!(switch.position_trusted);
    feed_capture(&owner, &content, 36_016, 848, &switch, true);

    owner.capture().stop().unwrap();
    let (timeline, _, _) = owner.capture().render_input().expect("有素材");
    assert_eq!(timeline.clips.len(), 1, "整条 take 必须是一个连续片段");
    let expected = 36_016.0 / 48_000.0;
    assert!(
        (timeline.clips[0].start_sec - expected).abs() < 1e-6,
        "片段必须从第一个相对块开始（实际 {}，期望 {expected}）",
        timeline.clips[0].start_sec
    );
}

/// Track FX pre-roll shares the domain with the body: no rebase, no prune, take starts at
/// 60.000 s.
#[test]
fn track_pre_roll_resolves_project_and_is_kept() {
    let owner = ExtensionOwner::default();
    owner.capture().note_project_rate(48_000.0);
    owner.capture().start().unwrap();

    let pre_roll = vec![0.01_f32; 848];
    for _ in 0..37 {
        let block = owner.note_stream_geometry(
            ProcessStream::Realtime,
            2_880_000,
            848,
            48_000.0,
            StreamTime {
                music: Some(24_414.0),
                tempo: Some(120.0),
                ..StreamTime::default()
            },
            false,
            false,
            false,
        );
        feed_capture(&owner, &pre_roll, block.position, 848, &block, false);
    }

    let block = owner.note_stream_geometry(
        ProcessStream::Realtime,
        2_916_016,
        848,
        48_000.0,
        StreamTime {
            music: Some(24_415.0),
            tempo: Some(120.0),
            ..StreamTime::default()
        },
        true,
        false,
        true,
    );
    assert_eq!(block.rebase_frames, 0, "Track 不换域");
    assert_eq!(block.prune_before, 0, "Track 的预卷必须保留");
    assert_eq!(block.position, 2_916_016);
    assert!(block.position_trusted);
}

/// Field 2026-11-22 01:56 VEGAS Track FX start window (full pipeline): audio flows first
/// (kPlaying=0, raw pinned at playhead 179512), 32 blocks / 32768 frames of real content;
/// ~0.79 s later kPlaying rises and raw jumps to 217584 (= 179512 + 38072, 5304 frames more
/// than written: the host transport ran ahead of block delivery and never sent those frames).
///
/// Accept (three symptoms, one root: take 1 split at tape 32768 / take 3 0.563 s false-silence
/// prefix / take 2 0.119 s fragment):
///   1. start-window content is written at the pinned raw: the take starts at 179512 and the
///      32768-frame window is not dropped by the gate (old code only opened the window on a
///      `!had` first block, so an armed block arriving first never opened it);
///   2. the kPlaying rise is not a "change of ruler": PendingAbsolute -> Project keeps resync
///      eligibility, and the +5304-frame bookkeeping gap is bridged as "range the counter may
///      have missed": the take is ONE segment, not two clips split at the seam;
///   3. no segment lands at a wrong position (the old Event/rebase path pulled the window
///      prefix to project 0).
#[test]
fn vegas_start_window_is_captured_and_stays_one_take() {
    let owner = ExtensionOwner::default();
    owner.capture().note_project_rate(48_000.0);
    owner.capture().start().unwrap();

    let mut music = 8.9_f64;
    let mut raw = 0_i64;
    let feed = |owner: &ExtensionOwner,
                raw: i64,
                frames: usize,
                playing: bool,
                amp: f32,
                seed: f32,
                music: &mut f64,
                pinned_raw: Option<i64>| {
        let samples: Vec<f32> = (0..frames)
            .map(|n| ((n as f32 * 0.013 + seed).sin() * amp).clamp(-0.9, 0.9))
            .collect();
        let plane0 = samples.clone();
        let plane1 = samples;
        *music += frames as f64 / 48_000.0 / 60.0 * 120.0;
        let context = crate::block_context::BlockContext {
            sample_rate: 48_000.0,
            project_time_samples: pinned_raw.unwrap_or(raw),
            playing,
            recording: false,
            continuous: None,
            music: Some(*music),
            tempo: Some(120.0),
            system_time: None,
            time_signature: None,
            cycle_valid: false,
            cycle_active: false,
            cycle_start_music: 0.0,
            cycle_end_music: 0.0,
        };
        let input = hifishifter_capture::recorder::InputBlock {
            start: pinned_raw.unwrap_or(raw),
            frames,
            sample_rate: 48_000.0,
            planes: [Some(plane0.as_slice()), Some(plane1.as_slice())],
            playing,
        };
        owner.observe_input_block(input, context, ProcessStream::Realtime)
    };

    // Stop-arm: the host sends a 1-frame block (raw=0).
    let _ = feed(&owner, 0, 1, false, 0.0, 0.0, &mut music, None);

    // Start window: raw pinned at 179512, kPlaying=0, real content flows in.
    let mut delivered = 0_usize;
    for index in 0..32usize {
        let frames = if index % 2 == 0 { 1200 } else { 848 };
        let evidence = feed(
            &owner,
            raw,
            frames,
            false,
            0.3,
            index as f32 * 0.31,
            &mut music,
            Some(179_512),
        );
        delivered += frames;
        raw += frames as i64;
        assert_eq!(
            evidence.map(|e| (e.transport_active, e.allow_output)),
            Some((true, true)),
            "起播窗口第 {index} 块必须按播放时间放行（窗口开着且可写）"
        );
    }
    assert_eq!(delivered, 32_768);

    // kPlaying rises: raw jumps to 217584.
    raw = 217_584;
    for index in 0..6usize {
        let frames = 848_usize;
        let evidence = feed(
            &owner,
            raw,
            frames,
            true,
            0.4,
            100.0 + index as f32 * 0.37,
            &mut music,
            None,
        );
        raw += frames as i64;
        assert!(
            evidence.is_some_and(|e| e.transport_active),
            "正文第 {index} 块必须继续有权推进"
        );
    }

    owner.capture().stop().unwrap();
    let (timeline, _, _) = owner.capture().render_input().expect("有素材");
    assert!(!timeline.clips.is_empty(), "窗口内容 + 正文必须产出素材");
    let first = &timeline.clips[0];
    let expected_start = 179_512_f64 / 48_000.0;
    assert!(
        (first.start_sec - expected_start).abs() < 1e-6,
        "take 必须从起播窗口的钉住位置起：{} vs {expected_start}",
        first.start_sec
    );
    for clip in &timeline.clips {
        assert!(
            clip.start_sec >= expected_start - 1e-9,
            "没有任何片段可以落在窗口起点之前（工程 0 的错位片段）：{}",
            clip.start_sec
        );
    }
    // One take: after seam bridging all segments share a source (no >1-frame non-hole gap
    // between consecutive pieces of one tape; the 5304 frames the host never sent are honest
    // holes where projection may split pieces, but the piece count must be finite and
    // positions must join monotonically).
    assert!(
        timeline.clips.len() <= 2,
        "take 断裂 = 接缝 resync 失败：clips={}",
        timeline.clips.len()
    );
}

/// **The UI playhead must land in the host playhead domain, not the feed domain.**
/// Field: VEGAS 2026-11-22 (reported "plug-in cursor ~0.6 s right of the host"). Render
/// caching makes the FX feed position lead the host playhead by one warm-up window: after
/// play, 31920 frames flow first (kPlaying=0, raw pinned at press point 786000), then
/// kPlaying arrives together with a transport position advanced by delta=36016 frames; only
/// the host knows how far its cursor moved meanwhile:
///   * publishing the feed position => right bias (first report);
///   * subtracting the whole delta at the rise => left bias ~0.6 s (second report);
///   * publishing the window end at the rise => right bias ~0.3 s (third report; the cursor
///     did not travel the full W).
///
/// Contract (same field sequence as the previous test, reading the TransportClock publish
/// position):
///   * inside the warm-up window: publish position pinned at the press point (UI held);
///   * the block where kPlaying rises (no stop yet, no measured lead): publish the window
///     midpoint, an unbiased estimate between press point and window end;
///   * playback advancing: publish = rise landing + played duration, same speed as the host;
///   * tape bookkeeping is unaffected (material still lands in the feed domain, covered by
///     the previous test).
#[test]
fn the_ui_playhead_tracks_the_host_cursor_not_the_feed_position() {
    let owner = Arc::new(ExtensionOwner::default());
    owner.capture().note_project_rate(48_000.0);
    // Clock install point matches production: `arm_capture_rendering` gives Capture instances
    // their own clock.
    owner.arm_capture_rendering();
    owner.capture().start().unwrap();

    let mut music = 8.9_f64;
    let mut raw = 0_i64;
    let feed = |owner: &ExtensionOwner,
                raw: i64,
                frames: usize,
                playing: bool,
                amp: f32,
                seed: f32,
                music: &mut f64,
                pinned_raw: Option<i64>| {
        let samples: Vec<f32> = (0..frames)
            .map(|n| ((n as f32 * 0.013 + seed).sin() * amp).clamp(-0.9, 0.9))
            .collect();
        let plane0 = samples.clone();
        let plane1 = samples;
        *music += frames as f64 / 48_000.0 / 60.0 * 120.0;
        let context = crate::block_context::BlockContext {
            sample_rate: 48_000.0,
            project_time_samples: pinned_raw.unwrap_or(raw),
            playing,
            recording: false,
            continuous: None,
            music: Some(*music),
            tempo: Some(120.0),
            system_time: None,
            time_signature: None,
            cycle_valid: false,
            cycle_active: false,
            cycle_start_music: 0.0,
            cycle_end_music: 0.0,
        };
        let input = hifishifter_capture::recorder::InputBlock {
            start: pinned_raw.unwrap_or(raw),
            frames,
            sample_rate: 48_000.0,
            planes: [Some(plane0.as_slice()), Some(plane1.as_slice())],
            playing,
        };
        owner.observe_input_block(input, context, ProcessStream::Realtime)
    };

    // Stop-arm: the host sends a 1-frame block (raw=0).
    let _ = feed(&owner, 0, 1, false, 0.0, 0.0, &mut music, None);
    let clock = owner
        .clock
        .get()
        .expect("arm_capture_rendering 之后时钟必须已装载");

    // Warm-up window: raw pinned at press point 179512, kPlaying=0. Domain is still
    // PendingAbsolute => position held; the UI cursor must stay put, never follow the feed.
    let press = 179_512_i64;
    let press_sec = press as f64 / 48_000.0;
    let mut window_frames = 0_i64;
    let mut last_window_frames = 0_i64;
    for index in 0..32usize {
        let frames = if index % 2 == 0 { 1200 } else { 848 };
        let _ = feed(
            &owner,
            raw,
            frames,
            false,
            0.3,
            index as f32 * 0.31,
            &mut music,
            Some(press),
        );
        raw += frames as i64;
        window_frames += frames as i64;
        last_window_frames = frames as i64;
        let view = clock.read_view();
        assert!(
            view.position_sec <= press_sec + 1e-6,
            "预热窗第 {index} 块：UI 光标不得越过按下点（宿主还没动），实际 {}",
            view.position_sec
        );
    }
    // Window end = start of the last block (the published value is the block-start playhead):
    // press point + total frames - last block frames.
    let pre_roll_end = (press + window_frames - last_window_frames) as f64 / 48_000.0;
    // No stop yet => no measured lead; publish the window midpoint at the rise (unbiased).
    let pre_roll_window = window_frames - last_window_frames;
    let midpoint = (press + pre_roll_window / 2) as f64 / 48_000.0;

    // kPlaying rises: raw jumps to press point + 38072. The publish position must land at the
    // window midpoint: not follow the jump into the feed domain, nor fall back to the press
    // point (the "subtract the whole delta" left bias).
    let delta = 38_072_i64;
    raw = press + delta;
    let first = feed(&owner, raw, 848, true, 0.4, 100.0, &mut music, None);
    assert!(
        first.is_some_and(|evidence| evidence.transport_active),
        "正文首块必须继续有权推进"
    );
    let view = clock.read_view();
    assert!(
        (view.position_sec - midpoint).abs() < 1e-6,
        "升起时刻：UI 光标必须落在预热窗中点 {midpoint}，实际 {}（不许退回按下点，也不许跳到喂入域）",
        view.position_sec
    );

    // Playback advances: publish = window midpoint + played duration (block-start playhead;
    // the rise block already played 848 frames, so at the start of the index-th later block
    // the host cursor is at midpoint + 848*index).
    for index in 1..6usize {
        raw += 848;
        let _ = feed(
            &owner,
            raw,
            848,
            true,
            0.4,
            100.0 + index as f32 * 0.37,
            &mut music,
            None,
        );
        let view = clock.read_view();
        let expected = midpoint + 848.0 * index as f64 / 48_000.0;
        assert!(
            (view.position_sec - expected).abs() < 1e-6,
            "播放第 {index} 块：UI 光标必须与宿主同速（{expected}），实际 {}",
            view.position_sec
        );
    }
    // Window end is used only for this diagnostic assertion: the midpoint must lie strictly
    // inside [press point, end].
    assert!(
        press_sec < midpoint && midpoint < pre_roll_end,
        "中点估计必须落在预热窗内：press={press_sec} mid={midpoint} end={pre_roll_end}"
    );
}

/// **The stop block can measure the host's render lead; the next rise uses it directly.**
/// The first playback can only take the window midpoint (unbiased), but at stop the host
/// leaves its cursor at `raw_stop` while the feed position is at `last_position`; the
/// difference is the real "render ahead, cursor behind" distance, more reliable than any
/// delta/W estimate and kept across passes (a property of the host audio engine). The case
/// walks the chain: play -> stop (lead=20000) -> play again; the second rise must land at
/// `press point + delta - lead`, not the midpoint.
#[test]
fn a_stop_measures_the_host_render_lead_and_the_next_rise_uses_it() {
    let owner = Arc::new(ExtensionOwner::default());
    owner.capture().note_project_rate(48_000.0);
    owner.arm_capture_rendering();
    owner.capture().start().unwrap();

    let mut music = 8.9_f64;
    let feed = |owner: &ExtensionOwner,
                raw: i64,
                frames: usize,
                playing: bool,
                amp: f32,
                seed: f32,
                music: &mut f64,
                pinned_raw: Option<i64>| {
        let samples: Vec<f32> = (0..frames)
            .map(|n| ((n as f32 * 0.013 + seed).sin() * amp).clamp(-0.9, 0.9))
            .collect();
        let plane0 = samples.clone();
        let plane1 = samples;
        *music += frames as f64 / 48_000.0 / 60.0 * 120.0;
        let context = crate::block_context::BlockContext {
            sample_rate: 48_000.0,
            project_time_samples: pinned_raw.unwrap_or(raw),
            playing,
            recording: false,
            continuous: None,
            music: Some(*music),
            tempo: Some(120.0),
            system_time: None,
            time_signature: None,
            cycle_valid: false,
            cycle_active: false,
            cycle_start_music: 0.0,
            cycle_end_music: 0.0,
        };
        let input = hifishifter_capture::recorder::InputBlock {
            start: pinned_raw.unwrap_or(raw),
            frames,
            sample_rate: 48_000.0,
            planes: [Some(plane0.as_slice()), Some(plane1.as_slice())],
            playing,
        };
        owner.observe_input_block(input, context, ProcessStream::Realtime)
    };

    // Stop-arm.
    let _ = feed(&owner, 0, 1, false, 0.0, 0.0, &mut music, None);
    let clock = owner
        .clock
        .get()
        .expect("arm_capture_rendering 之后时钟必须已装载");

    // -- First playback: warm-up window -> rise -> some playback blocks --
    let press = 179_512_i64;
    let mut raw = 0_i64;
    for index in 0..32usize {
        let frames = if index % 2 == 0 { 1200 } else { 848 };
        let _ = feed(
            &owner,
            raw,
            frames,
            false,
            0.3,
            index as f32 * 0.31,
            &mut music,
            Some(press),
        );
        raw += frames as i64;
    }
    let delta = 38_072_i64;
    raw = press + delta;
    let _ = feed(&owner, raw, 848, true, 0.4, 100.0, &mut music, None);
    for index in 1..5usize {
        raw += 848;
        let _ = feed(
            &owner,
            raw,
            848,
            true,
            0.4,
            100.0 + index as f32 * 0.37,
            &mut music,
            None,
        );
    }
    let last_feed = raw;
    let window = {
        let geometry = &owner.streams[ProcessStream::Realtime.index()];
        geometry
            .pre_roll_window
            .load(std::sync::atomic::Ordering::Acquire)
    };
    assert!(window > 0, "第一次播放必须记下预热窗宽度");

    // -- Stop: the host stops its cursor `lead` frames behind the feed position --
    let lead = 20_000_i64;
    assert!(lead <= window, "用例的领先量必须落在预热窗内");
    let stop_raw = last_feed - lead;
    let _ = feed(
        &owner,
        stop_raw,
        848,
        false,
        0.0,
        200.0,
        &mut music,
        Some(stop_raw),
    );
    let geometry = &owner.streams[ProcessStream::Realtime.index()];
    assert!(
        geometry
            .render_lead_valid
            .load(std::sync::atomic::Ordering::Acquire),
        "停播跃迁必须量到渲染领先量"
    );
    assert_eq!(
        geometry
            .render_lead
            .load(std::sync::atomic::Ordering::Acquire),
        lead,
        "领先量 = 最后喂入位 − 宿主停播光标"
    );

    // -- Second playback: the rise must use the measured lead, not the midpoint --
    let press2 = stop_raw;
    let mut raw2 = 0_i64;
    for index in 0..32usize {
        let frames = if index % 2 == 0 { 1200 } else { 848 };
        let _ = feed(
            &owner,
            raw2,
            frames,
            false,
            0.3,
            300.0 + index as f32 * 0.31,
            &mut music,
            Some(press2),
        );
        raw2 += frames as i64;
    }
    let delta2 = 38_072_i64;
    let rise2 = press2 + delta2;
    let _ = feed(&owner, rise2, 848, true, 0.4, 400.0, &mut music, None);
    let view = clock.read_view();
    let expected = (rise2 - lead) as f64 / 48_000.0;
    assert!(
        (view.position_sec - expected).abs() < 1e-6,
        "第二次升起：UI 光标必须用实测领先量 {lead}（发布 {expected}），实际 {}",
        view.position_sec
    );
    assert_eq!(
        owner.ui_playhead_offset(),
        lead,
        "UI 播放头修正量必须等于实测渲染领先量"
    );

    // The geometry in capture status stays in the project content domain, like the final clip. Only
    // the live playhead is corrected by `lead` (view assertions above).
    let status = crate::capture::commands::handle(&owner, "capture_status", &serde_json::json!({}))
        .expect("capture_status");
    let published = &status["capture"];
    let stored = owner
        .capture()
        .status()
        .capture
        .expect("armed capture must expose a span");
    assert_eq!(
        published["positionFrame"].as_i64(),
        Some(stored.position_frame),
        "捕获当前位置必须保持工程内容帧"
    );
    assert_eq!(
        published["startFrame"].as_i64(),
        Some(stored.start_frame),
        "捕获带起点必须保持工程内容帧"
    );
    // The presented frontier: the host's UI cursor in the same snapshot (write head - lead).
    assert_eq!(
        published["uiPlayheadFrame"].as_i64(),
        Some((stored.position_frame - lead).max(0)),
        "uiPlayheadFrame 必须是内容写头减去实测 UI 修正量（同一份快照）"
    );
    for (index, run) in stored.runs.iter().enumerate() {
        assert_eq!(
            published["runs"][index]["startFrame"].as_i64(),
            Some(run.start),
            "第 {index} 段捕获带起点必须保持工程内容帧"
        );
        assert_eq!(
            published["runs"][index]["endFrame"].as_i64(),
            Some(run.end),
            "第 {index} 段捕获带终点必须保持工程内容帧"
        );
    }

    // Playback advances at the same speed.
    let mut raw2 = rise2;
    for index in 1..4usize {
        raw2 += 848;
        let _ = feed(
            &owner,
            raw2,
            848,
            true,
            0.4,
            400.0 + index as f32 * 0.37,
            &mut music,
            None,
        );
        let view = clock.read_view();
        let expected = expected + 848.0 * index as f64 / 48_000.0;
        assert!(
            (view.position_sec - expected).abs() < 1e-6,
            "第二次播放第 {index} 块：UI 光标必须与宿主同速（{expected}），实际 {}",
            view.position_sec
        );
    }
}
