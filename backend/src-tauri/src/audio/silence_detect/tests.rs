use super::*;

/// 写一段 16-bit 单声道 WAV：`amplitude_at(f) >= 0` 给出逐帧幅度（负值即终止）。
fn write_test_wav(
    dir: &Path,
    name: &str,
    sample_rate: u32,
    frames: usize,
    mut gen: impl FnMut(usize) -> f32,
) -> String {
    use hound::{SampleFormat, WavSpec};
    let path = dir.join(name);
    let spec = WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..frames {
        let v = gen(i).clamp(-1.0, 1.0);
        writer.write_sample((v * 32767.0) as i16).unwrap();
    }
    writer.finalize().unwrap();
    path.to_string_lossy().to_string()
}

/// 音型素材：tone(0..1s) + 静音(1..2s) + tone(2..3s)，44.1kHz 单声道。
fn write_tone_gap_wav(dir: &Path, name: &str) -> String {
    let sr = 44100.0f64;
    write_test_wav(dir, name, 44100, (3.0 * sr) as usize, move |i| {
        let t = i as f64 / sr;
        if t < 1.0 || (2.0..3.0).contains(&t) {
            0.5 * (2.0 * std::f64::consts::PI * 440.0 * t) as f32
        } else {
            0.0
        }
    })
}

fn opts() -> SilenceDetectOptions {
    SilenceDetectOptions {
        use_peak: false,
        use_note_blocks: false,
        threshold_db: -50.0,
        adaptive: false,
        min_silence_ms: 100.0,
        min_sound_ms: 0.0,
        padding_ms: 0.0,
    }
}

#[test]
fn detects_silence_between_tones() {
    let dir = std::env::temp_dir();
    let path = write_tone_gap_wav(&dir, "hsd_tone_gap.wav");
    let regions =
        analyze_take_silence(&path, 0.0, 3.0, 1.0, false, false, 0.0, 3.0, &opts()).unwrap();
    assert_eq!(regions.len(), 1, "regions: {regions:?}");
    let (s, e) = regions[0];
    assert!((s - 1.0).abs() < 0.05, "start {s}");
    assert!((e - 2.0).abs() < 0.05, "end {e}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn min_silence_filters_short_gaps() {
    let dir = std::env::temp_dir();
    let sr = 44100.0f64;
    // 30ms 的短气口（低于 100ms 最短静音）不应被切除。
    let path = write_test_wav(&dir, "hsd_short_gap.wav", 44100, (3.0 * sr) as usize, |i| {
        let t = i as f64 / sr;
        if (0.0..1.0).contains(&t) || t >= 1.03 {
            0.5 * (2.0 * std::f64::consts::PI * 440.0 * t) as f32
        } else {
            0.0
        }
    });
    let regions =
        analyze_take_silence(&path, 0.0, 3.0, 1.0, false, false, 0.0, 3.0, &opts()).unwrap();
    assert!(regions.is_empty(), "regions: {regions:?}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn padding_shrinks_regions() {
    let dir = std::env::temp_dir();
    let path = write_tone_gap_wav(&dir, "hsd_padding.wav");
    let mut o = opts();
    o.padding_ms = 50.0;
    let regions = analyze_take_silence(&path, 0.0, 3.0, 1.0, false, false, 0.0, 3.0, &o).unwrap();
    assert_eq!(regions.len(), 1);
    let (s, e) = regions[0];
    // padding 保留在静音内侧：起点后移、终点前移约 50ms。
    assert!(s > 1.0 && (s - 1.0) <= 0.1, "start {s}");
    assert!(e < 2.0 && (2.0 - e) <= 0.1, "end {e}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn clip_offset_maps_regions_to_timeline_time() {
    let dir = std::env::temp_dir();
    let path = write_tone_gap_wav(&dir, "hsd_offset.wav");
    // 源窗口 [0.5, 2.5]（rate=1）：clip 从时间线 10s 开始、长 2s；
    // 源 [1.0, 2.0] 的静音映射到时间线 [10.5, 11.5]。
    let regions =
        analyze_take_silence(&path, 0.5, 2.5, 1.0, false, false, 10.0, 2.0, &opts()).unwrap();
    assert_eq!(regions.len(), 1, "regions: {regions:?}");
    let (s, e) = regions[0];
    assert!((s - 10.5).abs() < 0.05, "start {s}");
    assert!((e - 11.5).abs() < 0.05, "end {e}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn playback_rate_stretches_silence() {
    let dir = std::env::temp_dir();
    let path = write_tone_gap_wav(&dir, "hsd_rate.wav");
    // rate = 0.5：源 1s 静音在时间线上占 2s（clip 长度 = 3/0.5 = 6s）。
    let regions =
        analyze_take_silence(&path, 0.0, 3.0, 0.5, false, false, 0.0, 6.0, &opts()).unwrap();
    assert_eq!(regions.len(), 1, "regions: {regions:?}");
    let (s, e) = regions[0];
    assert!((s - 2.0).abs() < 0.1, "start {s}");
    assert!((e - 4.0).abs() < 0.1, "end {e}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn reversed_take_maps_via_anchor_window() {
    let dir = std::env::temp_dir();
    let path = write_tone_gap_wav(&dir, "hsd_reversed.wav");
    // 倒放窗口 [0,3]：时间线 t 播放源 3−t；源静音 [1,2] → 时间线 [1,2]。
    let regions =
        analyze_take_silence(&path, 0.0, 3.0, 1.0, true, false, 0.0, 3.0, &opts()).unwrap();
    assert_eq!(regions.len(), 1, "regions: {regions:?}");
    let (s, e) = regions[0];
    assert!((s - 1.0).abs() < 0.05, "start {s}");
    assert!((e - 2.0).abs() < 0.05, "end {e}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn fully_silent_clip_returns_single_region() {
    let dir = std::env::temp_dir();
    let sr = 44100.0f64;
    let path = write_test_wav(&dir, "hsd_silent.wav", 44100, (2.0 * sr) as usize, |_| {
        0.0f32
    });
    let regions =
        analyze_take_silence(&path, 0.0, 2.0, 1.0, false, false, 0.0, 2.0, &opts()).unwrap();
    assert_eq!(regions.len(), 1, "regions: {regions:?}");
    let (s, e) = regions[0];
    assert!(s <= 0.05 && e >= 1.95, "({s}, {e})");
    let _ = std::fs::remove_file(&path);
}
#[test]
fn note_blocks_produce_silence_without_decoding_audio() {
    let mut timeline: crate::state::TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"root","name":"Root","order":0}],
        "clips":[],"bpm":120,"project_sec":4
    }))
    .unwrap();
    let clip_id = timeline.add_clip(
        Some("root".into()),
        Some("clip".into()),
        Some(0.0),
        Some(3.0),
        None,
    );
    let clip = timeline
        .clips
        .iter_mut()
        .find(|clip| clip.id == clip_id)
        .unwrap();
    let take = clip.takes.first_mut().unwrap();
    take.syllable_analysis = Some(hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis {
        algorithm: "test".into(),
        algorithm_version: 1,
        source_digest: "d".into(),
        analyzed_window_sec: [0.0, 0.0],
        source_spans_sec: vec![
            hifishifter_kernel::pitch_analysis::SyllableSpan {
                start_sec: 0.0,
                end_sec: 1.0,
                midi_note: None,
                event_id: Some(hifishifter_kernel::pitch_analysis::source_event_id(
                    0.0, 1.0,
                )),
            },
            hifishifter_kernel::pitch_analysis::SyllableSpan {
                start_sec: 2.0,
                end_sec: 3.0,
                midi_note: None,
                event_id: Some(hifishifter_kernel::pitch_analysis::source_event_id(
                    2.0, 3.0,
                )),
            },
        ],
    });
    let take = take.clone();
    let options = SilenceDetectOptions {
        use_note_blocks: true,
        min_silence_ms: 0.0,
        padding_ms: 0.0,
        ..SilenceDetectOptions::default()
    };
    let regions = analyze_note_block_silence(clip, &take, &options).unwrap();
    assert_eq!(regions.len(), 1);
    assert!((regions[0].0 - 1.0).abs() < 1e-6);
    assert!((regions[0].1 - 2.0).abs() < 1e-6);

    let mut take_without_analysis = take.clone();
    take_without_analysis.syllable_analysis = None;
    assert_eq!(
        analyze_note_block_silence(clip, &take_without_analysis, &options).unwrap_err(),
        "note_blocks_not_ready"
    );
}
