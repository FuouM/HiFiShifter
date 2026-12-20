use super::HostMidiTimeMap;

/// 假宿主的一条 480 PPQ / 120 BPM take：每秒源时间对应
/// `PPQ × BPM / 60` 个 tick。
///
/// 【为什么用公式而不是字面量】这个值正是此前被误当协议常量的那个数。
/// 用公式算出来，既表达"它来自 PPQ × 速度"，也让"这个目录里不得再出现
/// 那个字面量"这条门禁可以真的按字符串扫。
const PPQ: f64 = 480.0;
const BPM: f64 = 120.0;

fn ticks_per_source_sec() -> f64 {
    PPQ * BPM / 60.0
}

fn map(start: f64, source_start: f64, rate: f64) -> HostMidiTimeMap {
    HostMidiTimeMap {
        start_sec: start,
        source_start_sec: source_start,
        rate,
    }
}

/// 宿主的 `MIDI_PPQFromProjTime`：工程时刻 → tick。
fn host_ppq(map: &HostMidiTimeMap, project_sec: f64) -> f64 {
    map.source_sec(project_sec) * ticks_per_source_sec()
}

/// 宿主的 `MIDI_GetProjTimeFromPPQPos`：tick → 工程时刻。
fn host_project(map: &HostMidiTimeMap, tick: f64) -> f64 {
    map.project_sec(tick / ticks_per_source_sec())
}

/// **T2**：源域 → 工程域 → 源域往返，误差 ≤ 1e-9 秒。
///
/// 覆盖 0.5 / 1 / 1.5 / 2 四种速率与 0 / 2 / 8 三种源起点 —— 旧实现的
/// 写路径只在 rate = 1、source_start = 0 时正确，其余组合整体偏移。
#[test]
fn a_source_time_survives_the_round_trip() {
    for rate in [0.5, 1.0, 1.5, 2.0] {
        for source_start in [0.0, 2.0, 8.0] {
            let map = map(4.0, source_start, rate);
            for source in [0.0, 0.25, 1.5, 9.75] {
                let project = map.project_sec(source);
                let back = map.source_sec(project);
                assert!(
                    (back - source).abs() <= 1e-9,
                    "rate {rate} / source_start {source_start} / source {source}: {back}"
                );
            }
        }
    }
}

/// **T4**：写回位置 = `start + (source - source_start) / rate`。
///
/// 【回归】旧实现是 `start - source_start / rate + source`，只在 rate = 1 时
/// 与正确值相等；rate = 1.5 时整段内容偏移。
#[test]
fn the_write_position_divides_by_the_playback_rate() {
    let map = map(4.0, 2.0, 1.5);
    assert!(
        (map.project_sec(2.0) - 4.0).abs() <= 1e-12,
        "源起点落在 item 起点"
    );
    assert!((map.project_sec(5.0) - 6.0).abs() <= 1e-12, "(5-2)/1.5 = 2");
    // 旧公式会给出 4 - 2/1.5 + 5 = 7.666…，即整整 1.6 秒的偏移。
    assert!((map.project_sec(5.0) - 7.666_666_666_666_667).abs() > 1.0);
}

/// **T3**：写回 tick 与读回 tick 逐位相等 —— 而且 tick 只由**源域**时间决定。
///
/// 【回归】它同时钉住那处常量缺陷：旧实现把 `ppq` 再乘一个硬编码值，
/// 于是同一枚 0.25 秒的音符变成 240 秒。
#[test]
fn a_note_keeps_its_tick_at_every_rate() {
    let expected = 0.25 * ticks_per_source_sec();
    for rate in [0.5, 1.0, 1.5, 2.0] {
        for source_start in [0.0, 2.0, 8.0] {
            let map = map(4.0, source_start, rate);
            let written = host_ppq(&map, map.project_sec(0.25));
            assert!(
                (written - expected).abs() <= 1e-9,
                "rate {rate} / source_start {source_start}: {written} != {expected}"
            );
            let read = map.source_sec(host_project(&map, written));
            assert!((read - 0.25).abs() <= 1e-9);
        }
    }
}

/// 倒放 take：速率为负时源域与工程域反向，但两个方向仍是同一个公式。
#[test]
fn a_reversed_take_maps_the_source_backwards() {
    let map = map(10.0, 6.0, -2.0);
    assert!(
        (map.source_sec(10.0) - 6.0).abs() <= 1e-12,
        "item 起点 = 源起点"
    );
    assert!(
        (map.source_sec(11.0) - 4.0).abs() <= 1e-12,
        "往后 1s = 源往前 2s"
    );
    assert!((map.source_sec(map.project_sec(3.0)) - 3.0).abs() <= 1e-12);
}

/// `rate` 读坏时退化成 1.0：写回不该因为一个读坏的速率丢掉整条编辑。
///
/// 【为什么测函数而不是测字段】退化发生在 `for_take` 装配时；直接构造的
/// `map(…)` 绕过它，所以判据必须落在同一个函数上，否则测试证明不了生产路径。
#[test]
fn a_broken_rate_degrades_to_one() {
    assert_eq!(super::normalised_rate(0.0), 1.0);
    assert_eq!(super::normalised_rate(f64::NAN), 1.0);
    assert_eq!(super::normalised_rate(f64::INFINITY), 1.0);
    assert_eq!(super::normalised_rate(1e-9), 1.0);
    assert_eq!(super::normalised_rate(-1.5), -1.5);
    assert_eq!(super::normalised_rate(0.5), 0.5);
}
