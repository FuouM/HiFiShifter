//! The metronome replayed by the TypeScript port (stage F4): tempo segments, click tables (grids,
//! swing, bars only, odd meters, tempo maps) and the sound of the clicks. The TS test is
//! `frontend/src/tsBackend/kernel/metronome.parity.test.ts`. Regenerate with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_metronome`.

mod ts_port_support;

use hifishifter_kernel::metronome::*;
use hifishifter_kernel::state::TempoPointData;
use serde_json::{json, Value};
use std::sync::Arc;
use ts_port_support::check_fixture;

fn point(sec: f64, bpm: f64, meter: Option<(u32, u32)>) -> Value {
    json!({"id": format!("t{sec}"), "positionSec": sec, "bpm": bpm,
           "numerator": meter.map(|m| m.0), "denominator": meter.map(|m| m.1), "scale": null})
}

fn schedules() -> Vec<Value> {
    let map = json!([
        point(4.0, 90.0, None),
        point(0.0, 120.0, Some((7, 8))),
        point(4.0000001, 200.0, None),
        point(6.5, 2000.0, Some((3, 4))),
        point(99.0, 60.0, None),
    ]);
    let late = json!([point(1.25, 100.0, Some((5, 4)))]);
    let cases = [
        (120.0, Value::Null, 4, "1/4", 0.0, 6.0),
        (97.3, Value::Null, 7, "1/8t", 60.0, 5.0),
        (5.0, Value::Null, 0, "1/16d", 100.0, 13.0),
        (120.0, map.clone(), 4, "1/4", 30.0, 8.0),
        (120.0, map, 4, "bar", 30.0, 8.0),
        (130.0, late, 3, "1/2", 0.0, 7.5),
        (120.0, json!([]), 4, "1/4", 0.0, 3.0),
        (120.0, Value::Null, 4, "nonsense", 0.0, 3.0),
        (120.0, Value::Null, 4, "1/4", 0.0, 0.0),
    ];
    cases
        .into_iter()
        .map(|(bpm, tempo_map, beats, grid, swing, sec)| {
            let points: Option<Vec<TempoPointData>> =
                serde_json::from_value(tempo_map.clone()).unwrap();
            let segments = build_tempo_segments(bpm, points.as_deref(), beats, 4, sec);
            let step = if grid == "bar" {
                0.0
            } else {
                grid_step_beats(grid).unwrap_or(1.0)
            };
            let clicks = build_click_schedule(&segments, step, 44_100, sec, swing);
            json!({
                "bpm": bpm, "tempoMap": tempo_map, "beatsPerBar": beats, "grid": grid,
                "swing": swing, "sec": sec, "step": step,
                "clicks": clicks.iter().map(|c| json!([c.frame, c.accent])).collect::<Vec<_>>(),
            })
        })
        .collect()
}

/// Two clicks of every sound, the second while the first still rings, every 7th sample.
fn sounds() -> Vec<Value> {
    let sounds = [
        ("click", MetronomeSound::Click),
        ("woodblock", MetronomeSound::Woodblock),
        ("beep", MetronomeSound::Beep),
    ];
    let mut out = Vec::new();
    for (name, sound) in sounds {
        for accent_enabled in [true, false] {
            let metro = MetronomeRt::new();
            metro.store_config(&MetronomeConfig {
                enabled: true,
                gain: 0.7,
                accent_enabled,
                sound,
            });
            let clicks = [(100, true), (900, false)];
            metro.store_schedule(Arc::new(
                clicks
                    .iter()
                    .map(|&(frame, accent)| MetronomeClick { frame, accent })
                    .collect(),
            ));
            let mut samples = vec![0.0f32; 2 * 4096];
            MetronomeVoices::default().mix(&mut samples, &metro, 0, 4096, 44_100);
            let left: Vec<f32> = samples.iter().step_by(14).copied().collect();
            out.push(json!({"sound": name, "accent": accent_enabled, "left": left}));
        }
    }
    out
}

#[test]
fn metronome_matches_fixture() {
    check_fixture(
        "metronome.json",
        &json!({"schedules": schedules(), "sounds": sounds()}),
    );
}
