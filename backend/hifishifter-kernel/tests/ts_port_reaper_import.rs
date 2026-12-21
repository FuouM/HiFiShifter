//! The REAPER importers, replayed by the TypeScript port (stage E2): `import_rpp` on a
//! committed project (`fixtures/ts-port/reaper/project.rpp`, with tiny WAVs next to it) and
//! `import_reaper_clipboard` in item mode (pasted onto existing tracks) and track mode.
//!
//! Each step replaces the timeline with the import result and records the skipped files, the
//! beats per bar, the tempo map, the pending pitch offsets (not serialized), a short summary and the blake3 hash of the whole state. The
//! paths under the fixture folder read as `<fixtures>` on both sides, and clipboard texts name
//! media through that placeholder. MIDI clips with an empty take name are called
//! `MIDI <uuid>`; that name reads as `MIDI #auto` before hashing.
//!
//! The TS test (`frontend/src/tsBackend/kernel/interchange/reaper/import.parity.test.ts`)
//! replays the script from the same file and must produce the same results and hashes.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_reaper_import`.

mod ts_port_support;

use hifishifter_kernel::interchange::reaper::import::{
    import_reaper_clipboard, import_rpp, ReaperImportResult,
};
use hifishifter_kernel::state::TimelineState;
use serde_json::{json, Value};
use ts_port_support::{check_trace, fixtures_dir, is_dashed_uuid, runs, seed, Names};

const ITEMS: &str = "<ITEM
POSITION 3
LENGTH 1.5
LOOP 0
FADEIN 1 0.2 0 1 0 0 0
NAME \"pasted vox\"
VOLPAN 0.5 0 1 -1
<SOURCE WAVE
FILE \"<fixtures>/ts-port/reaper/media/vox.wav\"
>
<VOLENV
ACT 1 -1
PT 0 1 0
PT 1 0.5 0
>
<MUTEENV
ACT 1 -1
PT 0 1 1
PT 0.5 0 1
>
<PITCHENV
ACT 1 -1
PT 0 -2 0
>
>
<ENVSEG VOLENV2
SEG_RANGE 3 4.5 0 1.5
PT 3 1 0
PT 4 0.5 0
>
<ENVSEG PANENV2
PT 0.5 0.25 0
>
TRACKSKIP 1 1
<ITEM
POSITION 3.5017
LENGTH 1
PLAYRATE 0.5 1 0 -1 0 0.0025
<SOURCE WAVE
FILE \"<fixtures>/ts-port/reaper/media/stereo.wav\"
>
>
TRACKSKIP 2 1
<ITEM
POSITION 4
LENGTH 2
NAME \"far\"
<SOURCE MIDI
HASDATA 1 960 QN
E 0 90 3c 64
E 960 80 3c 00
>
>
<ITEM
POSITION 4.5
LENGTH 1
<SOURCE WAVE
FILE \"relative.wav\"
>
>
";

const TRACKS: &str = "<TRACK
NAME \"pasted track\"
VOLPAN 2 0.5 -1 -1 1
<ITEM
POSITION 1
LENGTH 1
<SOURCE WAVE
FILE \"<fixtures>/ts-port/reaper/media/stereo.wav\"
>
>
<ITEM
POSITION 2.5
LENGTH 1
<SOURCE MIDI
HASDATA 1 480 QN
E 0 90 3c 64
E 240 b0 01 40
E 240 80 3c 00
>
>
>
<TRACK
NAME child
ISBUS 0 0
>
";

fn clipboard(text: &str, extra: Value) -> Value {
    let mut op = json!({
        "op": "clipboard", "text": text, "asPitchSource": false,
        "playhead": 10.0, "selectedTrackIdx": 0,
        "trackIds": ["track_a", "track_b", "track_c"], "volumes": [1.0, 0.0, 0.5],
        "projectBpm": 90.0, "nextTrackOrder": 3,
    });
    for (k, v) in extra.as_object().unwrap() {
        op[k] = v.clone();
    }
    op
}

fn script() -> Vec<Value> {
    vec![
        json!({"op": "rpp", "file": "ts-port/reaper/project.rpp", "asPitchSource": false}),
        json!({"op": "rpp", "file": "ts-port/reaper/project.rpp", "asPitchSource": true}),
        clipboard(ITEMS, json!({})),
        clipboard(ITEMS, json!({"selectedTrackIdx": 1, "playhead": 0.25})),
        clipboard(ITEMS, json!({"selectedTrackIdx": 7, "asPitchSource": true})),
        clipboard(ITEMS, json!({"trackIds": [], "volumes": []})),
        clipboard(TRACKS, json!({})),
        clipboard(TRACKS, json!({"projectBpm": 0.0, "asPitchSource": true})),
        clipboard("", json!({})),
    ]
}

/// The generated `MIDI <uuid>` names, made stable.
fn normalize(tl: &mut TimelineState) {
    let fix = |name: &mut String| {
        if name.strip_prefix("MIDI ").is_some_and(is_dashed_uuid) {
            *name = "MIDI #auto".to_string();
        }
    };
    for clip in &mut tl.clips {
        fix(&mut clip.name);
        for take in &mut clip.takes {
            fix(&mut take.name);
        }
    }
}

/// Root ids by name: the map is keyed by random ids.
fn roots(tl: &TimelineState, names: &Names) -> Vec<String> {
    let mut roots: Vec<String> = tl
        .params_by_root_track
        .keys()
        .map(|k| names.name(k))
        .collect();
    roots.sort();
    roots
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    let n = |id: &str| names.name(id);
    json!({
        "tracks": tl.tracks.iter().map(|t| format!(
            "{} '{}' parent={:?} vol={} muted={} order={}",
            n(&t.id), t.name, t.parent_id.as_deref().map(n), t.volume, t.muted, t.order,
        )).collect::<Vec<_>>(),
        "clips": tl.clips.iter().map(|c| format!(
            "{} '{}' track={} start={} length={} takes={} muted={} group={}",
            n(&c.id), c.name, n(&c.track_id), c.start_sec, c.length_sec, c.takes.len(), c.muted,
            c.group_id.as_deref().map(n).unwrap_or_default(),
        )).collect::<Vec<_>>(),
        "roots": roots(tl, names),
        "bpm": tl.bpm,
        "project_sec": tl.project_sec,
    })
}

/// The pitch offsets waiting for analysis (`pending_pitch_offset`, which serde skips): length,
/// non-zero runs and the blake3 hash of the f32 LE bytes, per root track.
fn pitch_offsets(tl: &TimelineState) -> Value {
    let mut out = serde_json::Map::new();
    for (root, params) in &tl.params_by_root_track {
        if let Some(values) = &params.pending_pitch_offset {
            let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
            out.insert(
                root.clone(),
                json!({
                    "len": values.len(),
                    "runs": runs(values, 0.0),
                    "blake3": blake3::hash(&bytes).to_hex().to_string(),
                }),
            );
        }
    }
    Value::Object(out)
}

fn record(result: Result<ReaperImportResult, String>, tl: &mut TimelineState) -> Value {
    match result {
        Ok(r) => {
            *tl = r.timeline;
            normalize(tl);
            json!({
                "skipped_files": r.skipped_files,
                "beats_per_bar": r.beats_per_bar,
                "tempo_map": r.tempo_map,
                "pitch_offsets": pitch_offsets(tl),
            })
        }
        Err(error) => json!({ "error": error }),
    }
}

fn run(tl: &mut TimelineState, _names: &Names, op: &Value) -> Value {
    let as_pitch_source = op["asPitchSource"].as_bool().unwrap();
    match op["op"].as_str().unwrap() {
        "rpp" => {
            let path = fixtures_dir().join(op["file"].as_str().unwrap());
            record(import_rpp(&path, as_pitch_source), tl)
        }
        "clipboard" => {
            let dir = fixtures_dir().to_string_lossy().replace('\\', "/");
            let text = op["text"].as_str().unwrap().replace("<fixtures>", &dir);
            let ids: Vec<String> = serde_json::from_value(op["trackIds"].clone()).unwrap();
            let volumes: Vec<f32> = serde_json::from_value(op["volumes"].clone()).unwrap();
            record(
                import_reaper_clipboard(
                    text.as_bytes(),
                    op["playhead"].as_f64().unwrap(),
                    op["selectedTrackIdx"].as_u64().unwrap() as usize,
                    &ids,
                    &volumes,
                    op["projectBpm"].as_f64().unwrap(),
                    op["nextTrackOrder"].as_i64().unwrap() as i32,
                    as_pitch_source,
                ),
                tl,
            )
        }
        other => panic!("unknown op {other}"),
    }
}

#[test]
fn reaper_import_trace_matches_fixture() {
    check_trace("reaper-import.json", script(), seed(), run, summary);
}
