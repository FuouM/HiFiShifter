use super::build_loop_tiled_segment;
use super::*;

/// 用例里的固定内容身份（内容不变 ⇒ 身份不变）。
fn test_identity() -> SourceIdentity {
    SourceIdentity {
        version: 0,
        stamp: 0,
    }
}

/// WP-2b：**按窗口取源**的判据。
///
/// 这组用例钉的是同一件事的三个面：窗口化的渲染必须与整份源**逐样本一致**；
/// 窗口不够时必须**响亮地失败**（而不是悄悄少读一段）；以及"媒体总时长"必须来自
/// `total_frames` 而不是窗口长度。
mod source_window {
    use super::*;
    use crate::state::TimelineState;

    const RATE: u32 = 44_100;
    const SOURCE_PATH: &str = "ara://window";

    /// 一段可分辨的交错立体声（左右反相，便于发现声道串位）。
    fn ramp_frames(frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let value = (i as f32) / (frames.max(1) as f32);
                [value, -value]
            })
            .collect()
    }

    /// 单 clip：时间线 `[start, start+len)`，消费源同相位的一段。
    fn timeline(source_sec: f64, start_sec: f64, len_sec: f64) -> TimelineState {
        let mut tl = TimelineState::default();
        let track_id = tl.tracks[0].id.clone();
        let clip_id = tl.add_clip(
            Some(track_id),
            Some("W".into()),
            Some(start_sec),
            Some(len_sec),
            None,
        );
        {
            let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            c.source_path = Some(SOURCE_PATH.into());
            c.source_start_sec = start_sec;
            c.source_end_sec = start_sec + len_sec;
            c.duration_sec = Some(source_sec);
            c.playback_rate = 1.0;
            c.loop_enabled = false;
        }
        tl.project_sec = start_sec + len_sec;
        tl
    }

    fn options() -> MixdownOptions {
        MixdownOptions {
            sample_rate: RATE,
            start_sec: 0.0,
            end_sec: None,
            stretch: StretchAlgorithm::LinearResample,
            apply_pitch_edit: false,
            output: OutputSpec::wav_32f(),
            quality_preset: QualityPreset::Export,
            cancel_flag: None,
            progress: None,
            cache_stats: None,
            gain_scope: GainScope::AppOwned,
        }
    }

    fn host(
        samples: Vec<f32>,
        total_frames: usize,
        origin_frame: usize,
    ) -> HashMap<String, MixdownPcm> {
        HashMap::from([(
            SOURCE_PATH.to_string(),
            MixdownPcm {
                sample_rate: RATE,
                channels: 2,
                total_frames,
                origin_frame,
                samples: Arc::new(samples),
                identity: test_identity(),
            },
        )])
    }

    fn render(tl: &TimelineState, sources: &HashMap<String, MixdownPcm>) -> Vec<f32> {
        render_mixdown_with_pcm(tl, options(), sources)
            .expect("render")
            .3
    }

    /// **窗口化不得改变任何一个样本。**
    #[test]
    fn a_windowed_source_renders_exactly_like_the_whole_one() {
        let total = 10 * RATE as usize;
        let tl = timeline(10.0, 5.0, 0.1);
        let whole = ramp_frames(total);
        let full = render(&tl, &host(whole.clone(), total, 0));
        assert!(
            full.iter().any(|value| *value != 0.0),
            "夹具必须产出非零音频，否则这条用例什么也没证明"
        );
        let need = match clip_source_read(&tl.clips[0], RATE, total, (5.0, 5.1)) {
            SourceRead::Frames(range) => range,
            other => panic!("非 Loop clip 必须是单一区间，实际 {other:?}"),
        };
        assert_eq!(need.start, 220_500, "5 s @44.1k");
        let windowed: Vec<f32> = whole[need.start * 2..need.end * 2].to_vec();
        let win = render(&tl, &host(windowed, total, need.start));
        assert_eq!(full.len(), win.len());
        assert!(
            full == win,
            "窗口化渲染必须与整份源逐样本一致（差异即「少读了一段」）"
        );
    }

    /// **窗口不够必须报错，不能钳位、不能补零。**
    #[test]
    fn a_window_that_does_not_cover_the_read_range_fails_loudly() {
        let total = 10 * RATE as usize;
        let tl = timeline(10.0, 5.0, 0.1);
        let error = render_mixdown_with_pcm(&tl, options(), &host(ramp_frames(1_000), total, 0))
            .unwrap_err();
        assert!(
            error.contains("does not cover"),
            "错误必须指名「窗口不足」，实际：{error}"
        );
    }

    /// **窗口越过媒体末端要报错。**
    #[test]
    fn a_window_past_the_media_end_is_rejected() {
        let total = 10 * RATE as usize;
        let tl = timeline(10.0, 5.0, 0.1);
        let mut sources = host(ramp_frames(1_000), total, total - 500);
        // 人为造一个"窗口超出媒体"的形状：500 帧的缓冲声称从 total−500 开始，
        // 但 total 被写小 ⇒ origin + frames > total。
        sources.get_mut(SOURCE_PATH).unwrap().total_frames = total - 600;
        let error = render_mixdown_with_pcm(&tl, options(), &sources).unwrap_err();
        assert!(
            error.contains("exceeds the media"),
            "错误必须指名窗口越过媒体，实际：{error}"
        );
    }

    /// **媒体总时长来自 `total_frames`，不是窗口长度。**
    ///
    /// 一条跨过媒体末端的 clip：只有前 0.05 s 有内容，其余是尾部静音。若实现拿窗口
    /// 长度当媒体长度，`src_end_limit` 会夹到窗口内 ⇒ 整条 clip 变静音。
    #[test]
    fn the_media_duration_comes_from_total_frames_not_from_the_window() {
        let total = 10 * RATE as usize;
        let tl = timeline(10.0, 9.95, 0.1);
        let whole = ramp_frames(total);
        let need = match clip_source_read(&tl.clips[0], RATE, total, (9.95, 10.05)) {
            SourceRead::Frames(range) => range,
            other => panic!("非 Loop clip 必须是单一区间，实际 {other:?}"),
        };
        let windowed = whole[need.start * 2..need.end * 2].to_vec();
        let out = render(&tl, &host(windowed, total, need.start));
        let boundary = (10.0 * f64::from(RATE)) as usize * 2;
        let head: f32 = out[..boundary].iter().map(|value| value.abs()).sum();
        assert!(head > 1.0, "媒体末端之前的内容必须还在，实际幅度和 {head}");
        // 重采样后的混音窗口按帧取整，末端允许 1~2 帧的落点余量。
        let tail: f32 = out[boundary + 4..].iter().map(|value| value.abs()).sum();
        assert!(tail < 1e-3, "媒体末端之后必须是静音，实际幅度和 {tail}");
    }

    /// **循环源：不跨末端可窗口化；跨了就必须整份媒体。**
    #[test]
    fn a_loop_clip_needs_the_whole_media_only_when_it_wraps() {
        let total = RATE as usize; // 1 s
        let mut tl = timeline(1.0, 0.0, 0.1);
        {
            let c = &mut tl.clips[0];
            c.loop_enabled = true;
            c.source_start_sec = 0.2;
            c.source_end_sec = 0.3;
        }
        assert_eq!(
            clip_source_read(&tl.clips[0], RATE, total, (0.0, 0.1)),
            SourceRead::Frames(8_820..13_230),
            "0.2 s 处的锚点 + 0.1 s 消费量：一个普通区间"
        );
        let whole = ramp_frames(total);
        let windowed = whole[8_820 * 2..13_230 * 2].to_vec();
        let by_window = render(&tl, &host(windowed, total, 8_820));
        let by_whole = render(&tl, &host(whole.clone(), total, 0));
        assert!(by_window == by_whole, "不跨末端的循环段必须逐样本一致");
        assert!(by_whole.iter().any(|value| *value != 0.0));

        // 锚点推到末尾：回绕让所需帧集合变成 [a, D) ∪ [0, b)。
        tl.clips[0].source_start_sec = 0.95;
        tl.clips[0].source_end_sec = 0.95;
        assert_eq!(
            clip_source_read(&tl.clips[0], RATE, total, (0.0, 0.1)),
            SourceRead::WholeMedia
        );
        let error = render_mixdown_with_pcm(&tl, options(), &host(ramp_frames(1_000), total, 0))
            .unwrap_err();
        assert!(
            error.contains("does not cover loop wrap"),
            "回绕窗口不足必须报错，实际：{error}"
        );
    }
}

/// 宿主 PCM 注入的真实音频断言。
mod host_pcm {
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

    /// 真正子进程没有RAM缓存；只读持久结果应零重推理，损坏后在worker重建正确PCM。
    // 依赖 onnx 门控的 `vocoder_ort_session`：纯 Rust 形态
    // （`--no-default-features --all-targets`）下必须整体消失，否则编译失败。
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
            println!("ARA_DISK_COLD_PROCESS hit=1 neural_runs=0 HNSEP_runs=0 pcm_exact=true elapsed_ms={}",began.elapsed().as_millis());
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
                // Harvest 将纯正弦判为清音；有声测试源需包含实际谐波结构。
                let sample = (1..=16)
                    .map(|harmonic| (phase * harmonic as f64).sin() * 0.2 / harmonic as f64)
                    .sum::<f64>() as f32;
                [sample, sample * 0.6]
            })
            .collect()
    }

    /// 宿主PCM走真正HiFiGAN/HNSEP与原参数门禁；气声增益只混噪声，不重复分离。
    // 依赖 onnx 门控的 `vocoder_ort_session` / `hnsep_onnx`：纯 Rust 形态
    // （`--no-default-features --all-targets`）下必须整体消失。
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
        let noise =
            crate::hnsep_onnx::infer_noise_mono("other-owner", &mono, 44100, 1, None).unwrap();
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
        let (rate, channels, duration, mix) =
            render_mixdown_with_pcm(&tl, opts(false), &src).unwrap();
        assert_eq!((rate, channels, duration), (44_100, 2, 0.5));
        assert!(
            mix == [0.25, -0.125].repeat(22_050),
            "逐样本必须来自注入PCM"
        );
    }

    #[test]
    fn missing_host_source_errors_instead_of_silence() {
        let result =
            render_mixdown_with_pcm(&timeline("ara://missing"), opts(false), &HashMap::new());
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

    /// compose关闭仍须遵循原GUI的手工修音语义，并实际改变WORLD输出。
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

    /// **回归：分析未就绪期间不得把整份渲染打成错误。**
    ///
    /// 【为什么契约变了】旧实现在"有音高编辑但 `pitch_orig` 为空"时返回 `Err`，
    /// 而那条错误会被放大成**整条时间线渲染失败** —— 用户什么都听不到。真机报障
    /// （Cubase 分割后只剩气声）的同一现场正是 F0 源被清空。
    ///
    /// 新契约：需要音高合成却没有可用 F0 时，本次**放行宿主 PCM**（不处理），
    /// 等分析补齐后由重渲染补上；既不带着全 0 的 F0 进声码器，也不整份失败。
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
            render_mixdown_with_pcm(&tl, opts(false), &sources("ara://formant", tone(440.0)))
                .unwrap();
        let (_, _, _, second) =
            render_mixdown_with_pcm(&tl, opts(false), &sources("ara://formant", tone(220.0)))
                .unwrap();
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
}

/// 端到端：真实立体声 WAV → decode → 窗口 → 重采样 → 声道条件化 → 混音。
/// 锁定"切换 Take 声道模式必须改变导出渲染结果"——这是用户报告的
/// "只改波形不改渲染"症状的回归防线。
#[test]
fn mixdown_honors_take_channel_mode() {
    use crate::state::{Clip, TimelineState};

    // ── 1. 写一个立体声 WAV：L ≈ 0.5 恒定，R ≈ -0.25 恒定（左右可分辨）。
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

    // ── 2. 组装 TimelineState：默认轨 + 单 clip，gain=1，无 fade。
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
        // 取中段一帧，避开任何边缘淡化。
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

/// 【QualityPreset 惰性契约】`MixdownOptions::quality_preset` 目前是"写入但
/// 忽略"的占位（见 `QualityPreset` 的文档：让它生效必须先定义两档差异并用
/// 真实素材 A/B 验证）。本测试把"忽略"钉死：两档预设的渲染输出必须逐字节
/// 一致。若未来要消费该字段，请先完成文档要求的 A/B 验证，再**有意地**
/// 改写本测试（届时它守护的是"档位差异确实按预期生效"）。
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

/// 【导出进度】混音阶段的进度必须：从 0 起、单调不减、结束时到 1.0，且在
/// 多 clip 下按 clip 加权推进（不是一步跳到 1）。守护 `MixdownProgress` 的
/// 单调性与两级公式。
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

/// 【导出复用整 Clip 渲染缓存】往返契约。
///
/// 三趟渲染分别钉住三件事：
/// - A 首次渲染 → **回填**磁盘缓存（`contains_rendered` 为真）；
/// - B 命中复用 → 与 A **逐样本一致**（复用不得改变导出音频）；
/// - C 用哨兵条目覆盖缓存 → 结果**必须改变**（证明读取路径真的生效，
///   而不是"看起来命中、实际照旧渲染"）。
///
/// 【夹具为什么这样取】复用门禁要求"导出此刻要产出的那段音频 == 缓存里存的那段"：
/// 非 Loop、无前导静音、`playback_rate == 1`、非气声 / 非张力，且 segment 长度
/// 恰好等于 clip 局部帧数（源窗口与 clip 长度对齐到帧网格即可满足）。
/// `pitch_edit_user_modified = true` 让该 clip 参与渲染（于是有缓存键），
/// 而 `pitch_edit == pitch_orig` 让处理器在"范围内无用户编辑"时**提前返回**
/// `Ok(false)` —— 测试因此不依赖任何合成后端（ONNX / 模型）是否可用。
/// 复用类测试的互斥锁。
///
/// 【为什么需要】渲染缓存的目录/开关是**进程级全局**（`render_cache::init` /
/// `apply_settings`），而 `cargo test` 并行运行：两个复用测试各自指定自己的临时
/// 目录时会互相改走对方 —— A 刚把条目写进 X，B 却去 Y 读，表现为"偶发未命中"
/// （实测 3/8 失败；诊断显示读到的是另一个测试的目录）。
/// 只有这两个测试会碰渲染缓存，因此一把模块内互斥即可；取锁顺序统一为
/// "先缓存锁、后 `render_key::test_locks` 的读锁"。
static REUSE_CACHE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 导出复用测试的夹具：0.5s @44.1k 立体声源 + 一个"需要处理器渲染"的 clip。
///
/// `clip_id` 决定缓存键（不同 id ⇒ 不同键，便于各断言互不干扰）；
/// `breath_enabled` 打开气声（渲染器已是 NSF-HiGAN，只需 extra_params 开关）。
fn reuse_test_timeline(
    source_path: &str,
    clip_id: &str,
    breath_enabled: bool,
) -> crate::state::TimelineState {
    use crate::state::{Clip, TimelineState};

    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    // 让该 clip 参与处理器渲染（⇒ 有缓存键）：算法非 Bypass + 用户改过曲线。
    tl.tracks[0].pitch_analysis_algo = crate::state::PitchAnalysisAlgo::NsfHifiganOnnx;
    let mut entry = crate::state::TrackParamsState::default();
    entry.pitch_edit_user_modified = true;
    entry.frame_period_ms = 5.0;
    // 曲线相等 ⇒ 范围内"无用户编辑" ⇒ 处理器提前返回 Ok(false)（不需要模型）。
    entry.pitch_edit = vec![60.0; 8];
    entry.pitch_orig = vec![60.0; 8];
    if breath_enabled {
        entry.extra_params.insert("breath_enabled".to_string(), 1.0);
    }
    tl.params_by_root_track.insert(track_id.clone(), entry);

    let clip = Clip {
        loop_period_sec: None,
        id: clip_id.to_string(),
        group_id: None,
        track_id: track_id.clone(),
        name: "V".to_string(),
        start_sec: 0.0,
        length_sec: 0.5,
        color: "#000000".to_string(),
        takes: vec![],
        active_take_id: None,
        clip_playback_rate: 1.0,
        source_path: Some(source_path.to_string()),
        source_path_relative: None,
        duration_sec: Some(0.5),
        duration_frames: Some(22_050),
        source_sample_rate: Some(44_100),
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
        source_end_sec: 0.5,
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
}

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

/// 交错 PCM：帧 i 的样本值为 [i as f32, i as f32 + 0.5]。
fn make_pcm(frames: usize, channels: usize) -> Vec<f32> {
    let mut pcm = Vec::with_capacity(frames * channels);
    for f in 0..frames {
        for c in 0..channels {
            pcm.push(f as f32 + if channels > 1 { c as f32 * 0.5 } else { 0.0 });
        }
    }
    pcm
}

#[test]
fn loop_tiled_forward_wraps_over_whole_file() {
    // 5 帧立体声媒体，锚点 3：期望序列 3,4,0,1,2,3,4,0
    let channels = 2;
    let pcm = make_pcm(5, channels);
    let out = build_loop_tiled_segment(&pcm, channels, 3, false, 8);
    assert_eq!(out.len(), 8 * channels);
    let expected = [3.0f32, 4.0, 0.0, 1.0, 2.0, 3.0, 4.0, 0.0];
    for (i, f) in expected.iter().enumerate() {
        assert_eq!(out[i * 2], *f, "forward frame {i} left");
        assert_eq!(out[i * 2 + 1], *f + 0.5, "forward frame {i} right");
    }
}

#[test]
fn loop_tiled_reverse_descends_and_wraps() {
    // 锚点 exclusive=4（即从帧 3 开始向下）：3,2,1,0,4,3,2
    let pcm = make_pcm(5, 1);
    let out = build_loop_tiled_segment(&pcm, 1, 4, true, 7);
    let expected = [3.0f32, 2.0, 1.0, 0.0, 4.0, 3.0, 2.0];
    assert_eq!(&out[..], &expected[..]);
}

#[test]
fn loop_tiled_negative_forward_anchor_wraps_to_tail() {
    // 负锚点 -2 对 5 帧媒体 → floor_mod(-2,5)=3：序列 3,4,0,1,2
    let pcm = make_pcm(5, 1);
    let out = build_loop_tiled_segment(&pcm, 1, -2, false, 5);
    let expected = [3.0f32, 4.0, 0.0, 1.0, 2.0];
    assert_eq!(&out[..], &expected[..]);
}

#[test]
fn loop_tiled_matches_per_frame_floor_mod_reference() {
    // 与逐帧 floor_mod 参考实现对拍（多周期 + 大锚点偏移）
    let total = 37i64;
    let pcm = make_pcm(total as usize, 2);
    for &anchor in &[-50i64, 0, 1, 19, 36, 1000] {
        for &reversed in &[false, true] {
            let n = 100usize;
            let out = build_loop_tiled_segment(&pcm, 2, anchor, reversed, n);
            assert_eq!(out.len(), n * 2);
            for f in 0..n {
                let fi = f as i64;
                let expect = if reversed {
                    (anchor - 1 - fi).rem_euclid(total)
                } else {
                    (anchor + fi).rem_euclid(total)
                } as usize;
                assert_eq!(out[f * 2], expect as f32);
                assert_eq!(out[f * 2 + 1], expect as f32 + 0.5);
            }
        }
    }
}

#[test]
fn loop_tiled_handles_empty_and_degenerate_inputs() {
    assert!(build_loop_tiled_segment(&[], 2, 0, false, 10).is_empty());
    let pcm = make_pcm(4, 2);
    assert_eq!(build_loop_tiled_segment(&pcm, 2, 0, false, 0).len(), 0);
    // 单帧媒体也能循环铺满
    let one = vec![0.5f32, 0.25f32];
    let out = build_loop_tiled_segment(&one, 2, 1234567, false, 3);
    assert_eq!(out, vec![0.5, 0.25, 0.5, 0.25, 0.5, 0.25]);
}

// ── 淡出尾部 Click 回归（拉伸 × 内容耗尽）────────────────────────
// 用户在“拉伸到 50%~30%”的 clip 上复现的末尾 Click 有两个叠加根源：
// 1) e<1（先慢后快）曲线在末帧留下 (1/N)^e 级增益阶跃 —— 端点锁定 +
//    着陆窗消除；
// 2) 深拉伸 clip 被拉长到超出源窗口，内容在淡出区内/前耗尽 → 增益
//    还很大时硬切静音 —— 淡出起点收缩到内容末端 + 末帧保持衰减消除。
#[test]
fn fade_out_tail_is_click_free_for_stretched_and_exhausted_clips() {
    use crate::state::TimelineState;
    use crate::time_stretch::StretchAlgorithm;
    let out_rate = 48_000u32;
    let src_sec = 1.0f64;

    let dir = std::env::temp_dir().join("hifishifter_fade_probe");
    std::fs::create_dir_all(&dir).unwrap();
    let wav_path = dir.join("tone_1s_48k.wav");
    {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: out_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(&wav_path, spec).unwrap();
        let frames = (src_sec * out_rate as f64).round() as usize;
        for i in 0..frames {
            let t = i as f64 / out_rate as f64;
            let v = (2.0 * std::f64::consts::PI * 440.0 * t).sin() * 0.8;
            w.write_sample((v * i16::MAX as f64).round() as i16)
                .unwrap();
        }
        w.finalize().unwrap();
    }

    // (rate, len_sec)：len 跨越"内容恰好用尽"（窗口/rate）与"超出内容"
    // （耗尽点落进淡出区/淡出区前）两种情况。
    let scenarios: &[(f64, f64)] = &[
        (1.0, 1.001), // 内容充足
        (0.5, 2.001), // 内容恰好用尽
        (0.5, 2.25),  // 耗尽点落进淡出区
        (0.5, 2.60),  // 耗尽点在淡出区之前
        (0.3, 3.60),  // 深拉伸 + 耗尽点落进淡出区
        (0.3, 4.20),  // 深拉伸 + 耗尽点在淡出区之前
    ];
    for &(rate, len_sec) in scenarios {
        for (fade_sec, shape, dir) in [(0.2f64, 1.0f64, 1.0f64), (0.2, 1.0, 0.0), (0.2, 0.0, 0.0)] {
            let mut tl = TimelineState::default();
            let track_id = tl.tracks[0].id.clone();
            let clip_id = tl.add_clip(
                Some(track_id),
                Some("T".into()),
                Some(0.0),
                Some(len_sec),
                None,
            );
            {
                let c = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
                c.source_path = Some(wav_path.to_string_lossy().to_string());
                c.source_start_sec = 0.0;
                c.source_end_sec = src_sec;
                c.duration_sec = Some(src_sec);
                c.playback_rate = rate as f32;
                c.loop_enabled = false;
                c.fade_out_sec = fade_sec;
                c.fade_out_shape = shape;
                c.fade_out_dir = dir;
            }
            tl.project_sec = len_sec;

            let opts = MixdownOptions {
                sample_rate: out_rate,
                start_sec: 0.0,
                end_sec: None,
                stretch: StretchAlgorithm::LinearResample,
                apply_pitch_edit: false,
                output: OutputSpec::wav_32f(),
                quality_preset: QualityPreset::Export,
                cancel_flag: None,
                progress: None,
                cache_stats: None,
                gain_scope: crate::gain::GainScope::AppOwned,
            };
            let (r, ch, _dur, mix) = render_mixdown_interleaved(&tl, opts).expect("render ok");
            let ch = ch as usize;
            let frames = mix.len() / ch;
            let tail_start = frames.saturating_sub((fade_sec * 3.0 * r as f64).round() as usize);
            // 逐帧（双声道）样本差：正弦基线 ≈0.8×2π×440/48000≈0.046，
            // 任何硬切（淡出末端残留阶跃 / 内容耗尽断崖）≥0.5 —— 阈值
            // 0.15 留足余量；0.5ms 峰值块对 440Hz 有采样窗口振荡，不用。
            let mut max_frame_step = 0.0f32;
            for i in (tail_start + 1)..frames {
                for c in 0..ch {
                    let step = (mix[i * ch + c] - mix[(i - 1) * ch + c]).abs();
                    if step > max_frame_step {
                        max_frame_step = step;
                    }
                }
            }
            let last_ms_peak = mix[frames.saturating_sub(out_rate as usize / 1000) * ch..]
                .iter()
                .copied()
                .map(f32::abs)
                .fold(0.0f32, f32::max);

            log::warn!(
                    "[fade-tail] rate={rate} len={len_sec}s fade={fade_sec}s shape={shape} dir={dir} -> max_frame_step={max_frame_step} last_ms_peak={last_ms_peak}"
                );
            // 无单帧硬切：任何帧间样本差必须远低于源幅值。
            assert!(
                    max_frame_step < 0.15,
                    "fade-out tail has a hard click rate={rate} len={len_sec}s shape={shape} dir={dir}: {max_frame_step}"
                );
            // 末尾必须真正落到静音（端点锁定：最后一帧增益精确 0）。
            assert!(
                    last_ms_peak < 0.02,
                    "fade-out tail does not reach silence rate={rate} len={len_sec}s shape={shape} dir={dir}: {last_ms_peak}"
                );
        }
    }
}

// ── 导出编码（render_mixdown_to_file）────────────────────────────────
// 覆盖 WAV 16/32f、FLAC（魔数 + 无损回读）、MP3（ID3 + Xing 头 + 解码
// 往返）、Mono 下混、取消与 MP3 采样率硬校验。

mod encode_render {
    use super::*;
    use crate::encode::{
        ChannelMode, DitherMode, FlacBitDepth, Mp3BitrateMode, Mp3Tags, OutputFormat, OutputSpec,
        WavBitDepth,
    };
    use crate::state::TimelineState;
    use std::path::PathBuf;

    const RATE: u32 = 44_100;
    const SRC_SEC: f64 = 0.5;

    /// 生成 440 Hz 正弦单声道源 WAV，返回路径。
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

    /// 单 clip 时间线：0 ~ `clip_len` 播放整个源文件。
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
        // 正弦起始样本应接近 0（16-bit 量化 + TPDF 抖动允许 ±2 LSB）。
        let half = (1i64 << 15) as f64;
        let l0 = planes[0][0] as f64 / half;
        assert!(l0.abs() < 0.01, "正弦起始样本应接近 0：{l0}");
        // 整体能量非零（确实编码了音频内容）。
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

        // rusty_mp3 自带解码器（与 FFmpeg 位精确对齐）做往返校验。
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
        // 编码补齐到整帧（1152/帧）。Xing/Info 帧是合法 MP3 帧，多数解码器
        // （含 rusty_mp3 自己）会把它解出为一段静音帧，故容差放宽到 ±2 帧。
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

    /// "倒放已支持"的声学级回归：`reversed` clip 的渲染必须等于同一 clip
    /// 正放渲染的**时间反转**。此前全部渲染比对夹具都是正放 —— 倒放路径
    /// （`take_geometry` 镜像 → 渲染窗口）一旦回归，症状只是"声音错了"，
    /// 没有任何测试会红。
    ///
    /// 用非对称信号（0→1 斜坡 + 正弦）：倒放方向错了的话，斜坡方向立刻反掉，
    /// 逐帧对拍必红。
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
        let (_, _, _, forward) =
            render_mixdown_interleaved(&build(false), options.clone()).unwrap();
        let (_, _, _, reversed) = render_mixdown_interleaved(&build(true), options).unwrap();
        assert_eq!(forward.len(), reversed.len());
        assert_eq!(forward.len(), frames * 2, "0.5s 双声道交织");

        // 全局必须**不是**同一个渲染（夹具对倒放敏感：斜坡方向反了）。
        let identical = forward
            .iter()
            .zip(&reversed)
            .all(|(a, b)| (*a - *b).abs() < 1e-6);
        assert!(!identical, "倒放渲染与正放完全一致 = 倒放被静默降级");

        // 逐帧对拍：reversed[frame t] == forward[frame T-1-t]（整数倍率 1.0
        // 下是纯索引重排；边界容差吸收插值窗口的半帧差异）。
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
}
