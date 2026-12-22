//! The VocalShifter project importer, replayed by the TypeScript port (stage E4c): `import_vsp`
//! on the synthetic projects of `fixtures/ts-port/vocalshifter/` (written by `make_inputs.py`,
//! with tiny 16 / 24 / 32-bit and float WAVs and a MIDI file next to them).
//!
//! `main.vshp` covers a Shift-JIS track name, a track mixing algorithms (split in two), linear and
//! non-linear time stretch (one clip per marker segment, cross-faded), a MIDI pitch-reference
//! item, missing / unsupported / out-of-range items, an item without its `Itmp` block, and the
//! Ctrp points folded into `pitch_edit` and the extra curves. The other projects cover a
//! segment past the source end, the synth mode of a shared fallback track, a misaligning junk
//! block, a zero sample rate, the fallbacks and the parse errors.
//!
//! Each step replaces the timeline with the import result and records the skipped files, the
//! beats per bar, a short summary and the blake3 hash of the whole state (waveform previews
//! included, through the takes). The TS test
//! (`frontend/src/tsBackend/kernel/interchange/vocalshifter/import.parity.test.ts`) replays the
//! script and must produce the same results and hashes.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_vocalshifter_import`.

mod ts_port_support;

use hifishifter_kernel::interchange::vocalshifter::import_vsp;
use hifishifter_kernel::state::TimelineState;
use serde_json::{json, Value};
use ts_port_support::{check_trace, fixtures_dir, seed, Names};

fn script() -> Vec<Value> {
    let vsp = |file: &str| json!({"op": "vsp", "file": format!("ts-port/vocalshifter/{file}")});
    vec![
        vsp("main.vshp"),
        json!({"op": "loop", "value": false}),
        vsp("main.vshp"),
        json!({"op": "loop", "value": true}),
        vsp("minimal.vshp"),
        vsp("stretch.vshp"),
        vsp("zero_rate.vshp"),
        vsp("no_project.vshp"),
        vsp("bad_magic.vshp"),
        vsp("short.vshp"),
    ]
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    let n = |id: &str| names.name(id);
    let mut roots: Vec<String> = tl.params_by_root_track.keys().map(|k| n(k)).collect();
    roots.sort();
    json!({
        "tracks": tl.tracks.iter().map(|t| format!(
            "{} '{}' vol={} muted={} solo={} order={} algo={:?} compose={}",
            n(&t.id), t.name, t.volume, t.muted, t.solo, t.order, t.pitch_analysis_algo,
            t.compose_enabled,
        )).collect::<Vec<_>>(),
        "clips": tl.clips.iter().map(|c| format!(
            "{} '{}' track={} start={} length={} rate={} src={}..{} fades={}/{}",
            n(&c.id), c.name, n(&c.track_id), c.start_sec, c.length_sec, c.playback_rate(),
            c.source_start_sec(), c.source_end_sec(), c.fade_in_sec, c.fade_out_sec,
        )).collect::<Vec<_>>(),
        "roots": roots,
        "bpm": tl.bpm,
        "project_sec": tl.project_sec,
    })
}

fn run(tl: &mut TimelineState, _names: &Names, op: &Value) -> Value {
    match op["op"].as_str().unwrap() {
        "vsp" => {
            let path = fixtures_dir().join(op["file"].as_str().unwrap());
            let bytes = std::fs::read(&path).unwrap();
            match import_vsp(&bytes, path.parent().unwrap()) {
                Ok(r) => {
                    *tl = r.timeline;
                    json!({"skipped_files": r.skipped_files, "beats_per_bar": r.beats_per_bar})
                }
                Err(error) => json!({ "error": error }),
            }
        }
        "loop" => {
            hifishifter_kernel::config::set_loop_new_clips_default(op["value"].as_bool().unwrap());
            Value::Null
        }
        other => panic!("unknown op {other}"),
    }
}

#[test]
fn vocalshifter_import_trace_matches_fixture() {
    check_trace("vocalshifter-import.json", script(), seed(), run, summary);
}
