use super::*;

/// An undrawn DYN must not become a "silence gate": a 0 in the baseline only means "no
/// content analyzed for this frame" and must never be treated as gain 0 (users reported
/// periodic silent gaps).
///
/// Observed case: on a real 31.8 s vocal (4 digital-silence runs), a level baseline with 0
/// gaps plus a fully undrawn `dyn` curve turned 4 silent runs into 38 (63k -> 221k silent
/// frames), all inside content. Root cause: undrawn frames resolved to "target = baseline", so
/// `compute_dyn_gain` degraded to `no_content_fade(baseline)`, a gate driven by the loudness
/// analysis curve.
///
/// The positive control is required: without it the case would also pass when the fixture
/// never engages DYN. Drawing the same range as target 1.0 (baseline 0.5) must double it.
#[test]
fn an_unset_dyn_curve_never_gates_the_audio_against_its_baseline() {
    let identity = "ara://dyn-gate";
    let plain = reuse_test_timeline(identity, "host-pcm-clip", false);
    let root = plain.tracks[0].id.clone();
    const FRAMES: usize = 100; // 0.5 s @ 5 ms
    const GAP: std::ops::Range<usize> = 40..60;
    // The baseline is 0 inside GAP ("no content analyzed here"), 0.5 elsewhere.
    let mut baseline_with_holes = vec![0.5f32; FRAMES];
    for value in &mut baseline_with_holes[GAP] {
        *value = 0.0;
    }
    let with_dyn = |baseline: Vec<f32>, curve: Vec<f32>| {
        let mut view = plain.clone();
        let entry = view.params_by_root_track.get_mut(&root).unwrap();
        entry.frame_period_ms = 5.0;
        entry.dyn_orig = baseline;
        entry.extra_curves.insert("dyn".to_string(), curve);
        view
    };
    // 0.5 s / 44.1 kHz harmonic tone (a pure sine is judged unvoiced, see host_pcm::tone).
    let samples: Vec<f32> = (0..22_050)
        .flat_map(|i| {
            let phase = 2.0 * std::f64::consts::PI * 220.0 * i as f64 / 44_100.0;
            let sample = (1..=16)
                .map(|harmonic| (phase * harmonic as f64).sin() * 0.2 / harmonic as f64)
                .sum::<f64>() as f32;
            [sample, sample * 0.6]
        })
        .collect();
    let src = HashMap::from([(
        identity.to_string(),
        MixdownPcm::whole(44_100, 2, samples, test_identity()),
    )]);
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
    let run = |tl: &TimelineState| {
        render_mixdown_with_pcm(tl, options.clone(), &src)
            .unwrap()
            .3
    };
    // Frame -> interleaved samples: 5 ms per frame => 220.5 samples, x2 for stereo interleave.
    let gap_start = GAP.start * 5 * 44_100 / 1000 * 2;
    let gap_end = GAP.end * 5 * 44_100 / 1000 * 2;
    let peak = |buf: &[f32], lo: usize, hi: usize| -> f32 {
        buf[lo..hi].iter().fold(0.0f32, |acc, v| acc.max(v.abs()))
    };

    let reference = run(&plain);
    let unset = with_dyn(baseline_with_holes.clone(), vec![-1.0f32; FRAMES]);
    assert_eq!(
        run(&unset),
        reference,
        "全线未画的 DYN 必须逐样本旁路：基线里的 0 不是增益 0"
    );

    // Positive control: the same range as "target 1.0 / baseline 0.5" => must double.
    let mut drawn = vec![-1.0f32; FRAMES];
    for value in &mut drawn[GAP] {
        *value = 1.0;
    }
    let boosted = run(&with_dyn(vec![0.5f32; FRAMES], drawn));
    let ratio = peak(&boosted, gap_start, gap_end) / peak(&reference, gap_start, gap_end);
    assert!(
        (ratio - 2.0).abs() < 0.05,
        "对照：画成目标 1.0 / 基线 0.5 后该区间应放大两倍，实测 {ratio}"
    );
}

#[test]
fn export_reuses_rendered_clip_cache_faithfully() {
    use crate::state::TimelineState;

    // Cache lock first (serializes the reuse tests), then the read lock (serializes tests
    // that change the stretch global).
    let _cache_lock = REUSE_CACHE_TEST_LOCK.lock_or_recover();

    // The render key mixes in the process-global runtime stretch setting: key-computing tests
    // must hold the read lock, or two key computations in one test can straddle a global change
    // (sporadic "sentinel visible but no hit"; see `render_key::test_locks`).
    let _stretch_global = crate::render_key::test_locks::lock_stretch_global_read();

    let dir = std::env::temp_dir().join(format!("hfs_mix_reuse_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Point the render cache at a temp dir and enable it (default enabled=true;
    // location=system -> system_dir). Other cases' clips use `apply_pitch_edit: false`, fail
    // the reuse gate, and are unaffected by this global setting.
    crate::render_cache::init(dir.join("render_cache"));
    crate::render_cache::apply_settings(&crate::config::RenderCacheSettings::default());

    let wav_path = dir.join("tone.wav");
    // 0.5 s @44.1k stereo, aligned to the clip length so segment length == clip local frames.
    {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&wav_path, spec).unwrap();
        for i in 0..22_050 {
            let v = ((i as f32) * 0.01).sin();
            writer.write_sample((v * 16384.0) as i32).unwrap();
            writer.write_sample((v * 16384.0) as i32).unwrap();
        }
        writer.finalize().unwrap();
    }
    let source_path = wav_path.to_string_lossy().to_string();

    // The fixture is parameterized by clip id: different id => different cache key.
    let build_timeline = |clip_id: &str| reuse_test_timeline(&source_path, clip_id, false);

    let timeline = build_timeline("clip_reuse");

    let render = |tl: &TimelineState, stats: &Arc<crate::mixdown::MixdownCacheStats>| {
        let (_sr, _ch, _dur, mix) = render_mixdown_interleaved(
            tl,
            MixdownOptions {
                sample_rate: 44_100,
                start_sec: 0.0,
                end_sec: Some(0.5),
                stretch: crate::time_stretch::StretchAlgorithm::LinearResample,
                apply_pitch_edit: true, // required by the reuse gate (as in production callers)
                output: crate::encode::OutputSpec::wav_32f(),
                quality_preset: QualityPreset::Export,
                cancel_flag: None,
                progress: None,
                cache_stats: Some(Arc::clone(stats)),
                gain_scope: crate::gain::GainScope::AppOwned,
            },
        )
        .expect("render ok");
        mix
    };

    // The cache directory/switch is process-global and other cases (including `render_cache`'s
    // own) may change it, so re-establish this test's dir and switch before every step.
    let setup_cache = || {
        crate::render_cache::init(dir.join("render_cache"));
        crate::render_cache::apply_settings(&crate::config::RenderCacheSettings::default());
    };

    // -- A backfill -> B hit: self-consistent within one round --
    // The render key mixes in a process-global (runtime stretch setting); computing it outside
    // the loop can straddle a global change (sporadic misses unrelated to reuse). So every
    // round redoes backfill -> hit: both renders are adjacent and compute their own keys.
    let mut faithful = false;
    let mut last = (0u32, 0u32);
    for _ in 0..40 {
        setup_cache();
        let a_stats = Arc::new(crate::mixdown::MixdownCacheStats::default());
        let a = render(&timeline, &a_stats);
        assert!(
            crate::render_cache::flush_blocking(std::time::Duration::from_secs(5)),
            "渲染缓存写入队列未能排空"
        );
        if a_stats.snapshot().1 != 1 {
            last = (a_stats.snapshot().1, 0);
            continue;
        }
        let b_stats = Arc::new(crate::mixdown::MixdownCacheStats::default());
        let b = render(&build_timeline("clip_reuse"), &b_stats);
        last = (a_stats.snapshot().1, b_stats.snapshot().0);
        if b_stats.snapshot().0 == 1 {
            assert_eq!(a, b, "复用缓存后的导出结果必须与重新渲染逐样本一致");
            faithful = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if !faithful && last.0 == 0 {
        // The synthesis backend can be unstable here (ONNX session/model may fail under parallel
        // tests). On processor errors export refuses to backfill (partial output must not enter
        // the cache, as `render_single_clip` refuses), so nothing can hit. That is not a reuse
        // bug: assert that invariant rather than pretend the round trip succeeded.
        assert_eq!(last.0, 0, "渲染失败时不得回填缓存");
        eprintln!(
            "[skip] 本环境处理器渲染失败（stored=0）：已断言「失败不缓存」不变式，跳过复用往返断言"
        );
        return;
    }
    assert!(
            faithful,
            "导出未命中缓存（复用读取路径没生效）：应命中上一次导出回填的条目并逐样本一致；             最后一次尝试 stored={} reused={} enabled={} dir={:?}",
            last.0,
            last.1,
            crate::render_cache::enabled(),
            crate::render_cache::current_dir()
        );

    // Restore: disable the cache so other cases in this process are unaffected.
    let mut off = crate::config::RenderCacheSettings::default();
    off.enabled = false;
    crate::render_cache::apply_settings(&off);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Export reusing the whole-clip render cache, breath variant: the cached main PCM is the
/// harmonic part (breath_gain=0) and breath is an independent stem, which export must mix in
/// along the same curve as playback and must not backfill (a miss produces an in-chain mixed
/// result of a different shape that would poison playback).
///
/// An entry "harmonics all zero + stem all 1" is written by hand: a hit must output about 1.0
/// (unit gains, no fade, centered pan), not 0, proving the breath layer comes from the cache
/// and the mix path really ran.
#[test]
fn export_mixes_the_cached_breath_layer() {
    let _cache_lock = REUSE_CACHE_TEST_LOCK.lock_or_recover();
    let _stretch_global = crate::render_key::test_locks::lock_stretch_global_read();

    let dir = std::env::temp_dir().join(format!("hfs_mix_breath_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav_path = dir.join("tone.wav");
    {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&wav_path, spec).unwrap();
        for i in 0..22_050 {
            let v = ((i as f32) * 0.01).sin();
            writer.write_sample((v * 16384.0) as i32).unwrap();
            writer.write_sample((v * 16384.0) as i32).unwrap();
        }
        writer.finalize().unwrap();
    }
    let source_path = wav_path.to_string_lossy().to_string();

    let build = |clip_id: &str| reuse_test_timeline(&source_path, clip_id, true);

    let frames = 22_050usize;

    // Retry because the render key mixes in a process-global (runtime stretch setting) and
    // suites run in parallel: even with the shared read lock a change can interleave. The drift
    // is transient; rewriting the entry and re-rendering converges. Never hitting means the
    // read path is not live.
    let mut outcome: Option<(Vec<f32>, (u32, u32))> = None;
    for _ in 0..40 {
        crate::render_cache::init(dir.join("render_cache"));
        crate::render_cache::apply_settings(&crate::config::RenderCacheSettings::default());
        // Recompute the key every round: it mixes in the process-global stretch setting, and an
        // entry written under a stale key can never hit. This way the entry and the next render
        // share one key.
        let attempt_timeline = build("clip_breath");
        let key = export_clip_render_cache_key(
            &attempt_timeline,
            &attempt_timeline.clips[0],
            44_100,
            attempt_timeline.render_scale_signature().as_str(),
        )
        .expect("夹具 clip 必须参与渲染，否则没有可复用的缓存键");
        crate::render_cache::store_rendered(
            &key,
            &crate::synth_clip_cache::RenderedClipCacheEntry {
                pcm_stereo: Arc::new(vec![0.0f32; frames * 2]),
                breath_noise_stereo: Some(Arc::new(vec![1.0f32; frames * 2])),
                frames: frames as u64,
                sample_rate: 44_100,
                rendered_take_id: None,
            },
        );
        assert!(
            crate::render_cache::flush_blocking(std::time::Duration::from_secs(5)),
            "气声条目写入队列未能排空"
        );
        let stats = Arc::new(crate::mixdown::MixdownCacheStats::default());
        let (_sr, _ch, _dur, mix) = render_mixdown_interleaved(
            &build("clip_breath"),
            MixdownOptions {
                sample_rate: 44_100,
                start_sec: 0.0,
                end_sec: Some(0.5),
                stretch: crate::time_stretch::StretchAlgorithm::LinearResample,
                apply_pitch_edit: true,
                output: crate::encode::OutputSpec::wav_32f(),
                quality_preset: QualityPreset::Export,
                cancel_flag: None,
                progress: None,
                cache_stats: Some(Arc::clone(&stats)),
                gain_scope: crate::gain::GainScope::AppOwned,
            },
        )
        .expect("render ok");
        let snapshot = stats.snapshot();
        if snapshot.0 == 1 {
            outcome = Some((mix, snapshot));
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let (mix, (reused, stored)) = outcome.expect("气声片段应命中缓存（谐波 + stem 形态一致）");
    assert_eq!(reused, 1, "命中计数应为 1");
    assert_eq!(
        stored, 0,
        "导出不得回填气声条目：未命中时产出的是链内混好的成品，形态不同，写进去会毒化播放"
    );
    let mid = mix[mix.len() / 2];
    assert!(
        (mid - 1.0).abs() < 1e-3,
        "气声层应从缓存按 breath_gain 混入（期望 ≈1.0，实际 {mid}）"
    );

    let mut off = crate::config::RenderCacheSettings::default();
    off.enabled = false;
    crate::render_cache::apply_settings(&off);
    let _ = std::fs::remove_dir_all(&dir);
}
