use super::*;
/// Position/name do not affect file identity or mtime; new PCM under the same ID gets its own
/// name; a corrupted private file is rebuilt from the authorized source.
#[test]
fn materialized_analysis_file_reuses_content_and_repairs_corruption() {
    let dir = std::env::temp_dir().join(format!(
        "hfs-host-pcm-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"track","name":"T","order":0}],"bpm":120,"project_sec":1,
        "clips":[{"id":"clip","name":"C","track_id":"track","start_sec":0,"length_sec":4.0/44100.,
            "takes":[{"id":"take","source_path":"same-host-id","source_end_sec":4.0/44100.}]}]
    }))
    .unwrap();
    let planes = vec![vec![0.1, 0.2, 0.3, 0.4]];
    let view = PcmView {
        persistent_id: "same-host-id",
        sample_rate: 44100,
        planes: &planes,
    };
    let (mut first, _) = materialize(timeline.clone(), &[view], &dir).unwrap();
    let path = first.clips[0].source_path.clone().unwrap();
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    first.clips[0].start_sec = 10.;
    first.clips[0].name = "Moved and renamed".into();
    first.clips[0].source_path = Some("same-host-id".into());
    first.clips[0].takes[0].source_path = Some("same-host-id".into());
    let (moved, _) = materialize(
        first,
        &[PcmView {
            persistent_id: "same-host-id",
            sample_rate: 44100,
            planes: &planes,
        }],
        &dir,
    )
    .unwrap();
    assert_eq!(moved.clips[0].source_path.as_deref(), Some(path.as_str()));
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        modified
    );
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(4)
        .unwrap();
    let (repaired, _) = materialize(
        timeline.clone(),
        &[PcmView {
            persistent_id: "same-host-id",
            sample_rate: 44100,
            planes: &planes,
        }],
        &dir,
    )
    .unwrap();
    assert_eq!(
        repaired.clips[0].source_path.as_deref(),
        Some(path.as_str())
    );
    assert!(matches_authorized_pcm(
        Path::new(&path),
        &PcmView {
            persistent_id: "same-host-id",
            sample_rate: 44100,
            planes: &planes
        }
    ));
    let changed = vec![vec![0.5, 0.6, 0.7, 0.8]];
    let (next, _) = materialize(
        timeline,
        &[PcmView {
            persistent_id: "same-host-id",
            sample_rate: 44100,
            planes: &changed,
        }],
        &dir,
    )
    .unwrap();
    assert_ne!(next.clips[0].source_path.as_deref(), Some(path.as_str()));
}

/// T-C2: one clip missing PCM no longer fails the whole snapshot; only that clip degrades.
#[test]
fn one_clip_without_pcm_degrades_only_that_clip() {
    let dir = std::env::temp_dir().join(format!(
        "hfs-host-pcm-missing-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"track","name":"T","order":0}],"bpm":120,"project_sec":4,
        "clips":[
            {"id":"with","name":"A","track_id":"track","start_sec":0,"length_sec":0.1,
             "takes":[{"id":"t1","source_path":"known","source_end_sec":0.1}]},
            {"id":"without","name":"B","track_id":"track","start_sec":1,"length_sec":0.1,
             "takes":[{"id":"t2","source_path":"unknown","source_end_sec":0.1}]}
        ]
    }))
    .unwrap();
    let planes = vec![vec![0.1, 0.2, 0.3, 0.4]];
    let view = PcmView {
        persistent_id: "known",
        sample_rate: 44100,
        planes: &planes,
    };
    let (out, _) = materialize(timeline, &[view], &dir).unwrap();
    assert!(
        out.clips[0].source_path.is_some(),
        "有 PCM 的 clip 必须照常物化"
    );
    assert!(
        out.clips[1].source_path.is_none(),
        "缺 PCM 的 clip 只在这份快照里没有源，其余照常"
    );
}

/// A MIDI take must not fail the whole timeline materialization: the audio take gets its
/// source path, the MIDI take keeps `source_path = None`.
#[test]
fn midi_clip_does_not_block_audio_materialization() {
    let dir = std::env::temp_dir().join(format!(
        "hfs-host-pcm-midi-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"track","name":"T","order":0}],"bpm":120,"project_sec":2,
        "clips":[
            {"id":"audio","name":"A","track_id":"track","start_sec":0,"length_sec":0.1,
             "takes":[{"id":"t1","source_path":"known","source_end_sec":0.1}]},
            {"id":"midi","name":"M","track_id":"track","start_sec":1,"length_sec":1,
             "takes":[{"id":"t2","source_end_sec":1,
                       "midi_take":{"role":"midi_take","notes":[{"note":60,"start_sec":0,
                           "end_sec":0.5,"velocity":100,"channel":0}],
                           "length_sec":1,"source_bpm":120,"preview":{"enabled":true,
                           "channels":65535,"gain":0.5,"waveform":"sine"}}}]}
        ]
    }))
    .unwrap();
    let planes = vec![vec![0.1, 0.2, 0.3, 0.4]];
    let view = PcmView {
        persistent_id: "known",
        sample_rate: 44100,
        planes: &planes,
    };
    let (out, _) = materialize(timeline, &[view], &dir)
        .expect("一条 MIDI take 不得让整份物化失败：它本来就没有音频源，不是\"缺 PCM\"");
    let audio = out.clips.iter().find(|clip| clip.id == "audio").unwrap();
    assert!(
        audio.source_path.is_some(),
        "音频 clip 必须照常物化（这正是旧实现被 MIDI 拖死的那一条）"
    );
    let midi = out.clips.iter().find(|clip| clip.id == "midi").unwrap();
    assert!(
        midi.takes.iter().all(|take| take.source_path.is_none()),
        "MIDI take 保持无源：它的内容在 midi_take 里，PCM 与它无关"
    );
    assert!(midi.takes[0].midi_take.is_some(), "物化不得丢掉 MIDI 内容");
}

/// The three reverse policies: the app rejects the whole call; the plugin isolates per clip
/// (before F-4) or materializes as usual (after F-4, mirrored window flipped forward in the
/// seeding layer). Pinning all three keeps the app's validation from being loosened.
#[test]
fn reverse_policy_rejects_for_the_app_and_isolates_for_the_plugin() {
    let dir = std::env::temp_dir().join(format!(
        "hfs-host-pcm-reverse-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let timeline: TimelineState = serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"track","name":"T","order":0}],"bpm":120,"project_sec":1,
            "clips":[
                {"id":"reversed","name":"R","track_id":"track","start_sec":0,"length_sec":4.0/44100.,
                 "takes":[{"id":"rt","source_path":"same-host-id","source_end_sec":4.0/44100.,
                           "reversed":true}]},
                {"id":"plain","name":"P","track_id":"track","start_sec":4.0/44100.,"length_sec":4.0/44100.,
                 "takes":[{"id":"pt","source_path":"same-host-id","source_end_sec":4.0/44100.}]}
            ]
        }))
        .unwrap();
    let planes = vec![vec![0.1, 0.2, 0.3, 0.4]];
    let view = PcmView {
        persistent_id: "same-host-id",
        sample_rate: 44100,
        planes: &planes,
    };

    // Standalone app: reject the whole call (unchanged behavior).
    assert!(
        materialize_with_byte_limit(
            timeline.clone(),
            &[PcmView {
                persistent_id: view.persistent_id,
                sample_rate: view.sample_rate,
                planes: view.planes,
            }],
            &dir,
            64 * 1024 * 1024,
            ReversePolicy::Reject,
        )
        .is_err(),
        "独立 App 的倒放校验不能被削弱"
    );

    // Isolate policy (kept for other callers): reversed clips are not materialized.
    let (isolated, _) = materialize_with_byte_limit(
        timeline.clone(),
        &[PcmView {
            persistent_id: view.persistent_id,
            sample_rate: view.sample_rate,
            planes: view.planes,
        }],
        &dir,
        64 * 1024 * 1024,
        ReversePolicy::Isolate,
    )
    .unwrap();
    let reversed = isolated
        .clips
        .iter()
        .find(|clip| clip.id == "reversed")
        .unwrap();
    assert!(reversed.reversed, "宿主事实保留，界面才能显示倒放标记");
    assert!(
        reversed.source_path.is_none(),
        "隔离 = 不物化：拿正向 PCM 当反向渲染是错的，而且不可见"
    );
    assert!(reversed.takes.iter().all(|take| take.source_path.is_none()));
    let plain = isolated
        .clips
        .iter()
        .find(|clip| clip.id == "plain")
        .unwrap();
    assert!(
        plain.source_path.is_some(),
        "其余 clip 必须照常物化 —— 隔离不是整份放弃"
    );

    // Plugin (after F-4): materialize reversed clips as usual; the kernel consumes the forward
    // PCM through a reverse window. This is what lets reverse actually render.
    let (materialized, _) = materialize_with_byte_limit(
        timeline,
        &[view],
        &dir,
        64 * 1024 * 1024,
        ReversePolicy::Materialize,
    )
    .unwrap();
    let reversed = materialized
        .clips
        .iter()
        .find(|clip| clip.id == "reversed")
        .unwrap();
    assert!(reversed.reversed, "宿主事实保留");
    assert!(
        reversed.source_path.is_some(),
        "照常物化：内核按反向窗口消费这份正向 PCM"
    );
    assert!(reversed.takes.iter().all(|take| take.source_path.is_some()));
    let plain = materialized
        .clips
        .iter()
        .find(|clip| clip.id == "plain")
        .unwrap();
    assert!(plain.source_path.is_some(), "其余 clip 照常物化");
}

/// Invariant: `materialize` and the `render/source.rs` read gate accept the same sample-rate
/// range (8k..=384k); a divergence would make one 96 kHz source fail the whole session.
#[test]
fn materialize_accepts_the_same_sample_rates_as_the_ara_reader() {
    let dir = std::env::temp_dir().join(format!(
        "hfs-host-pcm-rate-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"track","name":"T","order":0}],"bpm":120,"project_sec":1,
        "clips":[{"id":"clip","name":"C","track_id":"track","start_sec":0,"length_sec":4.0/96000.,
            "takes":[{"id":"take","source_path":"host-id","source_end_sec":4.0/96000.}]}]
    }))
    .unwrap();
    let planes = vec![vec![0.1, 0.2, 0.3, 0.4]];
    for sample_rate in [44_100_u32, 48_000, 88_200, 96_000, 192_000] {
        let (materialized, _) = materialize(
            timeline.clone(),
            &[PcmView {
                persistent_id: "host-id",
                sample_rate,
                planes: &planes,
            }],
            &dir,
        )
        .unwrap_or_else(|error| panic!("{sample_rate} Hz 必须能物化：{error}"));
        assert!(
            materialized.clips[0].source_path.is_some(),
            "{sample_rate} Hz 的源必须拿到物化路径，否则会话整体加载失败"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// File reference form: decode only when the digest matches; reject otherwise.
#[test]
fn pcm_file_reference_verifies_the_digest_before_decoding() {
    let dir = std::env::temp_dir().join(format!(
        "hfs-host-pcm-file-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("host.wav");
    let mut wav = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    // Exactly representable binary samples, so bitwise comparison is meaningful.
    let left = [0.5_f32, 0.25, 0.125, 0.0625];
    for sample in left {
        wav.write_sample(sample).unwrap();
        wav.write_sample(-sample).unwrap();
    }
    wav.finalize().unwrap();
    let digest = blake3::hash(&std::fs::read(&path).unwrap())
        .to_hex()
        .to_string();

    let (rate, planes) = load_pcm_file(&path, &digest).unwrap();
    assert_eq!(rate, 48_000);
    assert_eq!(planes.len(), 2);
    assert_eq!(planes[0], left.to_vec());
    assert_eq!(planes[1], left.iter().map(|s| -s).collect::<Vec<_>>());

    // Same path, changed content: the fault the digest exists to catch.
    std::fs::write(&path, b"not the audio you were promised").unwrap();
    let error = load_pcm_file(&path, &digest).unwrap_err();
    assert!(error.contains("digest mismatch"), "{error}");

    // Non-float WAV: the contract accepts a single form.
    let int_path = dir.join("host-int.wav");
    let mut int_wav = hound::WavWriter::create(
        &int_path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    int_wav.write_sample(0_i16).unwrap();
    int_wav.finalize().unwrap();
    let int_digest = blake3::hash(&std::fs::read(&int_path).unwrap())
        .to_hex()
        .to_string();
    let error = load_pcm_file(&int_path, &int_digest).unwrap_err();
    assert!(error.contains("32-bit float WAV"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}
