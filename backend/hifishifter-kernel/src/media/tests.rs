use super::*;

/// The repo's own non-WAV fixture (mp3), located from `CARGO_MANIFEST_DIR` back to the repo
/// root; otherwise the fixture would never be found and the test would silently become a no-op.
fn demo_mp3() -> Option<std::path::PathBuf> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("third_party/signalsmith-stretch/signalsmith-stretch/web/demo/loop.mp3");
    path.is_file().then_some(path)
}

#[test]
fn window_harvest_returns_exactly_what_was_asked_for() {
    let Some(path) = demo_mp3() else {
        return;
    };
    let header = probe_media(&path, 0, None).expect("probe demo mp3");
    let total = header.total_frames;
    assert!(total > 200_000, "夹具太短，无法取中段窗口");

    let windows = vec![(total / 4, 4_000usize), (total / 2, 6_000usize)];
    let mut got: Vec<(usize, usize)> = Vec::new();
    let harvested = visit_media_audio_windows(&path, None, &windows, total as usize, &mut {
        let mut record = |index: usize, pcm: &[f32], channels: u16, _rate: u32| {
            got.push((index, pcm.len() / channels.max(1) as usize));
            Ok(())
        };
        move |index, pcm, channels, rate| record(index, pcm, channels, rate)
    })
    .expect("harvest");

    assert_eq!(harvested, 2);
    got.sort();
    assert_eq!(got, vec![(0, 4_000), (1, 6_000)], "每个窗口的帧数必须精确");
}

#[test]
fn overlapping_windows_are_taken_from_their_own_starts() {
    // Regression: windows may overlap (one audio referenced by two overlapping consumer
    // ranges). A window's content must not change because other windows exist next to it.
    let Some(path) = demo_mp3() else {
        return;
    };
    let header = probe_media(&path, 0, None).expect("probe demo mp3");
    let total = header.total_frames;
    let start = total / 2;
    let len = 5_000usize;
    // The second window overlaps the first by half.
    let a = (start, len);
    let b = (start + len as u64 / 2, len);

    let harvest = |windows: &[(u64, usize)]| -> Vec<(usize, Vec<f32>)> {
        let mut out: Vec<(usize, Vec<f32>)> = Vec::new();
        visit_media_audio_windows(&path, None, windows, total as usize, &mut {
            let mut record = |index: usize, pcm: &[f32], _ch: u16, _rate: u32| {
                out.push((index, pcm.to_vec()));
                Ok(())
            };
            move |index, pcm, ch, rate| record(index, pcm, ch, rate)
        })
        .expect("harvest");
        out.sort_by_key(|(index, _)| *index);
        out
    };

    let together = harvest(&[a, b]);
    assert_eq!(together.len(), 2, "两个窗口都必须收到");
    assert_eq!(harvest(&[a]).len(), 1);
    assert_eq!(harvest(&[b]).len(), 1);

    // Fetched alone or together, the content must match sample for sample.
    assert_eq!(
        together[0].1,
        harvest(&[a])[0].1,
        "窗口 a 的内容不得受 b 影响"
    );
    assert_eq!(
        together[1].1,
        harvest(&[b])[0].1,
        "窗口 b 的内容不得受 a 影响"
    );
    // The overlap really overlaps (else the assertion above would be meaningless).
    let half = len / 2;
    let ch = header.channels.max(1) as usize;
    assert_eq!(
        together[0].1[half * ch..len * ch],
        together[1].1[..half * ch],
        "重叠段应当逐样本相同"
    );
}

#[test]
fn windows_beyond_the_file_are_simply_not_reported() {
    let Some(path) = demo_mp3() else {
        return;
    };
    let header = probe_media(&path, 0, None).expect("probe demo mp3");
    let total = header.total_frames;
    // Start outside the file: nothing received, no error (the caller judges coverage incomplete).
    let windows = vec![(total + 100_000, 1_000usize)];
    let mut count = 0usize;
    let harvested = visit_media_audio_windows(
        &path,
        None,
        &windows,
        total as usize,
        &mut |_i, _pcm, _ch, _rate| {
            count += 1;
            Ok(())
        },
    )
    .expect("harvest");
    assert_eq!(harvested, 0);
    assert_eq!(count, 0);
}

#[test]
fn decodes_video_audio_when_test_file_provided() {
    let Ok(path) = std::env::var("HIFISHIFTER_TEST_MEDIA") else {
        return;
    };
    let probe = probe_media(Path::new(&path), 32, None).expect("probe");
    assert!(probe.has_video_stream);
    assert!(probe.sample_rate > 0);
    assert!(probe.duration_sec > 0.0);
    assert_eq!(probe.waveform_preview.len(), 32);

    let (sr, ch, pcm) = decode_media_audio_f32_interleaved(Path::new(&path), None).expect("decode");
    assert!(sr > 0);
    assert!(ch > 0);
    assert!(pcm.len() >= probe.total_frames as usize * ch as usize / 2);
}

#[test]
fn decodes_audio_when_demo_mp3_present() {
    let path = Path::new("third_party/signalsmith-stretch/signalsmith-stretch/web/demo/loop.mp3");
    if !path.is_file() {
        return;
    }

    let probe = probe_media(path, 16, None).expect("probe demo mp3");
    assert!(probe.sample_rate > 0);
    assert!(probe.channels > 0);
    assert!(probe.duration_sec > 0.0);
    assert_eq!(probe.waveform_preview.len(), 16);

    let (sr, ch, pcm) = decode_media_audio_f32_interleaved(path, None).expect("decode demo mp3");
    assert!(sr > 0);
    assert!(ch > 0);
    assert!(!pcm.is_empty());
}

/// Builds a WAV whose RIFF length is 2 bytes short of the real length and returns the samples
/// written. Such files exist in the wild and play fine in the WAV fast path, but pitch analysis
/// and waveform mirroring failed wholesale because that route only had symphonia.
fn write_short_riff_wav(path: &Path, sample_rate: u32, channels: u16, frames: usize) -> Vec<f32> {
    let samples: Vec<f32> = (0..frames * usize::from(channels))
        .map(|index| ((index % 97) as f32 / 97.0) - 0.5)
        .collect();
    let data_len = (samples.len() * 4) as u32;
    let mut bytes: Vec<u8> = Vec::with_capacity(data_len as usize + 60);
    bytes.extend_from_slice(b"RIFF");
    // The real value is `4 + (8 + 18) + (8 + data_len)`; 2 is deliberately left out.
    bytes.extend_from_slice(&(4 + 8 + 18 + 8 + data_len - 2).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&18u32.to_le_bytes());
    bytes.extend_from_slice(&3u16.to_le_bytes()); // WAVE_FORMAT_IEEE_FLOAT
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * u32::from(channels) * 4).to_le_bytes());
    bytes.extend_from_slice(&(channels * 4).to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes()); // cbSize
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in &samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, &bytes).expect("write fixture");
    samples
}

fn short_riff_fixture(tag: &str, frames: usize) -> (std::path::PathBuf, Vec<f32>) {
    let dir = std::env::temp_dir().join(format!(
        "hfs-short-riff-{tag}-{}-{}",
        std::process::id(),
        frames
    ));
    std::fs::create_dir_all(&dir).expect("create dir");
    let path = dir.join("short.wav");
    let samples = write_short_riff_wav(&path, 48_000, 2, frames);
    (path, samples)
}

/// Premise first: symphonia cannot open such a header. This assertion also guarantees that the
/// "readable" assertions below really are rescued by the WAV fast path, not by a healthy file.
#[test]
fn a_two_byte_short_riff_header_is_rejected_by_symphonia_alone() {
    let (path, _samples) = short_riff_fixture("premise", 256);
    let error = open_format(&path)
        .err()
        .expect("symphonia 必须拒绝 RIFF 长度少 2 字节的头");
    assert!(
        error.contains("chunk length exceeds parent"),
        "实际错误：{error}"
    );
    std::fs::remove_dir_all(path.parent().unwrap()).ok();
}

#[test]
fn every_media_reader_survives_a_two_byte_short_riff_header() {
    let frames = 20_000;
    let (path, samples) = short_riff_fixture("readers", frames);

    // 1) Header: sample rate / channels / frame count; analysis and waveform mirroring start here.
    let probe = probe_media(&path, 0, None).expect("probe");
    assert_eq!((probe.sample_rate, probe.channels), (48_000, 2));
    assert_eq!(probe.total_frames, frames as u64);
    assert!((probe.duration_sec - frames as f64 / 48_000.0).abs() < 1e-9);

    // 2) Whole decode: identical sample for sample (fast path keeps volume / channel order).
    let (rate, channels, pcm) = decode_media_audio_f32_interleaved(&path, None).expect("decode");
    assert_eq!((rate, channels), (48_000, 2));
    assert_eq!(pcm.len(), samples.len());
    for (index, (got, want)) in pcm.iter().zip(samples.iter()).enumerate() {
        assert_eq!(got.to_bits(), want.to_bits(), "第 {index} 个样本不一致");
    }

    // 3) Streaming traversal (entry of waveform mirroring and pitch analysis): chunked output
    //    matching the whole decode.
    let mut streamed: Vec<f32> = Vec::new();
    let mut blocks = 0usize;
    visit_media_audio_frames(&path, None, |frame, _rate, _ch| {
        blocks += 1;
        streamed.extend_from_slice(frame);
        Ok(())
    })
    .expect("visit");
    assert_eq!(streamed.len(), samples.len());
    assert_eq!(streamed, samples);
    assert!(blocks > 1, "必须分块产出，工作集才能与素材长度无关");

    // 4) Waveform preview uses the same decode path.
    let preview = probe_media(&path, 8, None).expect("probe + preview");
    assert_eq!(preview.waveform_preview.len(), 8);
    assert!(
        preview.waveform_preview.iter().any(|value| *value != 0.0),
        "预览不能全是 0"
    );

    // 5) Stream list (the UI's stream selector).
    let streams = list_audio_streams(&path).expect("streams");
    assert_eq!(streams.len(), 1);
    assert_eq!((streams[0].sample_rate, streams[0].channels), (48_000, 2));
    assert_eq!(streams[0].duration_sec, frames as f64 / 48_000.0);

    std::fs::remove_dir_all(path.parent().unwrap()).ok();
}

/// End to end: a 48 kHz WAV with such a header must also complete streaming pitch analysis.
/// Unit checks of the parts cannot prove the chain completes, so the production
/// `MediaFileSource` is run directly.
#[test]
fn a_short_riff_wav_survives_the_streaming_pitch_analysis() {
    struct FixedPitch;
    impl crate::streaming_pitch::PitchEstimator for FixedPitch {
        fn estimate(
            &self,
            mono: &[f32],
            _sample_rate: u32,
            _frame_period_ms: f64,
        ) -> Result<Vec<f64>, String> {
            // The frame count is only used by the caller to truncate, so a generous value is
            // enough; the content is fixed so we can assert the detector really ran.
            Ok(vec![220.0; mono.len()])
        }
    }

    let (path, _samples) = short_riff_fixture("analysis", 48_000);
    let estimator = FixedPitch;
    let cancelled = || false;
    let params = crate::streaming_pitch::StreamParams {
        analysis_rate: 44_100,
        frame_period_ms: 5.0,
        want_pitch: true,
        chunking: crate::streaming_pitch::Chunking {
            chunk_sec: 0.25,
            ctx_sec: 0.05,
        },
        estimator: &estimator,
        cancelled: &cancelled,
    };
    let mut source = crate::streaming_pitch::MediaFileSource::new(&path);
    let streamed = crate::streaming_pitch::analyze_streaming(&mut source, &params)
        .expect("这种头的 WAV 必须能跑完流式分析");

    assert!(!streamed.cancelled);
    // 1 s / 5 ms ≈ 200 frames; one frame off at each end is a frame-grid boundary effect.
    assert!(
        (198..=202).contains(&streamed.level.len()),
        "level 帧数 {}",
        streamed.level.len()
    );
    assert_eq!(streamed.f0_hz.len(), streamed.level.len());
    assert!(streamed.f0_hz.iter().all(|hz| *hz == 220.0));
    std::fs::remove_dir_all(path.parent().unwrap()).ok();
}

/// The "at most N frames" contract of prefix reads holds on the fast path too (the file browser
/// uses it to bound memory).
#[test]
fn the_wav_fast_path_stops_at_the_requested_frame_count() {
    let (path, samples) = short_riff_fixture("prefix", 5_000);
    let (rate, channels, pcm) =
        decode_media_audio_prefix_f32(&path, None, 128).expect("prefix decode");
    assert_eq!((rate, channels), (48_000, 2));
    assert_eq!(pcm.len(), 128 * 2);
    assert_eq!(pcm, samples[..128 * 2].to_vec());
    std::fs::remove_dir_all(path.parent().unwrap()).ok();
}
