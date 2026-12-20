use super::*;
use crate::encode::{
    ChannelMode, DitherMode, FlacBitDepth, Mp3BitrateMode, Mp3Tags, OutputFormat, OutputSpec,
    WavBitDepth,
};
use crate::state::TimelineState;
use std::path::PathBuf;

const RATE: u32 = 44_100;
const SRC_SEC: f64 = 0.5;

/// Generates a 440 Hz mono sine source WAV and returns its path.
fn tone_source_wav(dir: &std::path::Path, sample_rate: u32, sec: f64) -> PathBuf {
    let path = dir.join(format!("tone_{sample_rate}_{sec:.3}s.wav"));
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    let frames = (sec * sample_rate as f64).round() as usize;
    for i in 0..frames {
        let t = i as f64 / sample_rate as f64;
        let v = (2.0 * std::f64::consts::PI * 440.0 * t).sin() * 0.6;
        w.write_sample((v * i16::MAX as f64).round() as i16)
            .unwrap();
    }
    w.finalize().unwrap();
    path
}

/// Single-clip timeline: plays the whole source file from 0 to `clip_len`.
fn clip_timeline(source: &std::path::Path, clip_len: f64) -> TimelineState {
    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    let clip_id = tl.add_clip(
        Some(track_id),
        Some("T".into()),
        Some(0.0),
        Some(clip_len),
        None,
    );
    {
        let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
        c.source_path = Some(source.to_string_lossy().to_string());
        c.source_start_sec = 0.0;
        c.source_end_sec = SRC_SEC;
        c.duration_sec = Some(SRC_SEC);
        c.playback_rate = 1.0;
        c.loop_enabled = false;
    }
    tl.project_sec = clip_len;
    tl
}

fn opts(spec: OutputSpec) -> MixdownOptions {
    MixdownOptions {
        sample_rate: RATE,
        start_sec: 0.0,
        end_sec: None,
        stretch: StretchAlgorithm::LinearResample,
        apply_pitch_edit: false,
        output: spec,
        quality_preset: QualityPreset::Export,
        cancel_flag: None,
        progress: None,
        cache_stats: None,
        gain_scope: crate::gain::GainScope::AppOwned,
    }
}

fn tmp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join("hifishifter_encode_tests")
        .join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn base_spec(format: OutputFormat) -> OutputSpec {
    let mut spec = OutputSpec::default();
    spec.format = format;
    spec
}

#[test]
fn render_to_wav_16_and_32f_roundtrip() {
    let dir = tmp_dir("wav");
    let source = tone_source_wav(&dir, RATE, SRC_SEC);
    let tl = clip_timeline(&source, SRC_SEC);

    let mut spec16 = base_spec(OutputFormat::Wav);
    spec16.wav.bit_depth = WavBitDepth::I16;
    let out16 = dir.join("out16.wav");
    let result = render_mixdown_to_file(&tl, &out16, opts(spec16)).expect("render wav16");
    assert_eq!(result.channels, 2);
    assert!(result.bytes_written > 44);
    let reader = hound::WavReader::open(&out16).unwrap();
    assert_eq!(reader.spec().bits_per_sample, 16);
    assert_eq!(reader.spec().sample_format, hound::SampleFormat::Int);
    assert_eq!(reader.duration(), (SRC_SEC * RATE as f64).round() as u32);

    let out32 = dir.join("out32f.wav");
    let result32 = render_mixdown_to_file(&tl, &out32, opts(base_spec(OutputFormat::Wav)))
        .expect("render wav32f");
    let reader = hound::WavReader::open(&out32).unwrap();
    assert_eq!(reader.spec().sample_format, hound::SampleFormat::Float);
    assert_eq!(result32.channels, 2);
}

#[test]
fn render_to_flac_roundtrips_losslessly() {
    let dir = tmp_dir("flac");
    let source = tone_source_wav(&dir, RATE, SRC_SEC);
    let tl = clip_timeline(&source, SRC_SEC);

    let mut spec = base_spec(OutputFormat::Flac);
    spec.flac.bit_depth = FlacBitDepth::I16;
    spec.dither = DitherMode::Tpdf;
    let out = dir.join("out.flac");
    let result = render_mixdown_to_file(&tl, &out, opts(spec)).expect("render flac");
    assert_eq!(result.channels, 2);
    assert!(result.bytes_written > 0);

    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(&bytes[..4], b"fLaC", "FLAC 魔数");
    let (info, planes) = rusty_flac::decode(&bytes).expect("decode flac");
    assert_eq!(info.sample_rate, RATE);
    assert_eq!(info.channels, 2);
    let frames = planes[0].len();
    assert!(frames >= (SRC_SEC * RATE as f64).round() as usize - 1);
    // The sine's first sample should be near 0 (16-bit quantization + TPDF dither allows +/-2 LSB).
    let half = (1i64 << 15) as f64;
    let l0 = planes[0][0] as f64 / half;
    assert!(l0.abs() < 0.01, "正弦起始样本应接近 0：{l0}");
    // Overall energy is non-zero (audio content was really encoded).
    let energy: f64 = planes[0].iter().map(|&s| (s as f64 / half).powi(2)).sum();
    let rms = (energy / frames as f64).sqrt();
    assert!(rms > 0.3, "0.6 幅值正弦的 RMS 应明显高于量化噪声：{rms}");
}

#[test]
fn render_to_mp3_has_id3_xing_and_roundtrips() {
    let dir = tmp_dir("mp3");
    let source = tone_source_wav(&dir, RATE, SRC_SEC);
    let tl = clip_timeline(&source, SRC_SEC);

    let mut spec = base_spec(OutputFormat::Mp3);
    spec.mp3.mode = Mp3BitrateMode::Vbr { quality_index: 2 };
    spec.mp3.tags = Mp3Tags {
        title: Some("测试曲".to_string()),
        artist: Some("HiFiShifter".to_string()),
        ..Default::default()
    };
    let out = dir.join("out.mp3");
    let result = render_mixdown_to_file(&tl, &out, opts(spec)).expect("render mp3");
    assert_eq!(result.channels, 2);

    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(&bytes[..3], b"ID3", "ID3v2 标签前置");
    assert!(result.bytes_written > 1024);

    // Round-trip check with rusty_mp3's own decoder (bit-exact with FFmpeg).
    let mut decoder = rusty_mp3::Mp3Decoder::new();
    decoder.push(&bytes);
    decoder.flush();
    let mut decoded_samples = 0usize;
    let mut decoded_channels = 0u16;
    loop {
        match decoder.next_frame() {
            Ok(frame) => {
                decoded_channels = frame.channels;
                decoded_samples += frame.samples.len() / frame.channels as usize;
            }
            Err(rusty_mp3::error::Error::Eof) => break,
            Err(e) => panic!("mp3 decode failed: {e}"),
        }
    }
    assert_eq!(decoded_channels, 2);
    // Encoding pads to whole frames (1152 per frame). The Xing/Info frame is a valid MP3 frame
    // that most decoders (rusty_mp3 included) decode as a silent frame, so tolerance is +/-2
    // frames.
    let expected = (SRC_SEC * RATE as f64).round() as usize;
    assert!(
        decoded_samples.abs_diff(expected) <= 1152 * 2,
        "decoded {decoded_samples} vs expected {expected}"
    );
}

#[test]
fn render_mono_mixdown_yields_single_channel() {
    let dir = tmp_dir("mono");
    let source = tone_source_wav(&dir, RATE, SRC_SEC);
    let tl = clip_timeline(&source, SRC_SEC);

    let mut spec = base_spec(OutputFormat::Wav);
    spec.channel_mode = ChannelMode::Mono;
    let out = dir.join("mono.wav");
    let result = render_mixdown_to_file(&tl, &out, opts(spec)).expect("render mono");
    assert_eq!(result.channels, 1);
    let reader = hound::WavReader::open(&out).unwrap();
    assert_eq!(reader.spec().channels, 1);
    assert_eq!(reader.duration(), (SRC_SEC * RATE as f64).round() as u32);
}

#[test]
fn render_cancelled_flag_removes_partial_file() {
    let dir = tmp_dir("cancel");
    let source = tone_source_wav(&dir, RATE, SRC_SEC);
    let tl = clip_timeline(&source, SRC_SEC);

    let mut o = opts(base_spec(OutputFormat::Wav));
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    o.cancel_flag = Some(flag);
    let out = dir.join("cancelled.wav");
    let err = render_mixdown_to_file(&tl, &out, o).expect_err("must cancel");
    assert_eq!(err, "export_cancelled");
    assert!(!out.exists(), "取消后不得残留半成品");
}

#[test]
fn render_to_mp3_rejects_unsupported_sample_rate() {
    let dir = tmp_dir("mp3rate");
    let source = tone_source_wav(&dir, 48_000, SRC_SEC);
    let tl = clip_timeline(&source, SRC_SEC);

    let mut o = opts(base_spec(OutputFormat::Mp3));
    o.sample_rate = 96_000;
    let out = dir.join("bad_rate.mp3");
    let err = render_mixdown_to_file(&tl, &out, o).expect_err("96k must be rejected");
    assert_eq!(err, "mp3_unsupported_sample_rate");
    assert!(!out.exists());
}

/// Acoustic regression for reverse playback: a `reversed` clip's render must equal the time
/// reversal of the same clip rendered forward. All earlier render fixtures were forward-only, so
/// a regression in the reverse path (`take_geometry` mirror -> render window) would be silent.
///
/// An asymmetric signal (0->1 ramp + sine) makes a wrong direction flip the ramp and fail the
/// frame-by-frame comparison.
#[test]
fn a_reversed_clip_renders_as_the_time_reversed_forward_render() {
    let dir = std::env::temp_dir().join(format!("hfs_reversed_render_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("asym.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(&path, spec).unwrap();
    let frames = 22_050usize; // 0.5s @ 44.1k
    for i in 0..frames {
        let t = i as f64 / 44_100.0;
        let ramp = i as f32 / frames as f32;
        let sine = (2.0 * std::f64::consts::PI * 220.0 * t).sin() as f32 * 0.3;
        let v = (ramp * 0.7 + sine).clamp(-1.0, 1.0);
        writer.write_sample(v).unwrap();
        writer.write_sample(v).unwrap();
    }
    writer.finalize().unwrap();
    let identity = path.to_string_lossy().to_string();

    let build = |reversed: bool| -> TimelineState {
        let mut tl: TimelineState = serde_json::from_value(serde_json::json!({
            "tracks": [{ "id": "t0", "name": "T", "order": 0 }],
            "clips": [{
                "id": "c0", "track_id": "t0", "name": "V",
                "start_sec": 0.0, "length_sec": 0.5,
                "source_path": identity,
                "source_start_sec": 0.0, "source_end_sec": 0.5,
                "playback_rate": 1.0,
                "source_sample_rate": 44_100, "source_channels": 2,
                "duration_sec": 0.5,
                "reversed": reversed,
            }],
            "bpm": 120.0, "project_sec": 0.5,
        }))
        .expect("timeline deserializes");
        for clip in &mut tl.clips {
            clip.normalize_takes();
        }
        tl
    };

    let options = MixdownOptions {
        sample_rate: 44_100,
        start_sec: 0.0,
        end_sec: None,
        stretch: StretchAlgorithm::LinearResample,
        apply_pitch_edit: false,
        output: OutputSpec::default(),
        quality_preset: QualityPreset::Export,
        cancel_flag: None,
        progress: None,
        cache_stats: None,
        gain_scope: crate::gain::GainScope::AppOwned,
    };
    let (_, _, _, forward) = render_mixdown_interleaved(&build(false), options.clone()).unwrap();
    let (_, _, _, reversed) = render_mixdown_interleaved(&build(true), options).unwrap();
    assert_eq!(forward.len(), reversed.len());
    assert_eq!(forward.len(), frames * 2, "0.5s 双声道交织");

    // The renders must not be identical (the fixture is reverse-sensitive: the ramp flips).
    let identical = forward
        .iter()
        .zip(&reversed)
        .all(|(a, b)| (*a - *b).abs() < 1e-6);
    assert!(!identical, "倒放渲染与正放完全一致 = 倒放被静默降级");

    // Frame-by-frame: reversed[frame t] == forward[frame T-1-t] (pure index reordering at rate
    // 1.0; the boundary tolerance absorbs the half-frame of the interpolation window).
    let channels = 2;
    for f in 0..frames {
        let mirror = frames - 1 - f;
        for ch in 0..channels {
            let a = reversed[f * channels + ch] as f64;
            let b = forward[mirror * channels + ch] as f64;
            assert!(
                (a - b).abs() < 1e-3,
                "frame {f} ch {ch}: reversed {a} vs mirrored forward {b}"
            );
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}
