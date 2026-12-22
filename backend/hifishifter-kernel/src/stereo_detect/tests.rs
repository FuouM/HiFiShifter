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
    // Lossy encoding can leave ~1e-5 L/R differences.
    let pcm = interleave(&[[0.5, 0.5 + 2e-6], [0.25, 0.25 - 2e-6]]);
    let loose = DetectOptions {
        tolerance: 1e-5,
        ..Default::default()
    };
    assert_eq!(
        analyze_interleaved(&pcm, 2, SR, &loose),
        ChannelVerdict::FakeStereo
    );

    // The same data is true stereo under a stricter tolerance.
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
    // A truncated tail (less than one frame) must not panic.
    assert_eq!(
        analyze_interleaved(&[0.5f32], 2, SR, &opts()),
        ChannelVerdict::Unknown
    );
}

#[test]
fn sampling_checks_the_tail_not_only_the_head() {
    // 4 s of material: the first 3.9 s identical, the last 0.1 s diverging.
    // Sampling must cover the tail, or it is misjudged as fake stereo.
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
    // In a single full-scan window, a mid-section divergence must still be found.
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
    // Region shorter than one window -> one window covers everything.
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

    // Content fingerprint changed (file replaced) -> must miss.
    let replaced = VerdictKey {
        fingerprint: Some(999),
        ..base.clone()
    };
    assert!(verdict_cache_get(&replaced).is_none());

    // Policy signature changed (user changed tolerance) -> must miss.
    let repolicy = VerdictKey {
        policy_sig: 2,
        ..base.clone()
    };
    assert!(verdict_cache_get(&repolicy).is_none());

    // Region changed -> must miss (a verdict only covers its region).
    let reregion = VerdictKey {
        region_q: Some((0, 1000)),
        ..base.clone()
    };
    assert!(verdict_cache_get(&reregion).is_none());

    // The original key still hits.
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
    // Non-finite values must not panic.
    assert_eq!(
        quantize_region(Some((f64::NAN, f64::INFINITY))),
        Some((0, 0))
    );
}

#[test]
fn plan_windows_lands_inside_a_late_region() {
    // Regression: when the region starts far past the sampling budget the non-WAV path used
    // to give up (Unknown). Windows must now lie inside the region, none out of bounds.
    let opts = DetectOptions {
        window_sec: 0.25,
        window_count: 12,
        tolerance: 1e-3,
        container_budget_sec: DEFAULT_CONTAINER_BUDGET_SEC,
    };
    let sr = 44_100u32;
    let total = sr as u64 * 300; // 5 minutes
    let start = sr as u64 * 60; // consumption starts at second 60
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
    // First and last windows are anchored inside the region (looking only at the start was
    // the cause of missed verdicts).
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
    // Region entirely beyond the budget: no windows, and truncation must be reported.
    let (windows, truncated) =
        plan_region_windows(sr as u64 * 60, sr as u64 * 70, total, budget, sr, &opts);
    assert!(windows.is_empty(), "预算外的区间不该产出窗口");
    assert!(truncated, "预算外必须报告截断（上层据此不下折叠结论）");

    // Region straddles the budget: only in-budget windows, still reported as truncated.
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
    // Header says 100 s but only 50 s is planned: the part beyond the file is dropped.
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
    // Equal start/end (trimmed to zero length) -> no windows, not "truncated" (empty region).
    let (windows, truncated) = plan_region_windows(1000, 1000, total, total, sr, &opts);
    assert!(windows.is_empty());
    assert!(!truncated);
}

#[test]
fn incomplete_coverage_never_folds() {
    // Folding is irreversible: with incomplete coverage "fake stereo" must degrade to Unknown.
    let fake = VerdictDetail {
        verdict: ChannelVerdict::FakeStereo,
        frames_compared: 100,
        violating_frames: 0,
        max_abs_diff: 0.0,
    };
    assert_eq!(degrade_incomplete(fake).verdict, ChannelVerdict::Unknown);

    // "True stereo" is the safe verdict (no fold) and is reported as usual.
    let real = VerdictDetail {
        verdict: ChannelVerdict::TrueStereo,
        frames_compared: 100,
        violating_frames: 7,
        max_abs_diff: 0.5,
    };
    assert_eq!(degrade_incomplete(real).verdict, ChannelVerdict::TrueStereo);
    // Evidence is kept so the user can decide whether to relax the tolerance.
    assert_eq!(degrade_incomplete(real).violating_frames, 7);
}

/// Writes a temporary WAV (32f, given channel content) and returns its path.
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

/// The repo's non-WAV fixture (mp3). Resolved from `CARGO_MANIFEST_DIR` because relative
/// paths depend on the working directory.
fn demo_mp3() -> Option<std::path::PathBuf> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("third_party/signalsmith-stretch/signalsmith-stretch/web/demo/loop.mp3");
    path.is_file().then_some(path)
}

/// Detects via the sequential path (bypassing the "seek first" selection of the production
/// entry). It is the reference for the seek path: comparing both proves that changing how
/// data is fetched did not change how it is judged.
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
    // Seek sampling must really run (not dead code) and give the same verdict as sequential
    // harvesting over the same windows (not a behavior change).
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
    // Pins the benefit: `container_budget_sec` means "total decode amount we pay". Sequential
    // cost scales with file length, so a tight budget drops windows and degrades FakeStereo to
    // Unknown; seek cost depends only on window count and reaches the file end.
    let Some(path) = demo_mp3() else {
        return;
    };
    verdict_cache_clear();
    let _cache_guard = verdict_cache_test_lock();
    let header = crate::audio_utils::try_read_audio_header_only(&path).expect("probe");
    let sr = header.sample_rate.max(1);
    let total = header.total_frames;
    let total_sec = total as f64 / sr as f64;

    // Maxed tolerance => complete coverage always yields FakeStereo, so the verdict reflects
    // coverage directly.
    let opts = DetectOptions {
        tolerance: 1.0,
        ..Default::default()
    };
    let window_budget_sec = 12.0 * (opts.window_sec + SEEK_PRIMING_SEC);
    // The budget must suffice for seek to take all windows but not for sequential decoding to
    // reach the file end.
    let budget_sec = window_budget_sec + 1.0;
    if total_sec <= budget_sec + 2.0 {
        // Material too short: sequential also reaches the end, no difference to test; skip.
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

/// Generates a long fixture for the "long file" cases and returns `(path, seconds, sample_rate)`.
///
/// Built by hand because the repo has no long media and concatenated mp3s keep the first
/// segment's header duration. WAV content is stored as `.bin` so it takes the Symphonia
/// container path (a `.wav` would use hound's seek fast path, which ignores the position
/// budget). The RIFF data length is real, so the probed duration is accurate.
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
        // Both channels identical sample by sample => real fake stereo => FakeStereo.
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
    out.extend_from_slice(&2u16.to_le_bytes()); // stereo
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
    // Scenario: dragging in a very long clip used to wait seconds (decode to the end) or, within
    // budget, drop windows and never fold. Seek sampling makes cost grow with window count only,
    // so the import budget covers the full length; pins both "slower" and "missed verdict".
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

    // Default tolerance: identical channels => complete coverage yields FakeStereo.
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

    // 1) Seek sampling: cost grows with window count only => covers the full 90 s in budget.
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

    // 2) Control: with the same budget the sequential path cannot reach the end and gives
    //    only the conservative verdict.
    let sequential = verdicts_via_sequential_path(&long, &regions, &opts);
    assert_eq!(
        sequential[0].verdict,
        ChannelVerdict::Unknown,
        "顺序路径在同样的导入预算下够不到结尾（改动要解决的就是它）"
    );

    // 3) The production entry (auto path choice) must really use seek, not fall back.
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
    // All-or-nothing gate: landing tolerance is requested start + one window length. A real
    // misplaced seek needs a forged container, so only the pure acceptance logic is pinned
    // (guards against loosening it to "always accept").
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
    // Regression: the truncation flag was file-level and flowed back to every region, so one
    // unreadable region degraded all others of the same file to Unknown (verdicts depended on
    // batch composition).
    let Some(path) = demo_mp3() else {
        return;
    };
    verdict_cache_clear();
    let _cache_guard = verdict_cache_test_lock();
    let header = crate::audio_utils::try_read_audio_header_only(&path).expect("probe");
    let sr = header.sample_rate;
    let total = header.total_frames;
    let total_sec = total as f64 / sr as f64;
    // Maxed tolerance => any difference counts as identical => complete coverage is FakeStereo.
    let opts = DetectOptions {
        tolerance: 1.0,
        container_budget_sec: 2.0,
        ..Default::default()
    };

    // Region 0 is fully within budget (0-1 s); region 1 is far beyond the 2 s budget, so only
    // it is truncated.
    let r0 = Some((0.0, 1.0));
    let r1 = Some((total_sec * 0.8, total_sec * 0.8 + 0.5));

    // Cold cache: both regions analyzed in the same call (contamination only happens in a batch).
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
    // Stronger property: a region's verdict is independent of the batch (alone, with a good
    // region, or with a bad region): same verdict each time.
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
    // Clear the cache every time: a hit would mask batch-dependent problems.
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
    // Reported scenario: one mp3 cut into several takes with different consumed regions, some
    // past the file end. All must reach the same verdict.
    let Some(path) = demo_mp3() else {
        return;
    };
    verdict_cache_clear();
    let _cache_guard = verdict_cache_test_lock();
    let header = crate::audio_utils::try_read_audio_header_only(&path).expect("probe");
    let total_sec = header.total_frames as f64 / header.sample_rate as f64;
    // Maxed tolerance => identical everywhere, so every fully covered slice should fold.
    let opts = DetectOptions {
        tolerance: 1.0,
        ..Default::default()
    };

    let slices = vec![
        Some((0.0, 1.0)),                               // start
        Some((total_sec * 0.5, total_sec * 0.5 + 1.0)), // middle
        Some((total_sec - 1.0, total_sec)),             // end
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
    // Regression: the non-WAV path only saw the first 3 s and returned `Unknown` for regions
    // starting later, so mid-file takes of mp3/flac sources were never decided. Windows now
    // spread over the whole consumed region.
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
    // The region lies entirely beyond the old budget (0.25 x 12 = 3 s).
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
    // The container path shares the WAV window plan: first and last windows are anchored in
    // the region (judging only the start missed stereo-intro + mono-body files).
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
    // 2 s, far beyond the 12 x 0.25 s sampling budget -> takes the seek window path.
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
    // First second identical, last second diverging.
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

    // Only the first second -> fake stereo.
    assert_eq!(
        verdict_for_file(&path, Some((0.0, 1.0)), &opts()),
        ChannelVerdict::FakeStereo
    );
    // Whole file -> true stereo (the tail window covers the diverging part).
    assert_eq!(
        verdict_for_file(&path, None, &opts()),
        ChannelVerdict::TrueStereo
    );

    // Memoization: repeated queries return the first verdict (asserts stability, not
    // re-decoding; the latter is covered by the verdict_cache tests).
    assert_eq!(
        verdict_for_file(&path, Some((0.0, 1.0)), &opts()),
        ChannelVerdict::FakeStereo
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn resolve_region_clamps_and_handles_none() {
    // None -> whole file.
    assert_eq!(resolve_region(None, 44_100, SR), (0, 44_100));
    // Out-of-range clamping.
    assert_eq!(resolve_region(Some((-5.0, 1e9)), 44_100, SR), (0, 44_100));
    // Normal region.
    assert_eq!(
        resolve_region(Some((0.5, 1.0)), 44_100, SR),
        (22_050, 44_100)
    );
    // Reversed region -> empty region (same start and end); must not panic.
    let (s, e) = resolve_region(Some((2.0, 1.0)), 44_100, SR);
    assert_eq!(s, e);
}
