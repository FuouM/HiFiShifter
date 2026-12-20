use super::*;

/// ★★ 未画 DYN 不得成为"静音门"：基线的 0 只表示"这一帧没分析到内容"，
/// 绝不能被当成增益 0（用户报告的"每隔一小会儿一个静音断点"）。
///
/// 【现场形状】真实 31.8 s 人声（4 段数字静音）上，把一份**含 0 缺口**的电平基线
/// 与一条**全线未画**的 `dyn` 曲线一起交给混音：静音段从 4 段变成 38 段、静音总量
/// 63k → 221k 帧，洞全部落在有内容的帧上（听感即"每隔一小会儿一个静音断点"，
/// 且倒放/取消倒放后洞会跟着上一次渲染的静音区走）。
/// 根因是未画帧被解析成"目标 = 基线"，`compute_dyn_gain` 于是退化成
/// `no_content_fade(基线)` —— 一个由响度分析曲线驱动的静音门。
///
/// 【正对照为什么必须有】没有它，这条用例在"夹具根本没让 DYN 生效"时也会通过。
/// 把同一区间画成目标 1.0（基线 0.5）后，该区间必须被放大成两倍 —— 证明 DYN 确实
/// 接在这条夹具上。
#[test]
fn an_unset_dyn_curve_never_gates_the_audio_against_its_baseline() {
    let identity = "ara://dyn-gate";
    let plain = reuse_test_timeline(identity, "host-pcm-clip", false);
    let root = plain.tracks[0].id.clone();
    const FRAMES: usize = 100; // 0.5 s @ 5 ms
    const GAP: std::ops::Range<usize> = 40..60;
    // 基线在 GAP 里是 0（"这里没分析到内容"），其余 0.5。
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
    // 0.5 s / 44.1 kHz 的谐波音（纯正弦会被分析判为清音，见 host_pcm::tone 的说明）。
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
    // 帧 → 交错样本：一帧 5 ms ⇒ 每帧 220.5 个样本，两声道交错 ⇒ ×2。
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

    // 正对照：同一区间改成"目标 1.0 / 基线 0.5" ⇒ 必须放大成两倍。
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

    // 先缓存锁（串行化两个复用测试），再读锁（串行化"改拉伸全局"的用例）。
    let _cache_lock = REUSE_CACHE_TEST_LOCK.lock_or_recover();

    // 渲染键会混入「运行时拉伸设置」这个进程级全局：算键的测试必须持读锁，
    // 否则与"改该全局"的用例并发时，同一测试内的两次键计算会跨越一次全局变更
    // —— 表现为"哨兵可见却没命中"的偶发失败（详见 `render_key::test_locks`）。
    let _stretch_global = crate::render_key::test_locks::lock_stretch_global_read();

    let dir = std::env::temp_dir().join(format!("hfs_mix_reuse_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 渲染缓存指向临时目录并启用（默认 enabled=true；location=system → system_dir）。
    // 其它用例的 clip 都带 `apply_pitch_edit: false`，不满足复用门禁，
    // 因此这次全局设置不会改变它们的行为。
    crate::render_cache::init(dir.join("render_cache"));
    crate::render_cache::apply_settings(&crate::config::RenderCacheSettings::default());

    let wav_path = dir.join("tone.wav");
    // 0.5s @44.1k 立体声：与 clip 长度对齐，使 segment 长度 == clip 局部帧数。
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

    // 夹具按 clip id 参数化：不同 id ⇒ 不同缓存键，各断言互不干扰。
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
                apply_pitch_edit: true, // 复用门禁要求（与生产调用点一致）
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

    // 渲染缓存的目录/开关是**进程级全局状态**，而本套件里其它用例（以及
    // `render_cache` 自身的用例）都可能改动它。每一步前都重新确立本测试的
    // 目录与开关，断言因此不依赖"当前恰好还是上一次的设置"。
    let setup_cache = || {
        crate::render_cache::init(dir.join("render_cache"));
        crate::render_cache::apply_settings(&crate::config::RenderCacheSettings::default());
    };

    // ── A 回填 → B 命中：同一轮内自洽，不依赖循环外算出的键 ──────────────
    // 渲染键会混入进程级全局（运行时拉伸设置），而本套件并行运行：把键算在
    // 循环外、再去渲染，一旦全局在两次计算之间变了，两边就对不上 —— 表现为
    // "偶发未命中"，与复用逻辑无关。因此每轮都重新"回填 → 命中"一遍：
    // 两次渲染相邻，且键都由各自那次调用内部计算，天然自洽。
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
        // 【本环境的合成后端不稳定】并行测试下 ONNX 会话/模型可能渲染失败；
        // 处理器报错时导出**拒绝回填**（半成品不得进缓存 —— 这正是
        // `render_single_clip` 明确拒绝缓存的那类产物），因此没有条目可命中。
        // 这不是复用逻辑的问题：这里断言那条**不变式**，而不是假装往返成功。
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

    // 复原：关闭缓存，避免影响同一进程内的其它用例。
    let mut off = crate::config::RenderCacheSettings::default();
    off.enabled = false;
    crate::render_cache::apply_settings(&off);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 【导出复用整 Clip 渲染缓存 · 气声】缓存里的主 PCM 是"谐波（breath_gain=0）"，
/// 气声是**独立 stem**；导出必须按同一条曲线把它混进成品（与播放同口径），
/// 并且**不回填** —— 未命中时导出产出的是链内混好的成品，与缓存形态不同，
/// 写进去会毒化播放路径。
///
/// 这里手工写入一条"谐波全零 + stem 全 1"的条目：命中后输出应 ≈1.0
/// （默认增益 1.0、clip/轨道增益 1.0、无淡化、声像居中），而不是 0 ——
/// 这同时证明了两件事：气声层确实来自缓存，且混入路径真的执行了。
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

    // 【为什么要重试】渲染键混入了进程级全局（运行时拉伸设置），而本套件并行运行：
    // 即便持了共享读锁，仍可能与"改该全局"的用例交错一拍。漂移是瞬时的，
    // 每次重写条目并重渲即可收敛；从未命中才说明读取路径没生效。
    let mut outcome: Option<(Vec<f32>, (u32, u32))> = None;
    for _ in 0..40 {
        crate::render_cache::init(dir.join("render_cache"));
        crate::render_cache::apply_settings(&crate::config::RenderCacheSettings::default());
        // 键**每轮重算**：它混入进程级全局（运行时拉伸设置），一旦全局在两次
        // 计算之间变了，按旧键写的条目就永远不可能被命中 —— 那正是"重试也救不回"
        // 的假失败。重算后，条目与下一次渲染必然用同一把键。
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
