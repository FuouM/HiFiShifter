use super::*;

#[test]
fn host_content_flight_is_shared_only_while_live_and_waiting_is_cancelable() {
    let hash = blake3::hash(b"host-flight-test");
    let a = host_processor_flight(hash);
    let b = host_processor_flight(hash);
    assert!(Arc::ptr_eq(&a, &b));
    assert!(!Arc::ptr_eq(
        &a,
        &host_processor_flight(blake3::hash(b"other"))
    ));
    let held = a.lock().unwrap();
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let waiting = cancel.clone();
    let job = std::thread::spawn(move || {
        lock_host_processor_flight(&b, Some(&waiting))
            .map(|_| ())
            .unwrap_err()
    });
    cancel.store(true, Ordering::Release);
    assert_eq!(job.join().unwrap(), "export_cancelled");
    drop(held);
    let weak = Arc::downgrade(&a);
    drop(a);
    assert!(weak.upgrade().is_none());
    let current = host_processor_flight(hash);
    assert!(current.try_lock().is_ok());
}

/// A real child process has no RAM cache; read-only persisted results need zero re-inference,
/// and after corruption the worker rebuilds the correct PCM.
// Depends on the onnx-gated `vocoder_ort_session`: must vanish entirely in the pure-Rust
// build (`--no-default-features --all-targets`), or compilation fails.
#[cfg(feature = "onnx")]
#[test]
#[ignore = "真实CPU磁盘冷恢复诊断：显式运行，父子进程均无UI"]
fn real_model_host_cache_cold_process_and_corruption() {
    crate::vocoder_ort_session::set_runtime_ep_override(Some("cpu".into()));
    let child = std::env::var("HIFISHIFTER_PLUGIN_CACHE_TEST_PHASE")
        .ok()
        .as_deref()
        == Some("warm");
    let previous_cache_dir = std::env::var_os("HIFISHIFTER_PLUGIN_CACHE_DIR");
    let dir = if child {
        std::path::PathBuf::from(std::env::var_os("HIFISHIFTER_PLUGIN_CACHE_DIR").unwrap())
    } else {
        std::env::temp_dir().join(format!("hfs-ara-cold-{}", uuid::Uuid::new_v4()))
    };
    std::env::set_var("HIFISHIFTER_PLUGIN_CACHE_DIR", &dir);
    let identity = "ara://persistent-test";
    let mut tl = timeline(identity);
    tl.tracks[0].pitch_analysis_algo = crate::state::PitchAnalysisAlgo::NsfHifiganOnnx;
    let root = tl.tracks[0].id.clone();
    let p = tl.params_by_root_track.get_mut(&root).unwrap();
    p.pitch_orig.fill(57.);
    p.pitch_edit.fill(60.);
    p.pitch_edit_user_modified = true;
    p.extra_params.insert("breath_enabled".into(), 1.);
    let samples = tone(220.).chunks_exact(2).map(|pair| pair[0]).collect();
    let src = HashMap::from([(
        identity.into(),
        MixdownPcm::whole(44100, 1, samples, test_identity()),
    )]);
    let render = || render_mixdown_with_pcm(&tl, opts(true), &src).unwrap().3;
    let hash = |pcm: &[f32]| {
        let mut hash = blake3::Hasher::new();
        for sample in pcm {
            hash.update(&sample.to_bits().to_le_bytes());
        }
        hash.finalize().to_hex().to_string()
    };
    let before = crate::nsf_hifigan_onnx::inference_runs();
    let separation = crate::hnsep_onnx::separation_cache_stats().1;
    let began = Instant::now();
    let first = render();
    let pcm_hash = hash(&first);
    if child {
        assert_eq!(crate::nsf_hifigan_onnx::inference_runs(), before);
        assert_eq!(crate::hnsep_onnx::separation_cache_stats().1, separation);
        assert_eq!(
            pcm_hash,
            std::env::var("HIFISHIFTER_PLUGIN_EXPECT_PCM").unwrap()
        );
        assert_eq!(crate::host_pcm_cache::stats().0, 1);
        println!(
            "ARA_DISK_COLD_PROCESS hit=1 neural_runs=0 HNSEP_runs=0 pcm_exact=true elapsed_ms={}",
            began.elapsed().as_millis()
        );
        return;
    }
    assert!(crate::nsf_hifigan_onnx::inference_runs() > before);
    assert!(crate::hnsep_onnx::separation_cache_stats().1 > separation);
    assert_eq!(crate::host_pcm_cache::stats().1, 1);
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "mixdown::tests::host_pcm::real_model_host_cache_cold_process_and_corruption",
            "--ignored",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("HIFISHIFTER_PLUGIN_CACHE_TEST_PHASE", "warm")
        .env("HIFISHIFTER_PLUGIN_EXPECT_PCM", &pcm_hash)
        .status()
        .unwrap();
    assert!(child.success());
    let path = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "hfsara"))
        .unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[110] ^= 1;
    std::fs::write(&path, bytes).unwrap();
    assert_eq!(
        hash(&render()),
        pcm_hash,
        "损坏磁盘必须miss重建，不能发布坏PCM"
    );
    assert_eq!(crate::host_pcm_cache::stats().1, 2);
    std::fs::remove_dir_all(&dir).unwrap();
    if let Some(previous) = previous_cache_dir {
        std::env::set_var("HIFISHIFTER_PLUGIN_CACHE_DIR", previous);
    } else {
        std::env::remove_var("HIFISHIFTER_PLUGIN_CACHE_DIR");
    }
    println!(
        "ARA_DISK_PARENT corrupt_rebuilt=true stores=2 elapsed_ms={}",
        began.elapsed().as_millis()
    );
}

fn timeline(identity: &str) -> TimelineState {
    let mut tl = super::reuse_test_timeline(identity, "host-pcm-clip", false);
    tl.project_sec = 0.5;
    tl.tracks[0].pitch_analysis_algo = crate::state::PitchAnalysisAlgo::WorldDll;
    tl.tracks[0].compose_enabled = true;
    let entry = tl.params_by_root_track.get_mut(&tl.tracks[0].id).unwrap();
    entry.pitch_orig = vec![69.0; 101];
    entry.pitch_edit = vec![69.0; 101];
    tl
}

fn opts(pitch: bool) -> MixdownOptions {
    MixdownOptions {
        sample_rate: 44_100,
        start_sec: 0.0,
        end_sec: None,
        stretch: StretchAlgorithm::LinearResample,
        apply_pitch_edit: pitch,
        output: OutputSpec::default(),
        quality_preset: QualityPreset::Export,
        cancel_flag: None,
        progress: None,
        cache_stats: None,
        gain_scope: crate::gain::GainScope::AppOwned,
    }
}

fn sources(identity: &str, samples: Vec<f32>) -> HashMap<String, MixdownPcm> {
    HashMap::from([(
        identity.to_string(),
        MixdownPcm::whole(44_100, 2, samples, test_identity()),
    )])
}

fn tone(hz: f64) -> Vec<f32> {
    (0..22_050)
        .flat_map(|i| {
            let phase = 2.0 * std::f64::consts::PI * hz * i as f64 / 44_100.0;
            // Harvest judges a pure sine unvoiced; a voiced test source needs real harmonics.
            let sample = (1..=16)
                .map(|harmonic| (phase * harmonic as f64).sin() * 0.2 / harmonic as f64)
                .sum::<f64>() as f32;
            [sample, sample * 0.6]
        })
        .collect()
}

/// Host PCM goes through the real HiFiGAN/HNSEP and the original parameter gates; breath gain
/// only mixes noise and does not separate again.
// Depends on the onnx-gated `vocoder_ort_session` / `hnsep_onnx`: must vanish entirely in the
// pure-Rust build (`--no-default-features --all-targets`).
#[cfg(feature = "onnx")]
#[test]
#[ignore = "真实CPU模型参数矩阵：显式运行，避免普通回归反复重推理"]
fn real_model_host_hifigan_parameters_preserve_hnsep_and_breath_gain_contracts() {
    crate::vocoder_ort_session::set_runtime_ep_override(Some("cpu".into()));
    crate::hnsep_onnx::clear_separation_cache();
    let identity = "ara://hifigan-parameter-matrix";
    let mut tl = timeline(identity);
    tl.tracks[0].pitch_analysis_algo = crate::state::PitchAnalysisAlgo::NsfHifiganOnnx;
    let root = tl.tracks[0].id.clone();
    {
        let params = tl.params_by_root_track.get_mut(&root).unwrap();
        params.pitch_orig.fill(57.);
        params.pitch_edit.fill(60.);
        params.pitch_edit_user_modified = true;
    }
    let stereo = tone(220.)
        .chunks_exact(2)
        .flat_map(|pair| [pair[0], pair[0]])
        .collect();
    let src = sources(identity, stereo);
    let run = |tl: &TimelineState| render_mixdown_with_pcm(tl, opts(true), &src).unwrap().3;
    let began = std::time::Instant::now();
    let before = crate::hnsep_onnx::separation_cache_stats();
    let plain = run(&tl);
    {
        let p = tl.params_by_root_track.get_mut(&root).unwrap();
        p.extra_curves.insert("breath_gain".into(), vec![2.; 101]);
        p.extra_curves
            .insert("hifigan_tension".into(), vec![80.; 101]);
    }
    assert_eq!(plain, run(&tl), "开关关闭时气声/张力曲线必须被门禁剥离");
    assert_eq!(crate::hnsep_onnx::separation_cache_stats().1, before.1);
    {
        let p = tl.params_by_root_track.get_mut(&root).unwrap();
        p.extra_params.insert("breath_enabled".into(), 1.);
        p.extra_curves.clear();
        p.extra_curves.insert("breath_gain".into(), vec![0.; 101]);
    }
    let harmonic = run(&tl);
    let separated = crate::hnsep_onnx::separation_cache_stats();
    assert_eq!(
        separated.1 - before.1,
        1,
        "两个相同mono平面应共用一次整段分离"
    );
    tl.params_by_root_track
        .get_mut(&root)
        .unwrap()
        .extra_curves
        .insert("breath_gain".into(), vec![2.; 101]);
    let boosted = run(&tl);
    assert_eq!(crate::hnsep_onnx::separation_cache_stats().1, separated.1);
    let mono = src[identity]
        .samples
        .iter()
        .step_by(2)
        .copied()
        .collect::<Vec<_>>();
    let noise = crate::hnsep_onnx::infer_noise_mono("other-owner", &mono, 44100, 1, None).unwrap();
    let max_error = boosted
        .chunks_exact(2)
        .zip(harmonic.chunks_exact(2))
        .zip(noise.iter())
        .map(|((wet, dry), noise)| (wet[0] - dry[0] - 2. * noise).abs())
        .fold(0_f32, f32::max);
    assert!(
        max_error < 2e-5,
        "breath增益必须仅改变噪声混合: {max_error}"
    );
    let diff = |a: &[f32], b: &[f32]| {
        a.iter().zip(b).map(|(a, b)| (a - b).abs()).sum::<f32>() / a.len() as f32
    };
    {
        let p = tl.params_by_root_track.get_mut(&root).unwrap();
        p.extra_curves.insert("breath_gain".into(), vec![0.; 101]);
        p.extra_curves
            .insert("hifigan_tension".into(), vec![75.; 101]);
    }
    let tension = run(&tl);
    let tension_delta = diff(&harmonic, &tension);
    assert!(tension_delta > 1e-4);
    {
        let p = tl.params_by_root_track.get_mut(&root).unwrap();
        p.extra_curves.remove("hifigan_tension");
        p.extra_curves
            .insert("formant_shift_cents".into(), vec![600.; 101]);
    }
    let formant = run(&tl);
    let formant_delta = diff(&harmonic, &formant);
    assert!(formant_delta > 1e-4);
    assert_eq!(
        crate::hnsep_onnx::separation_cache_stats().1,
        separated.1,
        "改张力/共振峰只改变下游合成，HNSEP源stem仍有效"
    );
    assert!(plain
        .iter()
        .chain(&harmonic)
        .chain(&boosted)
        .chain(&tension)
        .chain(&formant)
        .all(|v| v.is_finite()));
    println!("HIFIGAN_HOST_PARAMS elapsed_ms={} HNSEP_runs=1 breath_max_error={max_error:e} tension_mean_delta={tension_delta:e} formant_mean_delta={formant_delta:e}",began.elapsed().as_millis());
}

#[test]
fn nonexistent_identity_renders_exact_host_samples() {
    let tl = timeline("ara://source");
    let src = sources("ara://source", [0.25, -0.125].repeat(22_050));
    let (rate, channels, duration, mix) = render_mixdown_with_pcm(&tl, opts(false), &src).unwrap();
    assert_eq!((rate, channels, duration), (44_100, 2, 0.5));
    assert!(
        mix == [0.25, -0.125].repeat(22_050),
        "逐样本必须来自注入PCM"
    );
}

#[test]
fn missing_host_source_errors_instead_of_silence() {
    let result = render_mixdown_with_pcm(&timeline("ara://missing"), opts(false), &HashMap::new());
    assert!(result.is_err(), "缺少宿主PCM必须失败");
    let err = result.unwrap_err();
    assert!(err.contains("missing host PCM"));
}

#[test]
fn same_identity_uses_each_new_pcm_and_never_file_clip_cache() {
    let tl = timeline("ara://same");
    let stats = Arc::new(MixdownCacheStats::default());
    let mut options = opts(true);
    options.cache_stats = Some(Arc::clone(&stats));
    for value in [0.2, -0.3] {
        let src = sources("ara://same", vec![value; 44_100]);
        let (_, _, _, mix) = render_mixdown_with_pcm(&tl, options.clone(), &src).unwrap();
        assert!(
            mix == vec![value; 44_100],
            "同identity的新PCM必须生效: {value}"
        );
    }
    assert_eq!(stats.snapshot(), (0, 0));
}

#[test]
fn malformed_host_pcm_errors() {
    for (rate, channels, samples) in [
        (0, 2, vec![0.2; 4]),
        (u32::MAX, 2, vec![0.2; 4]),
        (44_100, 0, vec![0.2; 4]),
        (44_100, 3, vec![0.2; 6]),
        (44_100, 2, vec![]),
        (44_100, 2, vec![0.2; 2]),
        (44_100, 2, vec![0.2; 3]),
        (44_100, 2, vec![0.2, f32::NAN, 0.2, 0.2]),
        (44_100, 2, vec![0.2, f32::INFINITY, 0.2, 0.2]),
    ] {
        let src = HashMap::from([(
            "ara://bad".into(),
            MixdownPcm::whole(rate, channels, samples, test_identity()),
        )]);
        assert!(
            render_mixdown_with_pcm(&timeline("ara://bad"), opts(false), &src).is_err(),
            "非法PCM不得被归一化或静音: {rate}/{channels}"
        );
    }
}

#[test]
fn world_pitch_changes_real_pcm_without_source_file() {
    let mut tl = timeline("ara://world");
    let src = sources("ara://world", tone(220.0));
    tl.params_by_root_track
        .get_mut(&tl.tracks[0].id)
        .unwrap()
        .pitch_orig
        .fill(57.0);
    let (_, _, _, dry) = render_mixdown_with_pcm(&tl, opts(false), &src).unwrap();
    tl.params_by_root_track
        .get_mut(&tl.tracks[0].id)
        .unwrap()
        .pitch_edit
        .fill(69.0);
    let (_, _, _, wet) = render_mixdown_with_pcm(&tl, opts(true), &src).unwrap();
    let rms = (wet.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / wet.len() as f64).sqrt();
    let difference = wet
        .iter()
        .zip(&dry)
        .map(|(a, b)| (*a as f64 - *b as f64).abs())
        .sum::<f64>()
        / wet.len() as f64;
    eprintln!("WORLD host oracle: rms={rms:.6}, mean_abs_diff={difference:.6}");
    assert!(rms > 0.02, "WORLD必须产生真实非静音音频");
    assert!(difference > 0.03, "音高编辑必须改变输出");
}

/// With compose off, the original GUI's manual-tuning semantics still apply and must change
/// the WORLD output.
#[test]
fn compose_off_manual_pitch_changes_real_host_pcm() {
    let mut tl = timeline("ara://manual-world");
    tl.tracks[0].compose_enabled = false;
    let entry = tl.params_by_root_track.get_mut(&tl.tracks[0].id).unwrap();
    entry.pitch_orig.fill(57.0);
    entry.pitch_edit.fill(69.0);
    entry.pitch_edit_user_modified = true;
    let src = sources("ara://manual-world", tone(220.0));
    assert!(crate::pitch_editing::does_clip_need_processor_render(
        &tl,
        &tl.clips[0],
        0.0
    ));
    let (_, _, _, dry) = render_mixdown_with_pcm(&tl, opts(false), &src).unwrap();
    let (_, _, _, wet) = render_mixdown_with_pcm(&tl, opts(true), &src).unwrap();
    let rms = (wet.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / wet.len() as f64).sqrt();
    let difference = wet
        .iter()
        .zip(&dry)
        .map(|(a, b)| (*a as f64 - *b as f64).abs())
        .sum::<f64>()
        / wet.len() as f64;
    eprintln!("WORLD compose-off manual oracle: rms={rms:.6}, mean_abs_diff={difference:.6}");
    assert!(rms > 0.02, "手工修音不能静音");
    assert!(difference > 0.03, "compose关闭时手工音高仍须改变音频");
}

#[test]
fn file_entry_keeps_real_file_authority_and_host_never_falls_back() {
    let dir = std::env::temp_dir().join(format!("hfs_host_pcm_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("authority.wav");
    let mut writer = hound::WavWriter::create(
        &path,
        hound::WavSpec {
            channels: 2,
            sample_rate: 44_100,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for sample in [0.15f32, -0.1].repeat(22_050) {
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
    let identity = path.to_string_lossy().to_string();
    let tl = timeline(&identity);
    let (_, _, _, file_mix) = render_mixdown_interleaved(&tl, opts(false)).unwrap();
    assert!(
        file_mix == [0.15, -0.1].repeat(22_050),
        "文件入口必须读取实际WAV"
    );
    let src = sources(&identity, [0.35, -0.2].repeat(22_050));
    let (_, _, _, host_mix) = render_mixdown_with_pcm(&tl, opts(false), &src).unwrap();
    assert!(
        host_mix == [0.35, -0.2].repeat(22_050),
        "宿主入口必须覆盖同identity的实际文件内容"
    );
    assert!(render_mixdown_with_pcm(&tl, opts(false), &HashMap::new()).is_err());
}

/// Regression: the render must not become an error while analysis is not ready. The old code
/// returned `Err` for "pitch edits but empty `pitch_orig`", which escalated into a whole-timeline
/// render failure (silence; seen in Cubase after a split, where the F0 source had been cleared).
///
/// Contract now: when pitch synthesis is needed but no F0 exists, the host PCM passes through
/// unprocessed this time and a re-render after analysis fills it in; no all-zero F0 reaches the
/// vocoder and the whole render does not fail.
#[test]
fn pending_host_pitch_analysis_passes_the_host_pcm_through_instead_of_failing() {
    let mut tl = timeline("ara://pending");
    let entry = tl.params_by_root_track.get_mut(&tl.tracks[0].id).unwrap();
    entry.pitch_orig.clear();
    entry.pitch_edit.fill(81.0);
    let host = tone(440.0);
    let (_, channels, _, out) =
        render_mixdown_with_pcm(&tl, opts(true), &sources("ara://pending", host.clone()))
            .expect("a pending analysis must not fail the whole render");
    assert_eq!(channels, 2);
    assert_eq!(out.len(), host.len(), "the host PCM must keep its length");
    assert!(
        out.iter().any(|value| *value != 0.0),
        "the host PCM must survive the pending-analysis window instead of \
             being rendered from an all-zero F0"
    );
}

#[test]
fn host_formant_processing_does_not_read_or_poison_file_domain() {
    let mut tl = timeline("ara://formant");
    let params = crate::state::ClipFormantMorph {
        enabled: true,
        target_f1_hz: 700.0,
        target_f2_hz: 1500.0,
        strength: 0.7,
    };
    tl.clips[0].formant_morph = Some(params.clone());
    let key = crate::formant_cache::make_formant_cache_key(
        &tl.clips[0].id,
        Path::new("ara://formant"),
        44_100,
        0.0,
        0.5,
        false,
        0,
        true,
        false,
        &params,
    );
    crate::formant_cache::insert_formant_cache_entry(
        key.clone(),
        crate::formant_cache::FormantCacheEntry {
            pcm_stereo: Arc::new(vec![0.8; 44_100]),
            frames: 22_050,
            sample_rate: 44_100,
        },
    );
    let (_, _, _, first) =
        render_mixdown_with_pcm(&tl, opts(false), &sources("ara://formant", tone(440.0))).unwrap();
    let (_, _, _, second) =
        render_mixdown_with_pcm(&tl, opts(false), &sources("ara://formant", tone(220.0))).unwrap();
    assert!(first.iter().any(|x| x.abs() > 0.01));
    assert!(first != second, "宿主PCM变化必须绕过formant文件缓存");
    let mut cache = crate::formant_cache::global_formant_cache().lock().unwrap();
    assert!(
        cache
            .get(&key)
            .unwrap()
            .pcm_stereo
            .iter()
            .all(|x| *x == 0.8),
        "不得回填污染文件域formant缓存"
    );
}

#[test]
fn mono_host_pcm_trims_resamples_and_duplicates_exact_samples() {
    let mut tl = timeline("ara://mono-trim");
    tl.clips[0].source_start_sec = 0.25;
    let mut samples = vec![0.1; 11_025];
    samples.extend(vec![0.25; 22_050]);
    samples.extend(vec![-0.3; 11_025]);
    let src = HashMap::from([(
        "ara://mono-trim".into(),
        MixdownPcm::whole(44_100, 1, samples, test_identity()),
    )]);
    let mut options = opts(false);
    options.sample_rate = 48_000;
    let (rate, channels, duration, mix) = render_mixdown_with_pcm(&tl, options, &src).unwrap();
    assert_eq!(
        (rate, channels, duration, mix.len()),
        (48_000, 2, 0.5, 48_000)
    );
    assert!(
        mix.iter().all(|v| *v == 0.25),
        "源域裁切后重采样与mono复制必须保留实际PCM"
    );
}

#[test]
fn world_host_curves_use_absolute_project_time() {
    let mut tl = timeline("ara://absolute");
    tl.clips[0].start_sec = 1.0;
    tl.project_sec = 1.5;
    let entry = tl.params_by_root_track.get_mut(&tl.tracks[0].id).unwrap();
    entry.pitch_orig = [vec![0.0; 200], vec![57.0; 101]].concat();
    entry.pitch_edit = [vec![0.0; 200], vec![69.0; 101]].concat();
    let src = sources("ara://absolute", tone(220.0));
    let mut dry_options = opts(false);
    dry_options.start_sec = 1.0;
    let (_, _, _, dry) = render_mixdown_with_pcm(&tl, dry_options.clone(), &src).unwrap();
    dry_options.apply_pitch_edit = true;
    let (_, _, _, wet) = render_mixdown_with_pcm(&tl, dry_options, &src).unwrap();
    let difference = wet
        .iter()
        .zip(&dry)
        .map(|(a, b)| (a - b).abs() as f64)
        .sum::<f64>()
        / wet.len() as f64;
    eprintln!("WORLD absolute-time oracle: mean_abs_diff={difference:.6}");
    assert!(difference > 0.03, "只位于项目1.0s之后的曲线必须驱动宿主DSP");
}
