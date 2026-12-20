use super::*;

const SR: u32 = 44_100;

fn interleave(pairs: &[[f32; 2]]) -> Vec<f32> {
    let mut v = Vec::with_capacity(pairs.len() * 2);
    for p in pairs {
        v.push(p[0]);
        v.push(p[1]);
    }
    v
}

fn opts() -> DetectOptions {
    DetectOptions::default()
}

#[test]
fn mono_source_is_not_fake_stereo() {
    let pcm = vec![0.1f32, 0.2, 0.3];
    assert_eq!(
        analyze_interleaved(&pcm, 1, SR, &opts()),
        ChannelVerdict::Mono
    );
}

#[test]
fn identical_planes_are_fake_stereo() {
    let pcm = interleave(&[[0.5, 0.5], [-0.25, -0.25], [0.0, 0.0]]);
    assert_eq!(
        analyze_interleaved(&pcm, 2, SR, &opts()),
        ChannelVerdict::FakeStereo
    );
}

#[test]
fn differing_planes_are_true_stereo() {
    let pcm = interleave(&[[0.5, 0.5], [0.5, -0.5]]);
    assert_eq!(
        analyze_interleaved(&pcm, 2, SR, &opts()),
        ChannelVerdict::TrueStereo
    );
}

#[test]
fn tolerance_absorbs_codec_noise() {
    // 有损编码后左右声道可能有 1e-5 级差异。
    let pcm = interleave(&[[0.5, 0.5 + 2e-6], [0.25, 0.25 - 2e-6]]);
    let loose = DetectOptions {
        tolerance: 1e-5,
        ..Default::default()
    };
    assert_eq!(
        analyze_interleaved(&pcm, 2, SR, &loose),
        ChannelVerdict::FakeStereo
    );

    // 同一份数据在更严容差下判为真立体声。
    let strict = DetectOptions {
        tolerance: 1e-7,
        ..Default::default()
    };
    assert_eq!(
        analyze_interleaved(&pcm, 2, SR, &strict),
        ChannelVerdict::TrueStereo
    );
}

#[test]
fn empty_and_degenerate_inputs_are_unknown() {
    assert_eq!(
        analyze_interleaved(&[], 2, SR, &opts()),
        ChannelVerdict::Unknown
    );
    // 尾部残缺（不足一帧）不该 panic。
    assert_eq!(
        analyze_interleaved(&[0.5f32], 2, SR, &opts()),
        ChannelVerdict::Unknown
    );
}

#[test]
fn sampling_checks_the_tail_not_only_the_head() {
    // 4 秒素材，前 3.9 秒完全一致、最后 0.1 秒分叉。
    // 采样必须覆盖尾部，否则会误判为假立体声。
    let frames = SR as usize * 4;
    let mut pcm = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let v = 0.3f32;
        pcm.push(v);
        pcm.push(if i > frames - SR as usize / 10 { -v } else { v });
    }
    assert_eq!(
        analyze_interleaved(&pcm, 2, SR, &opts()),
        ChannelVerdict::TrueStereo
    );
}

#[test]
fn window_count_zero_scans_everything() {
    // 单窗口全量扫描时，中段分叉也必须被发现。
    let frames = SR as usize * 2;
    let mut pcm = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let v = 0.2f32;
        pcm.push(v);
        pcm.push(if i == frames / 2 { -v } else { v });
    }
    let full = DetectOptions {
        window_count: 0,
        ..Default::default()
    };
    assert_eq!(
        analyze_interleaved(&pcm, 2, SR, &full),
        ChannelVerdict::TrueStereo
    );
}

#[test]
fn sample_windows_cover_head_and_tail() {
    let o = DetectOptions {
        window_sec: 0.1,
        window_count: 4,
        tolerance: 1e-6,
        ..Default::default()
    };
    let wins = sample_windows(100_000, SR, &o);
    assert_eq!(wins.len(), 4);
    assert_eq!(wins.first().copied().unwrap().0, 0, "首个窗口必须在起点");
    let (last_start, last_len) = *wins.last().unwrap();
    assert_eq!(last_start + last_len, 100_000, "末个窗口必须右对齐到末尾");
}

#[test]
fn sample_windows_degenerate_cases() {
    // 区间短于一个窗口 → 单窗口全覆盖。
    let o = DetectOptions {
        window_sec: 1.0,
        window_count: 12,
        tolerance: 1e-6,
        ..Default::default()
    };
    assert_eq!(sample_windows(100, SR, &o), vec![(0, 100)]);
    assert!(sample_windows(0, SR, &o).is_empty());
}

#[test]
fn verdict_cache_hit_and_miss() {
    verdict_cache_clear();
    let _cache_guard = verdict_cache_test_lock();
    let base = VerdictKey {
        path: "c:/a/x.wav".into(),
        fingerprint: Some(1234),
        channels: 2,
        sample_rate: SR,
        region_q: None,
        policy_sig: 0xABCD,
    };
    assert!(verdict_cache_get(&base).is_none());
    let fake = VerdictDetail {
        verdict: ChannelVerdict::FakeStereo,
        frames_compared: 100,
        violating_frames: 0,
        max_abs_diff: 0.0,
    };
    verdict_cache_put(base.clone(), fake);
    assert_eq!(verdict_cache_get(&base), Some(fake));
}

#[test]
fn verdict_cache_key_separates_fingerprint_policy_and_region() {
    verdict_cache_clear();
    let _cache_guard = verdict_cache_test_lock();
    let base = VerdictKey {
        path: "c:/a/x.wav".into(),
        fingerprint: Some(1234),
        channels: 2,
        sample_rate: SR,
        region_q: None,
        policy_sig: 1,
    };
    let real = VerdictDetail {
        verdict: ChannelVerdict::TrueStereo,
        frames_compared: 100,
        violating_frames: 9,
        max_abs_diff: 0.7,
    };
    verdict_cache_put(base.clone(), real);

    // 内容指纹变了（文件被替换）→ 必须失效。
    let replaced = VerdictKey {
        fingerprint: Some(999),
        ..base.clone()
    };
    assert!(verdict_cache_get(&replaced).is_none());

    // 策略签名变了（用户改了容差）→ 必须失效。
    let repolicy = VerdictKey {
        policy_sig: 2,
        ..base.clone()
    };
    assert!(verdict_cache_get(&repolicy).is_none());

    // 区间变了 → 必须失效（判定只对给定区间负责）。
    let reregion = VerdictKey {
        region_q: Some((0, 1000)),
        ..base.clone()
    };
    assert!(verdict_cache_get(&reregion).is_none());

    // 原键仍命中。
    assert_eq!(verdict_cache_get(&base), Some(real));
}

#[test]
fn policy_signature_tracks_parameters() {
    let a = DetectOptions::default();
    assert_eq!(a.signature(), a.signature());

    let b = DetectOptions {
        tolerance: 1e-4,
        ..Default::default()
    };
    assert_ne!(a.signature(), b.signature());

    let c = DetectOptions {
        window_count: 3,
        ..Default::default()
    };
    assert_ne!(a.signature(), c.signature());

    let d = DetectOptions {
        window_sec: 0.5,
        ..Default::default()
    };
    assert_ne!(a.signature(), d.signature());
}

#[test]
fn normalized_clamps_out_of_range_values() {
    let wild = DetectOptions {
        window_sec: 999.0,
        window_count: 99_999,
        tolerance: 5.0,
        ..Default::default()
    };
    let n = wild.normalized();
    assert!(n.window_sec <= 5.0 && n.window_sec >= 0.05);
    assert_eq!(n.window_count, 256);
    assert!(n.tolerance <= 1.0);

    let nan = DetectOptions {
        window_sec: f64::NAN,
        window_count: 12,
        tolerance: f32::NAN,
        ..Default::default()
    };
    let n = nan.normalized();
    assert_eq!(n.window_sec, 0.25);
    assert_eq!(
        n.tolerance, DEFAULT_TOLERANCE,
        "非法容差回退到默认值，与策略层同口径"
    );
}

#[test]
fn unknown_verdict_is_not_cached() {
    verdict_cache_clear();
    let _cache_guard = verdict_cache_test_lock();
    let missing = Path::new("C:/definitely/not/here.wav");
    assert_eq!(
        verdict_for_file(missing, None, &opts()),
        ChannelVerdict::Unknown
    );
    assert!(verdict_cache_get(&VerdictKey {
        path: normalize_path_key(missing),
        fingerprint: None,
        channels: 0,
        sample_rate: 0,
        region_q: None,
        policy_sig: opts().signature(),
    })
    .is_none());
}

#[test]
fn quantize_region_is_millisecond_and_none_preserving() {
    assert_eq!(quantize_region(None), None);
    assert_eq!(quantize_region(Some((1.0004, 2.9996))), Some((1000, 3000)));
    // 非有限值不 panic。
    assert_eq!(
        quantize_region(Some((f64::NAN, f64::INFINITY))),
        Some((0, 0))
    );
}

#[test]
fn plan_windows_lands_inside_a_late_region() {
    // 回归（旧实现的核心缺陷）：区间起点远晚于抽样预算时，非 WAV 路径曾
    // 直接放弃（Unknown）。现在窗口必须落在区间**内部**，一个都不能越界。
    let opts = DetectOptions {
        window_sec: 0.25,
        window_count: 12,
        tolerance: 1e-3,
        container_budget_sec: DEFAULT_CONTAINER_BUDGET_SEC,
    };
    let sr = 44_100u32;
    let total = sr as u64 * 300; // 5 分钟
    let start = sr as u64 * 60; // 从第 60 秒开始消费
    let end = sr as u64 * 70;
    let (windows, truncated) = plan_region_windows(start, end, total, total, sr, &opts);

    assert!(!truncated, "预算充足时不得截断");
    assert_eq!(windows.len(), 12, "12 个抽样窗口一个都不能少");
    for (window_start, len) in &windows {
        assert!(
            *window_start >= start,
            "窗口起点 {window_start} 落在区间起点 {start} 之前"
        );
        assert!(
            window_start + *len as u64 <= end,
            "窗口终点 {} 越出区间终点 {end}",
            window_start + *len as u64
        );
    }
    // 首尾都要锚定在区间内：只看开头正是"该判没判"的成因。
    assert_eq!(
        windows.first().unwrap().0,
        start,
        "首个窗口必须锚定区间起点"
    );
    assert_eq!(
        windows.last().unwrap().0 + windows.last().unwrap().1 as u64,
        end,
        "末个窗口必须右对齐到区间终点"
    );
}

#[test]
fn plan_windows_truncates_beyond_the_decode_budget() {
    let opts = DetectOptions {
        window_sec: 0.25,
        window_count: 12,
        tolerance: 1e-3,
        container_budget_sec: 30.0,
    };
    let sr = 44_100u32;
    let total = sr as u64 * 300;
    let budget = sr as u64 * 30;
    // 区间整个落在预算之外：没有窗口可收，且必须报告截断。
    let (windows, truncated) =
        plan_region_windows(sr as u64 * 60, sr as u64 * 70, total, budget, sr, &opts);
    assert!(windows.is_empty(), "预算外的区间不该产出窗口");
    assert!(truncated, "预算外必须报告截断（上层据此不下折叠结论）");

    // 区间横跨预算边界：只收预算内的窗口，仍然报告截断。
    let (windows, truncated) = plan_region_windows(0, total, total, budget, sr, &opts);
    assert!(truncated, "横跨预算边界必须报告截断");
    assert!(!windows.is_empty(), "预算内的窗口仍应被收割");
    for (window_start, len) in &windows {
        assert!(window_start + *len as u64 <= budget, "窗口越出解码预算");
    }
}

#[test]
fn plan_windows_drops_what_the_file_cannot_hold() {
    let opts = DetectOptions::default();
    let sr = 44_100u32;
    // header 声明 100 秒，但只规划到 50 秒：区间超出文件的部分要丢弃。
    let total = sr as u64 * 100;
    let (windows, truncated) =
        plan_region_windows(sr as u64 * 50, sr as u64 * 120, total, u64::MAX, sr, &opts);
    assert!(truncated, "越出文件末尾必须报告截断");
    for (window_start, len) in &windows {
        assert!(
            window_start + *len as u64 <= total,
            "窗口越出文件末尾 {total}"
        );
    }
}

#[test]
fn plan_windows_is_empty_for_a_degenerate_region() {
    let opts = DetectOptions::default();
    let sr = 44_100u32;
    let total = sr as u64 * 10;
    // 起止相同（trim 到零长）→ 没有窗口，且不算"截断"（区间本身是空的）。
    let (windows, truncated) = plan_region_windows(1000, 1000, total, total, sr, &opts);
    assert!(windows.is_empty());
    assert!(!truncated);
}

#[test]
fn incomplete_coverage_never_folds() {
    // 折叠是不可逆的听感损失：覆盖不全时"假立体声"必须降级为"不做结论"。
    let fake = VerdictDetail {
        verdict: ChannelVerdict::FakeStereo,
        frames_compared: 100,
        violating_frames: 0,
        max_abs_diff: 0.0,
    };
    assert_eq!(degrade_incomplete(fake).verdict, ChannelVerdict::Unknown);

    // "真立体声"是安全结论（不折叠），照常下发。
    let real = VerdictDetail {
        verdict: ChannelVerdict::TrueStereo,
        frames_compared: 100,
        violating_frames: 7,
        max_abs_diff: 0.5,
    };
    assert_eq!(degrade_incomplete(real).verdict, ChannelVerdict::TrueStereo);
    // 证据一并保留，便于用户判断要不要放宽容差。
    assert_eq!(degrade_incomplete(real).violating_frames, 7);
}

/// 写入一个临时 WAV（32f，指定声道内容）并返回路径。
fn write_temp_wav(name: &str, sample_rate: u32, frames: &[[f32; 2]]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("hifishifter_stereo_detect_test");
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join(name);
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(&path, spec).expect("create wav");
    for f in frames {
        w.write_sample(f[0]).expect("write l");
        w.write_sample(f[1]).expect("write r");
    }
    w.finalize().expect("finalize wav");
    path
}

/// 仓库自带的非 WAV 夹具（mp3）。相对路径取决于工作目录，因此从
/// `CARGO_MANIFEST_DIR` 反推仓库根，避免夹具"永远找不到"而让测试空跑。
fn demo_mp3() -> Option<std::path::PathBuf> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("third_party/signalsmith-stretch/signalsmith-stretch/web/demo/loop.mp3");
    path.is_file().then_some(path)
}

/// 走**顺序**路径判定（与本模块的生产入口不同：它绕开"优先 seek"的选择逻辑）。
///
/// 存在的意义是给 seek 路径当对照物 —— 只有把两条取数路径摆在一起比，才能
/// 证明"换了取数方式"没有顺带改掉"怎么判"。
fn verdicts_via_sequential_path(
    path: &Path,
    regions: &[Option<(f64, f64)>],
    opts: &DetectOptions,
) -> Vec<VerdictDetail> {
    let header = crate::audio_utils::try_read_audio_header_only(path).expect("probe");
    let sr = header.sample_rate.max(1);
    let total = header.total_frames;
    let budget_frames = ((opts.container_budget_sec * sr as f64).round() as u64).max(1);
    let plan = plan_container_regions(regions, total, budget_frames, sr, opts);
    let decode_limit = plan
        .windows
        .iter()
        .map(|(start, len)| start.saturating_add(*len as u64))
        .max()
        .unwrap_or(0)
        .min(budget_frames) as usize;
    let mut harvested: Vec<Option<(Vec<f32>, u16)>> = vec![None; plan.windows.len()];
    let _ = crate::media::visit_media_audio_windows(
        path,
        None,
        &plan.windows,
        decode_limit,
        &mut |index, pcm, channels, _rate| {
            if let Some(slot) = harvested.get_mut(index) {
                *slot = Some((pcm.to_vec(), channels));
            }
            Ok(())
        },
    );
    aggregate_region_windows(&plan, &harvested, regions.len(), opts.tolerance)
}

#[test]
fn seek_sampling_engages_and_agrees_with_the_sequential_path() {
    // seek 采样是本模块唯一的"换一种取数方式"的优化。它必须能真的跑起来
    //（否则这段代码是死码，长素材的覆盖问题一点没解决），且对同一份窗口
    // 给出与顺序收割**相同的结论**（否则就是把优化变成了行为变更）。
    let Some(path) = demo_mp3() else {
        return;
    };
    verdict_cache_clear();
    let _cache_guard = verdict_cache_test_lock();
    let header = crate::audio_utils::try_read_audio_header_only(&path).expect("probe");
    let sr = header.sample_rate.max(1);
    let total = header.total_frames;
    let total_sec = total as f64 / sr as f64;

    let regions = [None, Some((total_sec * 0.5, total_sec))];
    let opts = DetectOptions::default();
    let budget_frames = ((opts.container_budget_sec * sr as f64).round() as u64).max(1);

    let sequential = verdicts_via_sequential_path(&path, &regions, &opts);
    let by_seek =
        analyze_container_regions_by_seek(&path, &regions, &opts, total, sr, budget_frames);

    let by_seek = by_seek.expect("默认预算下 seek 采样应当可用（mp3 demuxer 支持 seek）");
    for (index, (lhs, rhs)) in by_seek.iter().zip(sequential.iter()).enumerate() {
        assert_eq!(
            lhs.verdict, rhs.verdict,
            "第 {index} 个区间：seek 与顺序路径的结论必须一致"
        );
    }
}

#[test]
fn seek_gives_full_coverage_where_a_tight_sequential_budget_cannot() {
    // 这条钉的是本次改动的**收益**：`container_budget_sec` 的语义从"能看多远"
    // 变成"愿意付多少总解码量"。顺序路径的代价与文件长度成正比，预算一紧就
    // 只能丢窗口 ⇒ 覆盖不完整 ⇒ FakeStereo 被降级成 Unknown（长素材永远折叠
    // 不了）；seek 路径的代价只与窗口数有关，同样的预算下能覆盖到文件结尾。
    let Some(path) = demo_mp3() else {
        return;
    };
    verdict_cache_clear();
    let _cache_guard = verdict_cache_test_lock();
    let header = crate::audio_utils::try_read_audio_header_only(&path).expect("probe");
    let sr = header.sample_rate.max(1);
    let total = header.total_frames;
    let total_sec = total as f64 / sr as f64;

    // 容差拉满 ⇒ 只要覆盖完整就必然判 FakeStereo，于是结论直接反映覆盖率。
    let opts = DetectOptions {
        tolerance: 1.0,
        ..Default::default()
    };
    let window_budget_sec = 12.0 * (opts.window_sec + SEEK_PRIMING_SEC);
    // 预算必须"够 seek 抽完所有窗口、却不够顺序解到文件结尾"。
    let budget_sec = window_budget_sec + 1.0;
    if total_sec <= budget_sec + 2.0 {
        // 素材太短，顺序路径同样能覆盖到结尾：测不出差别，跳过。
        return;
    }
    let opts = DetectOptions {
        container_budget_sec: budget_sec,
        ..opts
    };

    let regions = [None];
    let sequential = verdicts_via_sequential_path(&path, &regions, &opts);
    let by_seek = analyze_container_regions_by_seek(&path, &regions, &opts, total, sr, {
        ((budget_sec * sr as f64).round() as u64).max(1)
    })
    .expect("seek 应当可用");

    assert_eq!(
        by_seek[0].verdict,
        ChannelVerdict::FakeStereo,
        "seek 路径应当在预算内覆盖整文件"
    );
    assert_eq!(
        sequential[0].verdict,
        ChannelVerdict::Unknown,
        "同样的预算下顺序路径覆盖不全，只允许保守结论（这正是改动要解决的问题）"
    );
}

/// 生成一个**长**素材，供"长文件"用例使用。
///
/// # 为什么要自己造，而且特意用非 `.wav` 扩展名
///
/// - 仓库里没有长素材，而拼接 mp3 行不通：每段都自带声明时长的头，探出来的
///   仍是第一段的时长（那样"长"是假的，测试会悄悄退化成空转）。
/// - 造 WAV 内容但**存成 `.bin`**：`.wav` 会走 hound 的按窗口 seek 快路径，
///   那条路径本来就不受预算的位置限制，测不出我们要测的东西；换个扩展名后
///   才会走 Symphonia 的容器路径，也就是真实长素材（mp3/flac/m4a…）走的路。
/// - RIFF 头里的 data 长度是**真实的**，所以探测出的总时长是准的。
///
/// 返回 `(路径, 秒数, 采样率)`。
fn write_long_fake_stereo_wav(secs: usize, sample_rate: u32) -> Option<std::path::PathBuf> {
    let dir = std::env::temp_dir().join("hifishifter_stereo_detect");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("long_fake_stereo_{secs}s_{sample_rate}.bin"));
    if path.is_file() {
        return Some(path);
    }

    let frames = secs * sample_rate as usize;
    let mut data = Vec::with_capacity(frames * 4);
    for i in 0..frames {
        // 两个声道**逐样本相同** ⇒ 真正的假立体声，默认容差下必然判 FakeStereo。
        let phase = (i as f32 / sample_rate as f32) * 2.0 * std::f32::consts::PI * 220.0;
        let sample = (phase.sin() * 0.5 * i16::MAX as f32) as i16;
        data.extend_from_slice(&sample.to_le_bytes());
        data.extend_from_slice(&sample.to_le_bytes());
    }

    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&2u16.to_le_bytes()); // 双声道
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 4).to_le_bytes()); // byte rate
    out.extend_from_slice(&4u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    std::fs::write(&path, out).ok()?;
    Some(path)
}

#[test]
fn a_long_container_folds_under_the_import_budget() {
    // 用户报告的场景：拖入一个**很长的**素材，然后等了好几秒。
    //
    // 改动前，导入路径只有两条烂路：解到文件结尾（数秒等待），或在预算内丢
    // 窗口 ⇒ 覆盖不完整 ⇒ 只敢下发 TrueStereo ⇒ 长素材永远折叠不了。
    // 改动后 seek 采样让代价只随**窗口数**增长，于是同一份导入预算就够覆盖
    // 全长 —— 这条测试把"更慢"与"漏判"两个方向一起钉住。
    const SECS: usize = 90;
    const SR: u32 = 22_050;
    let Some(long) = write_long_fake_stereo_wav(SECS, SR) else {
        eprintln!("[skip] 无法生成长素材 fixture");
        return;
    };
    verdict_cache_clear();
    let _cache_guard = verdict_cache_test_lock();

    let Some(header) = crate::audio_utils::try_read_audio_header_only(&long) else {
        eprintln!("[skip] 生成的长容器探测失败：{}", long.display());
        let _ = std::fs::remove_file(&long);
        return;
    };
    assert_eq!(header.channels, 2, "生成的素材必须是双声道");
    let total_sec = header.total_frames as f64 / header.sample_rate.max(1) as f64;
    assert!(
        (total_sec - SECS as f64).abs() < 1.0,
        "RIFF 头声明的时长必须真实（{total_sec}s ≈ {SECS}s），否则'长'是假的"
    );

    // 默认容差：逐样本相同的两声道 ⇒ 覆盖完整就必然判 FakeStereo。
    let opts = DetectOptions {
        container_budget_sec: IMPORT_CONTAINER_BUDGET_SEC,
        ..Default::default()
    };
    assert!(
        total_sec > opts.container_budget_sec * 2.0,
        "素材必须显著长于导入预算，否则测不出'顺序路径够不着'"
    );

    let regions = [None];
    let budget_frames =
        ((opts.container_budget_sec * header.sample_rate as f64).round() as u64).max(1);

    // ① seek 采样：代价只随窗口数增长 ⇒ 导入预算内覆盖 90 秒全长。
    let by_seek = analyze_container_regions_by_seek(
        &long,
        &regions,
        &opts,
        header.total_frames,
        header.sample_rate,
        budget_frames,
    )
    .expect("长素材也必须能用 seek 采样");
    assert_eq!(
        by_seek[0].verdict,
        ChannelVerdict::FakeStereo,
        "seek 采样必须在导入预算内覆盖长素材全长"
    );

    // ② 对照：同样的预算下顺序路径够不到结尾，只能给出保守结论 —— 这正是
    //    改动前长素材永远折叠不了的原因。
    let sequential = verdicts_via_sequential_path(&long, &regions, &opts);
    assert_eq!(
        sequential[0].verdict,
        ChannelVerdict::Unknown,
        "顺序路径在同样的导入预算下够不到结尾（改动要解决的就是它）"
    );

    // ③ 生产入口（自动选路）必须真的走到 seek，而不是回落。
    let production = analyze_other_container_regions(&long, &regions, &opts);
    assert_eq!(
        production[0].verdict,
        ChannelVerdict::FakeStereo,
        "生产入口必须为长素材选出 seek 路径并给出完整覆盖的结论"
    );

    let _ = std::fs::remove_file(&long);
}

#[test]
fn seek_path_is_abandoned_when_landing_off_target() {
    // 全有或全无闸门的直接体现：落点容差是「请求起点 + 一个窗口长」。这里
    // 不构造真实的错位 seek（那需要伪造容器），只钉住判定落点是否可接受的
    // 那段纯逻辑，防止将来把容差放宽到"总是接受"。
    let window_frames = 11_025u64; // 0.25s @ 44.1kHz
    let start = 441_000u64;
    let align_tolerance = window_frames;

    assert!(
        seek_landing_within_tolerance(start + 1, start, align_tolerance),
        "窗口内落点必须接受"
    );
    assert!(
        seek_landing_within_tolerance(start + align_tolerance, start, align_tolerance),
        "恰好一个窗口长的偏差仍在容差边界内"
    );
    assert!(
        !seek_landing_within_tolerance(start + align_tolerance + 1, start, align_tolerance),
        "超过一个窗口长即视为错位 ⇒ 整条路径作废"
    );
}

#[test]
fn a_truncated_region_does_not_degrade_its_siblings() {
    // 回归：截断标记曾是一个**文件级**标志，回流到该文件所有区间。于是
    // "文件里存在某个读不到的区间"会把同文件的其他区间全部降级成
    // Unknown —— 表现为同一文件里有的 Take 折叠了、有的没有，而判定结果
    // 取决于某个区间和谁被放在同一批里分析（批次边界一变，结论就变）。
    let Some(path) = demo_mp3() else {
        return;
    };
    verdict_cache_clear();
    let _cache_guard = verdict_cache_test_lock();
    let header = crate::audio_utils::try_read_audio_header_only(&path).expect("probe");
    let sr = header.sample_rate;
    let total = header.total_frames;
    let total_sec = total as f64 / sr as f64;
    // 容差拉满 ⇒ 任何差异都判"一致" ⇒ 覆盖完整就必然是 FakeStereo。
    let opts = DetectOptions {
        tolerance: 1.0,
        container_budget_sec: 2.0,
        ..Default::default()
    };

    // 区间 0 完全在预算内（0~1s）；区间 1 远超 2 秒预算 ⇒ 只有它被截断。
    let r0 = Some((0.0, 1.0));
    let r1 = Some((total_sec * 0.8, total_sec * 0.8 + 0.5));

    // 冷缓存：两个区间在**同一次**调用里一起分析（污染只在同批时发生）。
    let both = verdict_for_regions_detailed(&path, &[r0, r1], &opts);
    assert_eq!(
        both[0].verdict,
        ChannelVerdict::FakeStereo,
        "覆盖完整的区间不得因同文件另一个区间被截断而降级"
    );
    assert!(
        both[0].frames_compared > 0,
        "结论必须建立在真实比较过的样本上"
    );
    assert_eq!(
        both[1].verdict,
        ChannelVerdict::Unknown,
        "超出解码预算的区间仍应读作'读不到'"
    );
}

#[test]
fn a_region_is_judged_the_same_whatever_it_is_batched_with() {
    // 更强的性质：一个区间的判定**与批次无关** —— 单独判、和好区间一起判、
    // 和坏区间一起判，都必须得到同一个结论。这条直接钉死"同文件有的折叠
    // 有的没折叠"这类不一致。
    let Some(path) = demo_mp3() else {
        return;
    };
    let header = crate::audio_utils::try_read_audio_header_only(&path).expect("probe");
    let total_sec = header.total_frames as f64 / header.sample_rate as f64;
    let opts = DetectOptions {
        tolerance: 1.0,
        container_budget_sec: 2.0,
        ..Default::default()
    };
    let good = Some((0.0, 1.0));
    let bad = Some((total_sec * 0.8, total_sec * 0.8 + 0.5));

    verdict_cache_clear();
    let _cache_guard = verdict_cache_test_lock();
    let alone = verdict_for_regions_detailed(&path, &[good], &opts)[0].verdict;
    // 每次都清缓存：命中缓存会掩盖批次相关的问题（这正是原 bug 难现的原因）。
    verdict_cache_clear();
    let with_bad = verdict_for_regions_detailed(&path, &[good, bad], &opts)[0].verdict;
    verdict_cache_clear();
    let with_good =
        verdict_for_regions_detailed(&path, &[good, Some((2.0, 3.0))], &opts)[0].verdict;

    assert_eq!(alone, ChannelVerdict::FakeStereo);
    assert_eq!(with_bad, alone, "和读不到的区间同批，结论不得改变");
    assert_eq!(with_good, alone, "和另一个好区间同批，结论不得改变");
}

#[test]
fn every_slice_of_one_fake_stereo_source_folds_together() {
    // 直接映射用户报告的场景：同一文件（mp3）被切成多个 Take，消费区间
    // 各不相同，有的甚至越出文件末尾。它们必须**全部**得出同一结论，
    // 而不是有的折叠有的不折叠。
    let Some(path) = demo_mp3() else {
        return;
    };
    verdict_cache_clear();
    let _cache_guard = verdict_cache_test_lock();
    let header = crate::audio_utils::try_read_audio_header_only(&path).expect("probe");
    let total_sec = header.total_frames as f64 / header.sample_rate as f64;
    // 容差拉满 ⇒ 该文件处处判"一致"，于是覆盖完整的切片都应折叠。
    let opts = DetectOptions {
        tolerance: 1.0,
        ..Default::default()
    };

    let slices = vec![
        Some((0.0, 1.0)),                               // 开头
        Some((total_sec * 0.5, total_sec * 0.5 + 1.0)), // 中段
        Some((total_sec - 1.0, total_sec)),             // 结尾
    ];
    let details = verdict_for_regions_detailed(&path, &slices, &opts);
    for (index, detail) in details.iter().enumerate() {
        assert_eq!(
            detail.verdict,
            ChannelVerdict::FakeStereo,
            "同一假立体声源的第 {index} 个切片结论必须与其他切片一致"
        );
    }
}

#[test]
fn container_region_far_into_the_file_is_still_judged() {
    // 回归（旧实现的核心缺陷）：非 WAV 路径只能看文件头 3 秒，且区间起点
    // 一旦晚于抽样预算就直接 `Unknown` —— 从中段切出来的 Take 在 mp3/flac
    // 源上**永远判不出来**。现在窗口沿整个消费区间铺开，中段同样有结论。
    verdict_cache_clear();
    let _cache_guard = verdict_cache_test_lock();
    let Some(path) = demo_mp3() else {
        return;
    };
    let header = crate::audio_utils::try_read_audio_header_only(&path).expect("probe");
    assert!(header.sample_rate > 0);
    let sr = header.sample_rate as f64;
    let total_sec = header.total_frames as f64 / sr;
    assert!(total_sec > 10.0, "夹具太短，取不到'3 秒预算之外'的区间");

    let opts = DetectOptions::default();
    // 区间整个落在旧预算（0.25 × 12 = 3 秒）之外。
    let region = Some((total_sec * 0.6, (total_sec * 0.7).min(total_sec)));
    let detail = verdict_for_file_detailed(&path, region, &opts);
    assert_ne!(
        detail.verdict,
        ChannelVerdict::Unknown,
        "中段区间必须能得出结论（旧实现会因起点超出 3 秒预算而放弃）"
    );
    assert!(
        detail.frames_compared > 0,
        "结论必须建立在真实比较过的样本上，而不是空转"
    );
}

#[test]
fn container_windows_cover_the_head_and_tail_of_the_region() {
    // 容器路径现在与 WAV 路径共用同一套窗口规划：首尾都锚定在区间内。
    // 只判开头正是"该判没判"的成因（前几秒有立体声 intro、主体是单声道）。
    let Some(path) = demo_mp3() else {
        return;
    };
    let header = crate::audio_utils::try_read_audio_header_only(&path).expect("probe");
    let sr = header.sample_rate;
    let total = header.total_frames;
    let opts = DetectOptions::default();
    let start = total / 3;
    let end = total / 3 * 2;
    let budget = total;
    let (windows, truncated) = plan_region_windows(start, end, total, budget, sr, &opts);
    assert!(!truncated);
    assert_eq!(windows.len(), opts.window_count);
    assert_eq!(windows.first().unwrap().0, start, "首个窗口锚定区间起点");
    let last = windows.last().unwrap();
    assert_eq!(last.0 + last.1 as u64, end, "末个窗口右对齐到区间终点");
}

#[test]
fn wav_file_fake_stereo_is_detected_via_seek_windows() {
    verdict_cache_clear();
    let _cache_guard = verdict_cache_test_lock();
    // 2 秒，远超 12 × 0.25s 的抽样预算 → 走 seek 窗口路径。
    let frames: Vec<[f32; 2]> = (0..SR as usize * 2)
        .map(|i| {
            let v = ((i as f32) * 0.001).sin() * 0.5;
            [v, v]
        })
        .collect();
    let path = write_temp_wav("fake_stereo.wav", SR, &frames);

    assert_eq!(
        verdict_for_file(&path, None, &opts()),
        ChannelVerdict::FakeStereo
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wav_file_true_stereo_is_detected() {
    verdict_cache_clear();
    let _cache_guard = verdict_cache_test_lock();
    let frames: Vec<[f32; 2]> = (0..SR as usize * 2)
        .map(|i| {
            let v = ((i as f32) * 0.001).sin() * 0.5;
            [v, -v]
        })
        .collect();
    let path = write_temp_wav("true_stereo.wav", SR, &frames);

    assert_eq!(
        verdict_for_file(&path, None, &opts()),
        ChannelVerdict::TrueStereo
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wav_verdict_is_memoized_and_region_scoped() {
    verdict_cache_clear();
    let _cache_guard = verdict_cache_test_lock();
    // 前 1 秒一致、后 1 秒分叉。
    let half = SR as usize;
    let frames: Vec<[f32; 2]> = (0..half * 2)
        .map(|i| {
            let v = 0.4f32;
            if i < half {
                [v, v]
            } else {
                [v, -v]
            }
        })
        .collect();
    let path = write_temp_wav("region_scoped.wav", SR, &frames);

    // 只看前 1 秒 → 假立体声。
    assert_eq!(
        verdict_for_file(&path, Some((0.0, 1.0)), &opts()),
        ChannelVerdict::FakeStereo
    );
    // 整个文件 → 真立体声（尾部窗口覆盖到分叉段）。
    assert_eq!(
        verdict_for_file(&path, None, &opts()),
        ChannelVerdict::TrueStereo
    );

    // 记忆生效：同一区间重复查询仍返回首次结论（此处两次调用都命中缓存，
    // 断言的是"结果稳定"而非"重新解码"——后者由 verdict_cache 单测覆盖）。
    assert_eq!(
        verdict_for_file(&path, Some((0.0, 1.0)), &opts()),
        ChannelVerdict::FakeStereo
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn resolve_region_clamps_and_handles_none() {
    // None → 整文件。
    assert_eq!(resolve_region(None, 44_100, SR), (0, 44_100));
    // 越界钳制。
    assert_eq!(resolve_region(Some((-5.0, 1e9)), 44_100, SR), (0, 44_100));
    // 正常区间。
    assert_eq!(
        resolve_region(Some((0.5, 1.0)), 44_100, SR),
        (22_050, 44_100)
    );
    // 反向区间 → 空区间（起点与终点相同），不 panic。
    let (s, e) = resolve_region(Some((2.0, 1.0)), 44_100, SR);
    assert_eq!(s, e);
}
