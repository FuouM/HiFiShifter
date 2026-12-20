use super::*;

/// End to end: real stereo WAV -> decode -> window -> resample -> channel conditioning -> mix.
/// Locks "switching the Take channel mode must change the export render", the regression
/// guard for the reported "waveform changes but render does not" symptom.
#[test]
fn mixdown_honors_take_channel_mode() {
    use crate::state::{Clip, TimelineState};

    // -- 1. Write a stereo WAV: L ~ 0.5 constant, R ~ -0.25 constant (channels distinguishable).
    let dir = std::env::temp_dir().join(format!("hfs_mix_mode_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav_path = dir.join("stereo.wav");
    {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 44100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&wav_path, spec).unwrap();
        for _ in 0..44100 {
            writer.write_sample(16384).unwrap(); // ≈ 0.5
            writer.write_sample(-8192).unwrap(); // ≈ -0.25
        }
        writer.finalize().unwrap();
    }
    let source_path = wav_path.to_string_lossy().to_string();

    // -- 2. Build a TimelineState: default track + one clip, gain=1, no fade.
    let build_timeline = |channel_mode: i32| {
        let mut tl = TimelineState::default();
        let track_id = tl.tracks[0].id.clone();
        let clip = Clip {
            loop_period_sec: None,
            id: format!("clip_mode_{}", channel_mode),
            group_id: None,
            track_id,
            name: "stereo".to_string(),
            start_sec: 0.0,
            length_sec: 0.5,
            color: "#000000".to_string(),
            takes: vec![],
            active_take_id: None,
            clip_playback_rate: 1.0,
            source_path: Some(source_path.clone()),
            source_path_relative: None,
            duration_sec: Some(1.0),
            duration_frames: Some(44100),
            source_sample_rate: Some(44100),
            source_channels: Some(2),
            source_file_mtime: None,
            source_file_size: None,
            source_file_fingerprint: None,
            content_id: None,
            content_identity: None,
            waveform_preview: None,
            pitch_range: None,
            gain: 1.0,
            clip_gain: 1.0,
            muted: false,
            source_start_sec: 0.0,
            source_end_sec: 1.0,
            playback_rate: 1.0,
            reversed: false,
            channel_mode,
            loop_enabled: false,
            snap_offset_sec: 0.0,
            fade_in_sec: 0.0,
            fade_out_sec: 0.0,
            fade_in_shape: 0.0,
            fade_out_shape: 0.0,
            fade_in_dir: 0.0,
            fade_out_dir: 0.0,
            fade_in_s: 0.0,
            fade_out_s: 0.0,
            fade_in_curve: String::new(),
            fade_out_curve: String::new(),
            auto_fade_in_sec: 0.0,
            auto_fade_out_sec: 0.0,
            extra_curves: None,
            extra_params: None,
            formant_morph: None,
            midi_note_data: None,
            midi_fill_gaps: false,
            midi_take: None,
        };
        tl.clips.push(clip);
        tl.normalize_clip_takes();
        tl
    };

    let render = |tl: &TimelineState| {
        let (_rate, _ch, _dur, mix) = render_mixdown_interleaved(
            tl,
            MixdownOptions {
                sample_rate: 44100,
                start_sec: 0.0,
                end_sec: Some(0.5),
                stretch: crate::time_stretch::StretchAlgorithm::LinearResample,
                apply_pitch_edit: false,
                output: crate::encode::OutputSpec::wav_32f(),
                quality_preset: QualityPreset::Realtime,
                cancel_flag: None,
                progress: None,
                cache_stats: None,
                gain_scope: crate::gain::GainScope::AppOwned,
            },
        )
        .unwrap();
        // Take a mid frame to avoid any edge fade.
        let mid = (mix.len() / 2) & !1;
        (mix[mid], mix[mid + 1])
    };

    let (n_l, n_r) = render(&build_timeline(0));
    assert!(
        (n_l - 0.5).abs() < 0.02 && (n_r - (-0.25)).abs() < 0.02,
        "Normal 应输出原始 L/R，得到 ({n_l}, {n_r})"
    );

    let (s_l, s_r) = render(&build_timeline(1));
    assert!(
        (s_l - (-0.25)).abs() < 0.02 && (s_r - 0.5).abs() < 0.02,
        "Swap 应交换 L/R，得到 ({s_l}, {s_r})"
    );

    let (ml, mr) = render(&build_timeline(3));
    assert!(
        (ml - 0.5).abs() < 0.02 && (mr - 0.5).abs() < 0.02,
        "MonoLeft 应双声道输出左声道，得到 ({ml}, {mr})"
    );

    let (mml, mmr) = render(&build_timeline(2));
    assert!(
        (mml - 0.125).abs() < 0.02 && (mmr - 0.125).abs() < 0.02,
        "MonoMix 应双声道输出 (L+R)/2=0.125，得到 ({mml}, {mmr})"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// QualityPreset inertness contract: `MixdownOptions::quality_preset` is currently a
/// "written but ignored" placeholder (see the `QualityPreset` docs: defining two tiers and an
/// A/B check on real material must come first). This test pins "ignored": both presets must
/// render byte-identical output. When the field gets consumed, do the documented A/B check
/// first, then rewrite this test deliberately.
#[test]
fn quality_preset_is_currently_inert() {
    use crate::state::{Clip, TimelineState};

    let dir = std::env::temp_dir().join(format!("hfs_mix_qpreset_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav_path = dir.join("stereo.wav");
    {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 44100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&wav_path, spec).unwrap();
        for i in 0..44100 {
            let v = ((i as f32) * 0.01).sin();
            writer.write_sample((v * 16384.0) as i32).unwrap();
            writer.write_sample((v * -8192.0) as i32).unwrap();
        }
        writer.finalize().unwrap();
    }
    let source_path = wav_path.to_string_lossy().to_string();

    let build_timeline = || {
        let mut tl = TimelineState::default();
        let track = tl.tracks[0].id.clone();
        let clip = Clip {
            loop_period_sec: None,
            id: "clip_qpreset".to_string(),
            group_id: None,
            track_id: track,
            name: "V".to_string(),
            start_sec: 0.0,
            length_sec: 0.5,
            color: "#000000".to_string(),
            takes: vec![],
            active_take_id: None,
            clip_playback_rate: 1.0,
            source_path: Some(source_path.clone()),
            source_path_relative: None,
            duration_sec: Some(1.0),
            duration_frames: Some(44100),
            source_sample_rate: Some(44100),
            source_channels: Some(2),
            source_file_mtime: None,
            source_file_size: None,
            source_file_fingerprint: None,
            content_id: None,
            content_identity: None,
            waveform_preview: None,
            pitch_range: None,
            gain: 1.0,
            clip_gain: 1.0,
            muted: false,
            source_start_sec: 0.0,
            source_end_sec: 1.0,
            playback_rate: 1.0,
            reversed: false,
            channel_mode: 0,
            loop_enabled: false,
            snap_offset_sec: 0.0,
            fade_in_sec: 0.0,
            fade_out_sec: 0.0,
            fade_in_shape: 0.0,
            fade_out_shape: 0.0,
            fade_in_dir: 0.0,
            fade_out_dir: 0.0,
            fade_in_s: 0.0,
            fade_out_s: 0.0,
            fade_in_curve: String::new(),
            fade_out_curve: String::new(),
            auto_fade_in_sec: 0.0,
            auto_fade_out_sec: 0.0,
            extra_curves: None,
            extra_params: None,
            formant_morph: None,
            midi_note_data: None,
            midi_fill_gaps: false,
            midi_take: None,
        };
        tl.clips.push(clip);
        tl.normalize_clip_takes();
        tl
    };

    let render = |preset: QualityPreset| {
        let (_rate, _ch, _dur, mix) = render_mixdown_interleaved(
            &build_timeline(),
            MixdownOptions {
                sample_rate: 44100,
                start_sec: 0.0,
                end_sec: Some(0.5),
                stretch: crate::time_stretch::StretchAlgorithm::LinearResample,
                apply_pitch_edit: false,
                output: crate::encode::OutputSpec::wav_32f(),
                quality_preset: preset,
                cancel_flag: None,
                progress: None,
                cache_stats: None,
                gain_scope: crate::gain::GainScope::AppOwned,
            },
        )
        .unwrap();
        mix
    };

    let realtime = render(QualityPreset::Realtime);
    let export = render(QualityPreset::Export);
    assert_eq!(
        realtime.len(),
        export.len(),
        "两档预设的输出长度必须一致（该字段当前为占位）"
    );
    assert!(
            realtime == export,
            "QualityPreset 当前必须是'写入但忽略'：两档渲染输出出现差异说明有人开始消费该字段 —— 先完成 QualityPreset 文档要求的 A/B 验证，再有意更新本测试"
        );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Export progress: the mix-phase progress must start at 0, never decrease, end at 1.0 and,
/// with several clips, advance weighted by clip (not jump to 1 in one step). Guards the
/// monotonicity and two-level formula of `MixdownProgress`.
#[test]
fn interleaved_reports_monotonic_clip_weighted_progress() {
    use crate::state::{Clip, TimelineState};
    use std::sync::Mutex;

    let dir = std::env::temp_dir().join(format!("hfs_mix_progress_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav_path = dir.join("tone.wav");
    {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 44100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&wav_path, spec).unwrap();
        for i in 0..44100 {
            let v = ((i as f32) * 0.01).sin();
            writer.write_sample((v * 16384.0) as i32).unwrap();
            writer.write_sample((v * 16384.0) as i32).unwrap();
        }
        writer.finalize().unwrap();
    }
    let source_path = wav_path.to_string_lossy().to_string();

    let mut tl = TimelineState::default();
    let track = tl.tracks[0].id.clone();
    for (index, start) in [0.0f64, 0.5].into_iter().enumerate() {
        let clip = Clip {
            loop_period_sec: None,
            id: format!("clip_progress_{index}"),
            group_id: None,
            track_id: track.clone(),
            name: "V".to_string(),
            start_sec: start,
            length_sec: 0.5,
            color: "#000000".to_string(),
            takes: vec![],
            active_take_id: None,
            clip_playback_rate: 1.0,
            source_path: Some(source_path.clone()),
            source_path_relative: None,
            duration_sec: Some(1.0),
            duration_frames: Some(44100),
            source_sample_rate: Some(44100),
            source_channels: Some(2),
            source_file_mtime: None,
            source_file_size: None,
            source_file_fingerprint: None,
            content_id: None,
            content_identity: None,
            waveform_preview: None,
            pitch_range: None,
            gain: 1.0,
            clip_gain: 1.0,
            muted: false,
            source_start_sec: 0.0,
            source_end_sec: 1.0,
            playback_rate: 1.0,
            reversed: false,
            channel_mode: 0,
            loop_enabled: false,
            snap_offset_sec: 0.0,
            fade_in_sec: 0.0,
            fade_out_sec: 0.0,
            fade_in_shape: 0.0,
            fade_out_shape: 0.0,
            fade_in_dir: 0.0,
            fade_out_dir: 0.0,
            fade_in_s: 0.0,
            fade_out_s: 0.0,
            fade_in_curve: String::new(),
            fade_out_curve: String::new(),
            auto_fade_in_sec: 0.0,
            auto_fade_out_sec: 0.0,
            extra_curves: None,
            extra_params: None,
            formant_morph: None,
            midi_note_data: None,
            midi_fill_gaps: false,
            midi_take: None,
        };
        tl.clips.push(clip);
    }
    tl.normalize_clip_takes();

    let recorded: Arc<Mutex<Vec<f64>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&recorded);
    let (_rate, _ch, _dur, _mix) = render_mixdown_interleaved(
        &tl,
        MixdownOptions {
            sample_rate: 44100,
            start_sec: 0.0,
            end_sec: Some(1.0),
            stretch: crate::time_stretch::StretchAlgorithm::LinearResample,
            apply_pitch_edit: false,
            output: crate::encode::OutputSpec::wav_32f(),
            quality_preset: QualityPreset::Export,
            cancel_flag: None,
            progress: Some(ProgressCallback::new(move |value: f64| {
                sink.lock().unwrap().push(value);
            })),
            cache_stats: None,
            gain_scope: crate::gain::GainScope::AppOwned,
        },
    )
    .unwrap();

    let values = recorded.lock().unwrap().clone();
    assert!(!values.is_empty(), "必须至少上报一次进度");
    assert_eq!(values[0], 0.0, "首次上报应为 0.0");
    assert_eq!(*values.last().unwrap(), 1.0, "结束时必须到 1.0");
    assert!(
        values.windows(2).all(|w| w[1] >= w[0]),
        "进度必须单调不减，实际: {values:?}"
    );
    assert!(
        values.iter().any(|v| (*v - 0.5).abs() < 1e-9),
        "两个 clip 之间应上报 0.5（clip 加权），实际: {values:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
