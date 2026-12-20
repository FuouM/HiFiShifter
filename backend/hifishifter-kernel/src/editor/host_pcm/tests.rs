use super::*;
/// 位置/名称不影响文件身份和mtime；同ID新PCM独立命名，私有文件损坏从授权源重建。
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

/// **T-C2：一条 clip 缺 PCM 不再让整份快照失败。**
///
/// 【为什么这是"所有 Clip 都在等音频"的一半根因】旧契约是"任意一条 clip 的源不在
/// 本次 sources 里 ⇒ 整份返回 Err"，而它唯一的消费者（插件的工作区快照）只能靠
/// "提前把所有缺源的 clip 清掉"来绕开 —— 于是"这一轮有没有 PCM"直接决定
/// "这一轮有没有身份"。改成逐条降级之后，清源那一步就可以彻底删掉。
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

/// **MIDI take 不得让整份时间线物化失败。**
///
/// 【现场】2026-12-01 01:40，工程里 1 条音频 + 7 条 MIDI：`materialize` 在第二条
/// （MIDI）take 上返回 `Err("missing host PCM")`，于是 `ensure_loaded` 失败，参数帧 /
/// 音高 / 波形 / 选择 / 编辑全部报同一个错误 —— 连**有 PCM 的音频 clip** 也一起死。
///
/// 这条用例把"一条音频 + 一条 MIDI"钉在一起：音频 take 必须拿到源路径，MIDI take
/// 必须原样保留 `source_path = None`，整份物化必须成功。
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

/// 倒放的三种策略：独立 App 保持"整份拒绝"；插件在 F-4 之前"逐 clip 隔离"、
/// F-4 之后"照常物化"（镜像窗口已在播种层翻回正向）。
///
/// 【为什么这条必须存在】`Isolate` 曾让"一个片段倒放不再打死整个插件"；而 `Reject`
/// 是独立 App 的既有行为，不能被削弱。`Materialize` 是"倒放真的能渲染"的依据。
/// 三条一起钉住，才不会出现"为了修插件把独立 App 的校验也放开了"。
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

    // 独立 App：整份拒绝（既有行为不变）。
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

    // 插件（隔离策略，保留给其它调用方）：不物化倒放 clip，其余照常。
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

    // 插件（F-4 之后）：**照常物化**倒放 clip —— 方向由下游消费（镜像窗口已在播种层
    // 翻回正向，内核按反向窗口消费这份正向 PCM）。这是"倒放真的能渲染"的唯一依据。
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

/// **不变量：`materialize` 与 `render/source.rs` 的读取门接受同一个采样率区间。**
///
/// 【为什么这是回归测试】`render/source.rs` 已放开到 8k..=384k（宿主工程与素材可能是
/// 88.2/96/176.4/192k，读取是离线的、下游会重采样），而这里此前只认 44.1/48k。
/// 两处判据分叉的后果不是"某个片段降级"，而是"读进来 → `publish` → `materialize`
/// 整会话失败"：**一个 96 kHz 素材就能让插件打不开**。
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

/// 文件引用形态：摘要相符才解码，摘要不符必须**拒收**而不是读错音频。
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
    // 用二进制可精确表示的样本，逐位比较才有意义。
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

    // 路径没变、内容变了 —— 这正是摘要要拦的那类故障。
    std::fs::write(&path, b"not the audio you were promised").unwrap();
    let error = load_pcm_file(&path, &digest).unwrap_err();
    assert!(error.contains("digest mismatch"), "{error}");

    // 非 float WAV：契约只认一种形态。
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
