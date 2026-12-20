use super::HostMidiTimeMap;

/// A fake-host 480 PPQ / 120 BPM take: each source second is `PPQ * BPM / 60` ticks.
/// A formula, not a literal: that value is the one once mistaken for a protocol constant, and
/// the "no such literal in this directory" gate can then scan for the string.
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

fn host_ppq(map: &HostMidiTimeMap, project_sec: f64) -> f64 {
    map.source_sec(project_sec) * ticks_per_source_sec()
}

fn host_project(map: &HostMidiTimeMap, tick: f64) -> f64 {
    map.project_sec(tick / ticks_per_source_sec())
}

/// T2: source -> project -> source round trip within 1e-9 s, over rates 0.5 / 1 / 1.5 / 2 and
/// source starts 0 / 2 / 8 (the old write path was right only at rate 1, source start 0).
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

/// T4: write-back position = `start + (source - source_start) / rate`.
/// Regression: the old `start - source_start / rate + source` matched only at rate 1.
#[test]
fn the_write_position_divides_by_the_playback_rate() {
    let map = map(4.0, 2.0, 1.5);
    assert!(
        (map.project_sec(2.0) - 4.0).abs() <= 1e-12,
        "源起点落在 item 起点"
    );
    assert!((map.project_sec(5.0) - 6.0).abs() <= 1e-12, "(5-2)/1.5 = 2");
    // The old formula gives 4 - 2/1.5 + 5 = 7.666..., a full 1.6 s offset.
    assert!((map.project_sec(5.0) - 7.666_666_666_666_667).abs() > 1.0);
}

/// T3: write-back tick equals read-back tick, determined only by source-domain time.
/// Regression for the constant defect: the old code multiplied `ppq` by a hard-coded value,
/// turning a 0.25 s note into 240 s.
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

/// Reversed take: with a negative rate the domains run opposite ways but one formula holds.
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

/// A misread `rate` degrades to 1.0. Test the function, not the field: degradation happens in
/// `for_take`, which a directly built `map(...)` bypasses.
#[test]
fn a_broken_rate_degrades_to_one() {
    assert_eq!(super::normalised_rate(0.0), 1.0);
    assert_eq!(super::normalised_rate(f64::NAN), 1.0);
    assert_eq!(super::normalised_rate(f64::INFINITY), 1.0);
    assert_eq!(super::normalised_rate(1e-9), 1.0);
    assert_eq!(super::normalised_rate(-1.5), -1.5);
    assert_eq!(super::normalised_rate(0.5), 0.5);
}
