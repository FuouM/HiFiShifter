use super::*;
use crate::state::TempoPointData;

fn point(pos: f64, bpm: f64, num: Option<u32>, den: Option<u32>) -> TempoPointData {
    TempoPointData {
        id: format!("p{pos}"),
        position_sec: pos,
        bpm,
        numerator: num,
        denominator: den,
        scale: None,
    }
}

#[test]
fn grid_step_beats_mirrors_frontend_table() {
    let cases: &[(&str, f64)] = &[
        ("1/1", 4.0),
        ("1/2", 2.0),
        ("1/4", 1.0),
        ("1/8", 0.5),
        ("1/16", 0.25),
        ("1/32", 0.125),
        ("1/64", 0.0625),
        ("1/2d", 3.0),
        ("1/4d", 1.5),
        ("1/8d", 0.75),
        ("1/4t", 2.0 / 3.0),
        ("1/8t", 1.0 / 3.0),
    ];
    for (grid, expect) in cases {
        let got = grid_step_beats(grid).unwrap_or_else(|| panic!("{grid} should parse"));
        assert!((got - expect).abs() < 1e-9, "{grid}: {got} != {expect}");
    }
    assert!(grid_step_beats("bogus").is_none());
}

#[test]
fn constant_tempo_schedule_clicks_every_beat_with_bar_accents() {
    // 120 BPM、4/4：每拍 0.5s 一个响点，44100 Hz 下重音落在每小节首。
    let segs = build_tempo_segments(120.0, None, 4, 4, 6.0);
    let clicks = build_click_schedule(&segs, 1.0, 44100, 3.0, 0.0);
    assert_eq!(clicks.len(), 7); // 0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0
    let accents: Vec<usize> = clicks
        .iter()
        .enumerate()
        .filter(|(_, c)| c.accent)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(accents, vec![0, 4]);
    assert_eq!(clicks[0].frame, 0);
    assert_eq!(clicks[1].frame, 22050);
}

#[test]
fn grid_subdivision_accent_only_at_bar_starts() {
    // 1/8 网格：每半拍一响；4/4 下重音仅与小节首重合。
    let segs = build_tempo_segments(120.0, None, 4, 4, 6.0);
    let clicks = build_click_schedule(&segs, 0.5, 44100, 4.0, 0.0);
    assert_eq!(clicks.len(), 17); // 拍 0, 0.5 … 8.0（含终点 4.0s 处的小节首）
    let accents: Vec<usize> = clicks
        .iter()
        .enumerate()
        .filter(|(_, c)| c.accent)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(accents, vec![0, 8, 16]); // 拍 0、4、8
}

#[test]
fn triplet_grid_bar_start_coincides_every_six_clicks() {
    // 1/4t（每 2/3 拍一响）+ 4/4：5s 覆盖三个小节 → 第 0、6、12 响为重音。
    let segs = build_tempo_segments(120.0, None, 4, 4, 6.0);
    let clicks = build_click_schedule(&segs, 2.0 / 3.0, 44100, 5.0, 0.0);
    let accents: Vec<usize> = clicks
        .iter()
        .enumerate()
        .filter(|(_, c)| c.accent)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(accents, vec![0, 6, 12]);
}

#[test]
fn tempo_map_integration_and_time_signature_change_realigns_bars() {
    // 0-2s: 120 BPM（4/4）；2s 起 60 BPM（3/4）。
    // 段起点（2s）本身是小节线（3/4 域锚）。
    let map = vec![
        point(0.0, 120.0, Some(4), Some(4)),
        point(2.0, 60.0, Some(3), Some(4)),
    ];
    let segs = build_tempo_segments(120.0, Some(&map), 4, 4, 6.0);
    assert_eq!(segs.len(), 2);
    assert!((segs[1].start_sec - 2.0).abs() < 1e-9);
    assert!((segs[1].sec_per_beat - 1.0).abs() < 1e-9);
    let clicks = build_click_schedule(&segs, 1.0, 1000, 6.0, 0.0);
    let accent_times: Vec<f64> = clicks
        .iter()
        .filter(|c| c.accent)
        .map(|c| c.frame as f64 / 1000.0)
        .collect();
    // 4/4 域重音拍 0（0s）；3/4 域锚 2s → 重音 2s、5s。
    assert_eq!(accent_times, vec![0.0, 2.0, 5.0]);
}

#[test]
fn bpm_only_change_point_realigns_clicks_and_is_a_bar_line() {
    // 仅变速、拍号不变的变化点同样**逐段局部重对齐**：
    // - 变化点 1.3s 本身就是一条小节线（段起点）→ 重音；
    // - 之后网格从 1.3s 起按新 BPM 局部等距，而不是继续全局拍域格点。
    let map = vec![
        point(0.0, 120.0, Some(4), Some(4)),
        point(1.3, 60.0, Some(4), Some(4)),
    ];
    let segs = build_tempo_segments(120.0, Some(&map), 4, 4, 6.0);
    assert_eq!(segs.len(), 2);
    let clicks = build_click_schedule(&segs, 1.0, 1000, 4.0, 0.0);
    let times: Vec<f64> = clicks.iter().map(|c| c.frame as f64 / 1000.0).collect();
    // 段 1：0、0.5、1.0；段 2：从 1.3s 起每秒一响（局部对齐）。
    assert_eq!(times, vec![0.0, 0.5, 1.0, 1.3, 2.3, 3.3]);
    let accent_times: Vec<f64> = clicks
        .iter()
        .filter(|c| c.accent)
        .map(|c| c.frame as f64 / 1000.0)
        .collect();
    // 重音：0s（段1 拍0）、1.3s（段起点 = 小节线；段2 下一小节线在
    // 1.3 + 4×1.0 = 5.3s，超出本例时长）。
    assert_eq!(accent_times, vec![0.0, 1.3]);
}

#[test]
fn time_signature_carry_from_previous_point() {
    // 7/8（bpb 3.5）之后的点拍号为 null → 跟随前点（carry）。
    let map = vec![
        point(0.0, 120.0, Some(7), Some(8)),
        point(1.0, 120.0, None, None),
    ];
    let segs = build_tempo_segments(120.0, Some(&map), 4, 4, 5.0);
    assert!((segs[1].beats_per_bar - 3.5).abs() < 1e-9);
    // 1/8 网格（0.5 拍）下与 3.5 拍小节线重合的格点：
    // 0s、1.0s（段起点）、2.75s（段2 第二小节线：1.0 + 3.5×0.5）。
    let clicks = build_click_schedule(&segs, 0.5, 1000, 4.0, 0.0);
    let accent_times: Vec<f64> = clicks
        .iter()
        .filter(|c| c.accent)
        .map(|c| c.frame as f64 / 1000.0)
        .collect();
    assert_eq!(accent_times, vec![0.0, 1.0, 2.75]);
}

#[test]
fn swing_offsets_weak_lines_only() {
    // Swing 50%：弱网格奇数格右移 (50/100)×0.5×step×spb = 125ms
    // （120 BPM、step 1 拍）；小节线（重音）永不偏移。
    let segs = build_tempo_segments(120.0, None, 4, 4, 6.0);
    let clicks = build_click_schedule(&segs, 1.0, 44100, 2.0, 50.0);
    let frames: Vec<i64> = clicks.iter().map(|c| c.frame as i64).collect();
    // k=0: 0；k=1: (0.5+0.125)×44100 = 27562.5 → 27563；
    // k=2: 44100；k=3: 1.625×44100 = 71662.5 → 71663；k=4: 88200（重音）。
    assert_eq!(frames[0], 0);
    assert_eq!(frames[1], 27563);
    assert_eq!(frames[2], 44100);
    assert_eq!(frames[3], 71663);
    assert_eq!(frames[4], 88200);
    assert!(clicks[0].accent);
    assert!(clicks[4].accent);
    assert!(!clicks[1].accent);
}

#[test]
fn bar_only_mode_clicks_on_bar_starts() {
    let segs = build_tempo_segments(120.0, None, 4, 4, 6.0);
    let clicks = build_click_schedule(&segs, 0.0, 44100, 3.0, 0.0);
    assert_eq!(clicks.len(), 2); // 0s、2s
    assert!(clicks.iter().all(|c| c.accent));
}

#[test]
fn bar_only_mode_realigns_at_every_change_point() {
    // 仅小节首模式：BPM-only 变化点（1.3s）同样是一条小节线。
    let map = vec![
        point(0.0, 120.0, Some(4), Some(4)),
        point(1.3, 60.0, Some(4), Some(4)),
    ];
    let segs = build_tempo_segments(120.0, Some(&map), 4, 4, 6.0);
    let clicks = build_click_schedule(&segs, 0.0, 1000, 6.0, 0.0);
    let times: Vec<f64> = clicks.iter().map(|c| c.frame as f64 / 1000.0).collect();
    // 段1 长 1.3s、不足一个 2s 小节 → 只有段起点 0s；段2 小节线从
    // 1.3s 起每 4s 一条：1.3、5.3（重对齐后不再落在全局 4.0/6.0 格点）。
    assert_eq!(times, vec![0.0, 1.3, 5.3]);
    assert!(clicks.iter().all(|c| c.accent));
}

#[test]
fn bar_lines_off_the_weak_grid_are_still_clicked() {
    // 工程拍号 7/8 无 Tempo Map：与时间标尺（buildTempoGridLines 无 Map
    // 分支）一致，小节步长 = 分子 7 拍。1/4 网格只落在整数拍上；
    // 3.5s（7 拍 @120BPM）不在其上，但它是标尺画出的小节线 → 节拍器
    // 必须在该处发声并标记重音。
    let segs = build_tempo_segments(120.0, None, 7, 8, 6.0);
    assert!((segs[0].beats_per_bar - 7.0).abs() < 1e-9);
    let clicks = build_click_schedule(&segs, 1.0, 1000, 4.0, 0.0);
    let accent_frames: Vec<u64> = clicks
        .iter()
        .filter(|c| c.accent)
        .map(|c| c.frame)
        .collect();
    // 小节线：0、3.5s。
    assert_eq!(accent_frames, vec![0, 3500]);
}

#[test]
fn swing_does_not_double_hit_bar_starts() {
    // 3/4 工程 + Swing 50%：k=3 的弱线与小节线重合。重合弱线不得施加
    // Swing 偏移，否则同一小节首出现"偏移的弱响 + 未偏移的小节响"
    // 相距约 125ms 的双击。
    let segs = build_tempo_segments(120.0, None, 3, 4, 6.0);
    let clicks = build_click_schedule(&segs, 1.0, 44100, 4.0, 50.0);
    // 唯一重合点：1.5s（第 1 小节首 = 3 拍）。重合弱线不再偏移，
    // 与未偏移小节线同帧合并 → 附近只能有一个响点帧。
    let bar_start = (1.5f64 * 44100.0).round() as u64;
    let near: Vec<&MetronomeClick> = clicks
        .iter()
        .filter(|c| (c.frame as f64 - bar_start as f64).abs() < 4410.0)
        .collect();
    assert_eq!(near.len(), 1, "bar start must not double-hit: {near:?}");
    assert!(near[0].accent);
    // Swing 仍然作用于普通奇数弱格：k=1（0.625s）。
    let k1 = (0.625f64 * 44100.0).round() as u64;
    assert!(clicks.iter().any(|c| c.frame == k1 && !c.accent));
}

#[test]
fn schedule_swap_clears_stale_voices_no_overlap() {
    // 用户报告的场景：播放中（或停止后）更换响点表（拍号/BPM/Tempo Map
    // 变化 → store_schedule），随后从回退的位置继续/再次播放——
    // 旧表的残留尾音必须被整体清空，绝不能与新表的响点叠加。
    let metro = MetronomeRt::new();
    metro.store_config(&MetronomeConfig {
        enabled: true,
        gain: 0.5,
        accent_enabled: true,
        sound: MetronomeSound::Click,
    });
    let mut voices = MetronomeVoices::default();
    let segs = build_tempo_segments(120.0, None, 4, 4, 6.0);

    // 表 A：120 BPM 4/4，每拍一响（0.5s = 22050 帧 @44.1kHz）。
    metro.store_schedule(Arc::new(build_click_schedule(&segs, 1.0, 44100, 60.0, 0.0)));
    let gen_a = metro.generation();

    // 播放推进到 4000 帧：块 [0,1024) 起振 frame 0 的 click（尾音到 ~4876）。
    let mut scratch = vec![0.0f32; 2048];
    voices.mix(&mut scratch, &metro, 0, 1024, 44100);
    assert!(
        scratch.iter().any(|v| v.abs() > 0.0),
        "block 0 should click"
    );
    assert_eq!(voices.active.len(), 1);
    let stale_end = voices.active[0].end_frame;
    assert!(stale_end > 4000, "voice must still be ringing at 4000");

    // 前进到 [3072, 4096)：旧尾音仍在池中、仍在发声。
    for start in [1024u64, 2048, 3072] {
        voices.mix(&mut scratch, &metro, start, start + 1024, 44100);
    }
    assert_eq!(voices.active.len(), 1, "tail still ringing");

    // 换表（拍号/BPM 变化 → store_schedule，generation +1）+ 位置回退到
    // [3072, 4096) 重播：旧尾音必须被清空，该块没有任何 click 能量
    // （新表的下一个响点在 22050 帧，远在本块之外）。
    metro.store_schedule(Arc::new(build_click_schedule(&segs, 1.0, 44100, 60.0, 0.0)));
    assert_eq!(metro.generation(), gen_a + 1);
    scratch.fill(0.0);
    voices.mix(&mut scratch, &metro, 3072, 4096, 44100);
    assert!(
        scratch.iter().all(|v| v.abs() == 0.0),
        "stale voice must be cleared on schedule swap (no old+new overlap)"
    );
    assert!(voices.active.is_empty());
}

#[test]
fn rewind_recovering_same_click_spawns_only_once() {
    // 播放头回跳（seek 回退 / 循环回跳）后同一帧区间被重新覆盖：
    // 同一响点帧只允许起振一次，绝不叠加第二份。
    let metro = MetronomeRt::new();
    metro.store_config(&MetronomeConfig {
        enabled: true,
        gain: 0.5,
        accent_enabled: true,
        sound: MetronomeSound::Click,
    });
    let mut voices = MetronomeVoices::default();
    let segs = build_tempo_segments(120.0, None, 4, 4, 6.0);
    metro.store_schedule(Arc::new(build_click_schedule(&segs, 1.0, 44100, 60.0, 0.0)));

    let mut scratch = vec![0.0f32; 4096];
    // 块 [21000, 25000)：起振 22050 的 click。
    voices.mix(&mut scratch, &metro, 21000, 25000, 44100);
    assert_eq!(voices.active.len(), 1);

    // 回跳重播同一区间（位置不前进）：不得再起振第二个 voice。
    voices.mix(&mut scratch, &metro, 21000, 25000, 44100);
    assert_eq!(
        voices.active.len(),
        1,
        "same click frame must not spawn a second overlapping voice"
    );
}

/// 换表后旧表必须仍被**发布侧**持有。
///
/// 【为什么值得一条测试】`ArcSwap::store` 等价于 `drop(swap(v))` —— 用它换表
/// 会在发布线程上立刻丢掉旧表，而此刻音频回调仍持有旧表（它要等到下一个块
/// 才发现世代变了）。于是回调成了最后一个持有者，数万条的响点表就在实时
/// 线程上析构。这条断言钉住"发布侧多留一份"这个修复。
#[test]
fn store_schedule_keeps_the_previous_table_alive() {
    let metro = MetronomeRt::new();
    let first: Arc<Vec<MetronomeClick>> = Arc::new(Vec::new());

    metro.store_schedule(first.clone());
    assert_eq!(
        Arc::strong_count(&first),
        2,
        "换入后：ArcSwap 一份 + 调用方一份"
    );

    // 再换一次表：旧表仍应被暂存区持有（keep = 2），不得在发布线程上被释放。
    metro.store_schedule(Arc::new(Vec::new()));
    assert_eq!(
        Arc::strong_count(&first),
        2,
        "被换下的旧表必须仍被暂存区持有，否则析构会落到实时线程上"
    );
}
