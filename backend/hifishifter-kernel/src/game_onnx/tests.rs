use super::*;

fn cache_event() -> GameNoteEvent {
    GameNoteEvent {
        start_sec: 0.0,
        end_sec: 2.0,
        midi_note: 60.0,
        voiced: true,
    }
}

fn cache_key(id: usize) -> GameSourceKey {
    GameSourceKey {
        source: GameFileStamp {
            path: PathBuf::from(format!("{id}.wav")),
            bytes: 1,
            modified: None,
        },
        models: Vec::new(),
        inference: (8, 0.2f32.to_bits(), 2, 0.2f32.to_bits()),
    }
}

/// Invariant: the dry-run window count for batch progress matches the real analysis merge rule.
///
/// Regression: the progress total comes from merged_window_count while the real analysis uses
/// merge_windows inside analyze_source_windows; separate merge rules would make progress go
/// backwards or exceed 100% on overlapping windows.
#[test]
fn merged_window_count_follows_the_same_overlap_rules_as_analysis() {
    assert_eq!(merged_window_count(&[(0.0, 1.0), (0.5, 1.5)], 0.0), 1);
    assert_eq!(merged_window_count(&[(0.0, 1.0), (2.0, 3.0)], 0.0), 2);
    // The pad makes two separate windows adjacent ⇒ merged into one inference.
    assert_eq!(merged_window_count(&[(0.0, 1.0), (1.1, 2.0)], 0.1), 1);
    // Degenerate windows take no progress slot.
    assert_eq!(merged_window_count(&[(1.0, 1.0)], 0.1), 0);
}

#[test]
fn source_cache_reuses_inference_across_clip_windows_without_sharing_mutable_results() {
    let mut cache = GameSourceCache::default();
    let mut calls = 0;
    let first = cache
        .get_or_compute(cache_key(1), || {
            calls += 1;
            Ok(vec![cache_event()])
        })
        .unwrap();
    assert_eq!(
        syllable_spans_for_window(&first, 0.0, 0.5),
        vec![(0.0, 0.5, 60.0)]
    );
    let mut second = cache
        .get_or_compute(cache_key(1), || {
            calls += 1;
            Ok(Vec::new())
        })
        .unwrap();
    assert_eq!(
        syllable_spans_for_window(&second, 1.0, 1.5),
        vec![(1.0, 1.5, 60.0)]
    );
    second.clear();
    assert_eq!(
        cache
            .get_or_compute(cache_key(1), || panic!("cached source was recomputed"))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(calls, 1);
}

#[test]
fn source_cache_invalidates_changed_source_models_and_inference_settings() {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let directory = std::env::temp_dir().join(format!(
        "hfs-game-cache-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let source = directory.join("audio.wav");
    std::fs::write(&source, [0u8; 4]).unwrap();
    for file in [
        "config.json",
        "encoder.onnx",
        "segmenter.onnx",
        "estimator.onnx",
        "bd2dur.onnx",
        "dur2bd.onnx",
    ] {
        std::fs::write(directory.join(file), [0u8]).unwrap();
    }
    let inference = GameInferenceConfig::default();
    let original = GameSourceKey::read(&source, &directory, inference).unwrap();
    std::fs::write(&source, [0u8; 8]).unwrap();
    let changed_source = GameSourceKey::read(&source, &directory, inference).unwrap();
    assert!(changed_source != original);
    std::fs::write(directory.join("encoder.onnx"), [0u8; 2]).unwrap();
    let changed_model = GameSourceKey::read(&source, &directory, inference).unwrap();
    assert!(changed_model != changed_source);
    let changed_options = GameSourceKey::read(
        &source,
        &directory,
        GameInferenceConfig {
            d3pm_steps: 4,
            ..inference
        },
    )
    .unwrap();
    assert!(changed_options != changed_model);
}

#[test]
fn source_cache_bounds_retained_events_and_does_not_cache_failures() {
    let mut cache = GameSourceCache::default();
    assert!(cache
        .get_or_compute(cache_key(1), || Err("failed".into()))
        .is_err());
    assert!(cache.entries.is_empty());
    for id in 0..=GAME_CACHE_SOURCES {
        cache
            .get_or_compute(cache_key(id), || Ok(vec![cache_event()]))
            .unwrap();
    }
    assert_eq!(cache.entries.len(), GAME_CACHE_SOURCES);
    assert!(cache.event_count <= GAME_CACHE_EVENTS);
    let large = vec![cache_event(); GAME_CACHE_EVENTS + 1];
    cache.get_or_compute(cache_key(999), || Ok(large)).unwrap();
    assert!(!cache.entries.iter().any(|(key, _)| key == &cache_key(999)));
}

#[test]
fn config_requires_the_games_timestep() {
    let dir = std::env::temp_dir().join(format!("hfs-game-config-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.json"),
        r#"{"samplerate":44100,"timestep":0.02,"embedding_dim":128}"#,
    )
    .unwrap();
    assert!(read_config(&dir).is_err());
}

#[test]
fn prepare_mono_downsamples_and_resamples() {
    let stereo = vec![0.5f32, 0.5, -0.5, -0.5];
    let mono = prepare_mono_44k(&stereo, 2, GAME_SAMPLE_RATE).unwrap();
    assert_eq!(mono, vec![0.5, -0.5]);
}

#[test]
fn full_source_voiced_spans_are_not_clipped_by_the_audible_window() {
    let events = vec![
        GameNoteEvent {
            start_sec: 0.02,
            end_sec: 0.30,
            midi_note: 64.0,
            voiced: true,
        },
        GameNoteEvent {
            start_sec: 0.35,
            end_sec: 0.50,
            midi_note: 62.0,
            voiced: true,
        },
    ];
    let full = full_source_voiced_spans(&events);
    assert_eq!(full[0], (0.02, 0.30, 64.0));
    let visible = syllable_spans_for_window(&events, 0.054, 0.45);
    assert_eq!(visible[0], (0.054, 0.30, 64.0));
    assert_eq!(visible[1], (0.35, 0.45, 62.0));
    assert_eq!(
        full[0].0, 0.02,
        "display clipping must not rewrite persisted identity"
    );
}

#[test]
fn split_waveform_never_exceeds_the_limit() {
    let samples = vec![0.01f32; GAME_MAX_CHUNK_SAMPLES * 2 + 10];
    let chunks = split_waveform(&samples);
    assert!(chunks.len() >= 3);
    assert!(chunks
        .iter()
        .all(|(start, end)| end > start && end - start <= GAME_MAX_CHUNK_SAMPLES));
}

#[test]
fn events_are_source_domain_seconds() {
    let events = notes_from_outputs(&[0.2, 0.3], &[true, false], &[60.0, 0.0], 1.0);
    assert_eq!(events[0].start_sec, 1.0);
    assert!((events[0].end_sec - 1.2).abs() < 1e-6);
    assert!(!events[1].voiced);
    assert!((events[1].end_sec - 1.5).abs() < 1e-6);
}

#[test]
fn only_voiced_events_are_projected_into_the_clip_window() {
    let events = vec![
        GameNoteEvent {
            start_sec: 0.0,
            end_sec: 0.5,
            midi_note: 60.0,
            voiced: false,
        },
        GameNoteEvent {
            start_sec: 0.5,
            end_sec: 1.5,
            midi_note: 62.0,
            voiced: true,
        },
        GameNoteEvent {
            start_sec: 1.5,
            end_sec: 2.5,
            midi_note: 64.0,
            voiced: true,
        },
    ];
    assert_eq!(
        syllable_spans_for_window(&events, 1.0, 2.0),
        vec![(1.0, 1.5, 62.0), (1.5, 2.0, 64.0)]
    );
}

#[test]
fn d3pm_timesteps_cover_zero_but_never_one() {
    assert_eq!(d3pm_timesteps(4), vec![0.0, 0.25, 0.5, 0.75]);
}

#[test]
#[ignore = "requires the GAME ONNX weights"]
fn real_model_decodes_a_voiced_region_from_a_wav_file() {
    let dir = resolve_model_dir().expect("GAME model directory");
    let root = std::env::temp_dir().join(format!("hfs-game-real-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let wav_path = root.join("tone.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: GAME_SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&wav_path, spec).unwrap();
    for index in 0..GAME_SAMPLE_RATE as usize * 3 {
        let t = index as f32 / GAME_SAMPLE_RATE as f32;
        let amp = if (0.2..2.8).contains(&t) { 0.2 } else { 0.0 };
        let sample = amp * (2.0 * std::f32::consts::PI * 220.0 * t).sin();
        writer
            .write_sample((sample * i16::MAX as f32) as i16)
            .unwrap();
    }
    writer.finalize().unwrap();
    let events = analyze_source_file(&wav_path, &dir, GameInferenceConfig::default())
        .expect("GAME inference");
    assert!(events.iter().any(|event| event.voiced), "{events:?}");
    assert!(syllable_spans_for_window(&events, 0.0, 3.0)
        .iter()
        .any(|(start, end, _)| *end > *start + 0.1));
    for _ in 0..35 {
        assert_eq!(
            analyze_source_file(&wav_path, &dir, GameInferenceConfig::default())
                .expect("cached GAME events"),
            events
        );
    }
}

/// Diagnostic: loads each GAME submodel with CoreML explicitly required and prints the actual EP.
///
/// Not part of the default tests: needs local GAME weights and macOS CoreML. Answers "did GAME
/// really use CoreML" instead of guessing from the EP left after upper-layer fallback.
#[cfg(feature = "onnx")]
#[test]
#[ignore = "requires the GAME ONNX weights and macOS CoreML"]
fn coreml_ep_probe_for_each_game_submodel() {
    let dir = resolve_model_dir().expect("GAME model directory");
    for name in [
        "encoder.onnx",
        "segmenter.onnx",
        "estimator.onnx",
        "bd2dur.onnx",
        "dur2bd.onnx",
    ] {
        match crate::vocoder_ort_session::build_ort_session_with_ep(
            &dir.join(name),
            crate::vocoder_ort_session::OrtSessionRole::Game,
            Some("coreml"),
        ) {
            Ok((_session, ep)) => eprintln!("[game-coreml] {name} ep={ep}"),
            Err(error) => eprintln!("[game-coreml] {name} error={error}"),
        }
    }
}

/// Diagnostic: loads each GAME submodel with DirectML explicitly required and prints the actual EP.
///
/// Not part of the default tests: needs local GAME weights and Windows DirectML. Run it in a
/// separate process so a native crash of some ORT/provider combination can still be traced
/// to a model from the output.
#[cfg(feature = "onnx")]
#[test]
#[ignore = "requires the GAME ONNX weights and Windows DirectML"]
fn directml_ep_probe_for_each_game_submodel() {
    let dir = resolve_model_dir().expect("GAME model directory");
    for name in [
        "encoder.onnx",
        "segmenter.onnx",
        "estimator.onnx",
        "bd2dur.onnx",
        "dur2bd.onnx",
    ] {
        eprintln!("[game-directml] probing {name}");
        match crate::vocoder_ort_session::build_ort_session_with_ep(
            &dir.join(name),
            crate::vocoder_ort_session::OrtSessionRole::Game,
            Some("directml"),
        ) {
            Ok((_session, ep)) => eprintln!("[game-directml] {name} ep={ep}"),
            Err(error) => eprintln!("[game-directml] {name} error={error}"),
        }
    }
}
