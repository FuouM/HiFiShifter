//! Tempo Map integration parity fixture, shared with the frontend.
//!
//! `tests/fixtures/tempo-map-parity.json` holds hand-written tempo maps and sample times; the
//! expected quarter notes and ticks come from [`TempoTickConverter`]. The frontend test
//! `src/utils/tempoMap/tempoMap.parity.test.ts` reads the same file and checks its own
//! seconds ↔ beats conversion against these values, so the two sides cannot drift apart (a
//! TypeScript engine must match them too). Regenerate after an intended change with
//! `HFS_UPDATE_TEMPO_GOLDENS=1 cargo test -p hifishifter-kernel --test tempo_map_parity`.

use hifishifter_kernel::tempo_integration::TempoTickConverter;
use serde_json::Value;
use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tempo-map-parity.json")
}

#[test]
fn tempo_map_parity_fixture_matches_the_kernel_integration() {
    let path = fixture_path();
    let mut fixture: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("read fixture")).unwrap();
    let ticks_per_beat = fixture["ticksPerBeat"].as_u64().unwrap() as u16;
    let update = std::env::var("HFS_UPDATE_TEMPO_GOLDENS").as_deref() == Ok("1");
    let mut mismatches = Vec::new();
    let mut checked = 0usize;

    for case in fixture["cases"].as_array_mut().unwrap() {
        let name = case["name"].as_str().unwrap().to_string();
        let fallback = case["fallbackBpm"].as_f64().unwrap();
        let points: Vec<(f64, f64)> = case["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    p["positionSec"].as_f64().unwrap(),
                    p["bpm"].as_f64().unwrap(),
                )
            })
            .collect();
        let converter = TempoTickConverter::from_points(points, fallback, ticks_per_beat);
        for sample in case["samples"].as_array_mut().unwrap() {
            let sec = sample["sec"].as_f64().unwrap();
            let qn = converter.sec_to_qn(sec);
            let ticks = converter.sec_to_ticks(sec);
            if update {
                sample["qn"] = serde_json::json!(qn);
                sample["ticks"] = serde_json::json!(ticks);
                continue;
            }
            checked += 1;
            // serde_json's default float parsing is not exact to the last bit; 1e-12 relative is
            // far below anything a beat grid or a tick can show.
            let qn_matches = sample["qn"]
                .as_f64()
                .is_some_and(|expected| (expected - qn).abs() <= 1e-12 * qn.abs().max(1.0));
            if !qn_matches || sample["ticks"].as_u64() != Some(ticks) {
                mismatches.push(format!(
                    "{name} @ {sec}s: fixture qn={} ticks={}, kernel qn={qn} ticks={ticks}",
                    sample["qn"], sample["ticks"]
                ));
            }
        }
    }

    if update {
        let text = serde_json::to_string_pretty(&fixture).unwrap() + "\n";
        std::fs::write(&path, text).expect("write fixture");
        return;
    }
    assert!(
        checked >= 30,
        "only {checked} samples checked; the fixture is broken"
    );
    assert!(
        mismatches.is_empty(),
        "tempo integration changed. If intended, regenerate with HFS_UPDATE_TEMPO_GOLDENS=1 \
         and update the frontend if it no longer matches:\n{}",
        mismatches.join("\n")
    );
}

#[test]
fn a_map_not_starting_at_zero_uses_the_fallback_bpm_before_it() {
    // 60 BPM fallback for the first 2 s (2 QN), then 120 BPM.
    let converter = TempoTickConverter::from_points([(2.0, 120.0)], 60.0, 480);
    assert_eq!(converter.sec_to_qn(2.0), 2.0);
    assert_eq!(converter.sec_to_qn(3.0), 4.0);
    assert_eq!(converter.sec_to_ticks(3.0), 1_920);
}
