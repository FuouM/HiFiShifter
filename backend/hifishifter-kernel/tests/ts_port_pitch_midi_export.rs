//! Pitch-curve MIDI export, replayed by the TypeScript port (stage G6b): `export_pitch_to_midi`
//! (the conductor track from the tempo map or the request's fallbacks, one track per entry with
//! notes split by span and stable semitones, pitch bends, sub-track cent and degree offsets,
//! name-only tracks for unreadable entries, the clip fallback for pitch-reference clips and the
//! `no_pitch_data` refusal) on the seed timeline after scripted pitch, tempo-map and track edits.
//!
//! Exports also run in every segmentation mode, over stored GAME analyses (current and stale),
//! with pitches past the bend range and with the region moved to the start; previews pin the
//! coverage planning. Time and path are left out of the replies, and what a preview says about
//! the GAME model, which depends on the machine.
//!
//! Audio clips' FCPE fallback (`compute_clip_pitch_midi`) is stage F: without models it fails
//! here and the entry falls back to the track's curve, as the TS session does without its
//! `clipExportPitch` hook. The TS test is
//! `frontend/src/tsBackend/session/pitchMidiExportCommands.parity.test.ts`.
//!
//! Regenerate with `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --test
//! ts_port_pitch_midi_export` from `backend/hifishifter-kernel`.

mod ts_port_support;

use base64::Engine as _;
use hifishifter_kernel::midi_export::{
    export_pitch_to_midi, MidiExportRequest, MidiExportTrackEntry,
};
use hifishifter_kernel::midi_import::MidiNoteEvent;
use hifishifter_kernel::param_blocks::source_digest;
use hifishifter_kernel::pitch_analysis::syllable::TakeSyllableAnalysis;
use hifishifter_kernel::pitch_midi_export::{
    preview_pitch_midi_export, WARNING_GAME_ANALYSIS_FAILED, WARNING_GAME_MODEL_UNAVAILABLE,
};
use hifishifter_kernel::state::{TempoPointData, TimelineState};
use serde_json::{json, Value};
use ts_port_support::{check_fixture, fixtures_dir, seed, Names};

/// `[[count, value], ...]` expanded.
fn runs(v: &Value) -> Vec<f32> {
    v.as_array()
        .unwrap()
        .iter()
        .flat_map(|run| {
            let count = run[0].as_u64().unwrap() as usize;
            std::iter::repeat_n(run[1].as_f64().unwrap() as f32, count)
        })
        .collect()
}

/// Track entries with the names of tracks and clips replaced by their ids.
fn resolved_tracks(names: &Names, tracks: &Value) -> Value {
    let mut tracks = tracks.clone();
    for entry in tracks.as_array_mut().unwrap() {
        for key in ["trackId", "rootTrackId", "clipId"] {
            if let Some(name) = entry.get(key).and_then(Value::as_str) {
                entry[key] = json!(names.id(name));
            }
        }
    }
    tracks
}

fn run(tl: &mut TimelineState, names: &Names, op: &Value) -> Value {
    match op["op"].as_str().unwrap() {
        "pitch" => {
            let root = names.id(op["root"].as_str().unwrap());
            tl.ensure_params_for_root(&root);
            let entry = tl.params_by_root_track.get_mut(&root).unwrap();
            let field = op["field"].as_str().unwrap();
            let target = match field {
                "pitch_edit" => &mut entry.pitch_edit,
                "pitch_orig" => &mut entry.pitch_orig,
                key => entry
                    .extra_curves
                    .entry(key.replace("{vox}", &names.id("track_vox")))
                    .or_default(),
            };
            let first = op["first"].as_u64().unwrap() as usize;
            let values = runs(&op["runs"]);
            if target.len() < first + values.len() {
                target.resize(first + values.len(), 0.0);
            }
            target[first..first + values.len()].copy_from_slice(&values);
            Value::Null
        }
        "frame_period" => {
            let root = names.id(op["root"].as_str().unwrap());
            tl.ensure_params_for_root(&root);
            tl.params_by_root_track
                .get_mut(&root)
                .unwrap()
                .frame_period_ms = op["ms"].as_f64().unwrap();
            Value::Null
        }
        "geom" => {
            let clip_id = names.id(op["clip"].as_str().unwrap());
            let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            for (key, v) in op["set"].as_object().unwrap() {
                match key.as_str() {
                    "playback_rate" => clip.set_playback_rate(v.as_f64().unwrap() as f32),
                    "reversed" => clip.set_reversed(v.as_bool().unwrap()),
                    "loop_enabled" => clip.set_loop_enabled(v.as_bool().unwrap()),
                    "source_start_sec" => clip.set_source_start_sec(v.as_f64().unwrap()),
                    "source_end_sec" => clip.set_source_end_sec(v.as_f64().unwrap()),
                    "length_sec" => clip.length_sec = v.as_f64().unwrap(),
                    "loop_period_sec" => clip.loop_period_sec = v.as_f64(),
                    "duration_sec" => clip.set_duration_sec(v.as_f64()),
                    other => panic!("unknown field {other}"),
                }
            }
            clip.sync_take_from_flat();
            Value::Null
        }
        "ref_notes" => {
            let clip_id = names.id(op["clip"].as_str().unwrap());
            let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            let notes = op["notes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| MidiNoteEvent {
                    start_sec: n[0].as_f64().unwrap(),
                    end_sec: n[1].as_f64().unwrap(),
                    note: n[2].as_f64().unwrap() as f32,
                    velocity: 100,
                    channel: 0,
                    muted: false,
                    release_velocity: 0,
                })
                .collect();
            clip.set_pitch_reference_notes(notes, op["fill_gaps"].as_bool().unwrap());
            Value::Null
        }
        "clear" => {
            let root = names.id(op["root"].as_str().unwrap());
            tl.ensure_params_for_root(&root);
            let entry = tl.params_by_root_track.get_mut(&root).unwrap();
            entry.pitch_edit.clear();
            entry.pitch_orig.clear();
            Value::Null
        }
        "compose" => {
            let track = names.id(op["track"].as_str().unwrap());
            let t = tl.tracks.iter_mut().find(|t| t.id == track).unwrap();
            t.compose_enabled = op["enabled"].as_bool().unwrap();
            Value::Null
        }
        "tempo" => {
            tl.tempo_map =
                serde_json::from_value::<Option<Vec<TempoPointData>>>(op["map"].clone()).unwrap();
            Value::Null
        }
        "analysis" => {
            let clip_id = names.id(op["clip"].as_str().unwrap());
            let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            let mut analysis: TakeSyllableAnalysis = serde_json::from_value(json!({
                "algorithm": "game_d3pm_v1",
                "algorithmVersion": 1,
                "sourceDigest": source_digest(clip, 5.0),
                "sourceSpansSec": op["spans"].as_array().unwrap().iter()
                    .map(|s| json!({"startSec": s[0], "endSec": s[1]})).collect::<Vec<_>>(),
                "analyzedWindowSec": op["window"],
            }))
            .unwrap();
            if let Some(digest) = op.get("digest").and_then(Value::as_str) {
                analysis.source_digest = digest.into();
            }
            let active = clip.active_take().id.clone();
            let take = clip.takes.iter_mut().find(|t| t.id == active).unwrap();
            take.syllable_analysis = Some(analysis);
            Value::Null
        }
        "preview" => {
            let tracks: Vec<MidiExportTrackEntry> =
                serde_json::from_value(resolved_tracks(names, &op["tracks"])).unwrap();
            let mut reply = serde_json::to_value(preview_pitch_midi_export(tl, &tracks)).unwrap();
            let model = reply.as_object_mut().unwrap();
            model.remove("gameAvailable");
            model.remove("gameUnavailableReason");
            reply
        }
        "export" => {
            let path = fixtures_dir().join("ts-port/pitch-midi/files/out.mid");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let _ = std::fs::remove_file(&path);
            let mut request = op["request"].clone();
            request["outputPath"] = json!(path.to_string_lossy());
            request["tracks"] = resolved_tracks(names, &request["tracks"]);
            let request: MidiExportRequest = serde_json::from_value(request).unwrap();
            let mut reply = export_pitch_to_midi(tl, request);
            let mut game_failed = false;
            let fields = reply.as_object_mut().unwrap();
            fields.remove("elapsedMs");
            fields.remove("outputPath");
            // With a model installed the missing test media fail GAME instead; the notes are the same.
            for warning in fields
                .get_mut("warnings")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                if warning["code"] == WARNING_GAME_ANALYSIS_FAILED {
                    *warning = json!({"code": WARNING_GAME_MODEL_UNAVAILABLE, "message":
                        "GAME model directory was not found; classic curve segmentation is used"});
                    game_failed = true;
                }
            }
            if game_failed {
                fields["gameWindowCount"] = json!(0);
            }
            let bytes = std::fs::read(&path)
                .ok()
                .map(|b| base64::engine::general_purpose::STANDARD.encode(b));
            json!({ "reply": reply, "smf": bytes })
        }
        other => panic!("unknown op {other}"),
    }
}

fn entry(track: &str, root: &str, name: &str, start: f64, end: f64) -> Value {
    json!({"trackId": track, "rootTrackId": root, "name": name, "startSec": start,
           "endSec": end})
}

fn clip_entry(track: &str, root: &str, name: &str, start: f64, end: f64, clip: &str) -> Value {
    let mut e = entry(track, root, name, start, end);
    e["clipId"] = json!(clip);
    e
}

fn request(tracks: Vec<Value>, bpm: f64, beats: u32, scale: &str) -> Value {
    json!({"outputPath": "", "tracks": tracks, "bpm": bpm, "beatsPerBar": beats,
           "baseScale": scale, "projectScaleNotes": [0, 2, 4, 5, 7, 9, 11], "exportSlidesAsPitchBend": true})
}

/// An export of `tracks` with other options than [`request`]'s.
fn export_with(tracks: Vec<Value>, options: Value) -> Value {
    let mut request = request(tracks, 120.0, 4, "C");
    for (key, value) in options.as_object().unwrap() {
        request[key] = value.clone();
    }
    json!({"op": "export", "request": request})
}

fn script() -> Vec<Value> {
    let bus = |s: f64, e: f64| entry("track_bus", "track_bus", "Bus", s, e);
    vec![
        json!({"op": "tempo", "map": null}),
        // Nothing to export.
        json!({"op": "export", "request": request(vec![], 120.0, 4, "C")}),
        json!({"op": "export", "request": request(vec![bus(0.0, 2.0)], 120.0, 4, "C")}),
        // A line: stable notes, a glide within a semitone, a jump, vibrato, a short blip.
        json!({"op": "pitch", "root": "track_bus", "field": "pitch_edit", "first": 20,
               "runs": [[30, 60.0], [10, 60.3], [10, 60.6], [25, 62.0], [4, 0.0],
                        [6, 64.0], [3, 0.0], [12, 65.04], [12, 64.96], [12, 65.08],
                        [20, 67.0], [20, 67.02], [5, 0.0], [40, 69.5]]}),
        json!({"op": "pitch", "root": "track_bus", "field": "pitch_orig", "first": 0,
               "runs": [[20, 57.0], [300, 58.25]]}),
        json!({"op": "export", "request": request(vec![bus(0.0, 2.0)], 132.5, 3, "F#m")}),
        // Sub-track offsets, an empty range, a missing root, a name that is not ASCII.
        json!({"op": "pitch", "root": "track_bus", "field": "child_pitch_offset_cents@{vox}",
               "first": 40, "runs": [[60, 35.0]]}),
        json!({"op": "pitch", "root": "track_bus", "field": "child_pitch_offset_degrees@{vox}",
               "first": 120, "runs": [[80, 2.0], [40, -1.5]]}),
        json!({"op": "export", "request": request(vec![
            entry("track_vox", "track_bus", "Vox 声", 0.1, 1.9),
            bus(1.0, 1.0),
            entry("track_orphan", "track_gone", "Orphan", 0.0, 1.0),
            bus(0.5, 1.75),
        ], 90.0, 7, "Ebm")}),
        // A tempo map: tempo, meter and key changes, a point following the project scale.
        json!({"op": "tempo", "map": [
            {"id": "t0", "positionSec": 0.0, "bpm": 100.0, "numerator": 6, "denominator": 8},
            {"id": "t1", "positionSec": 0.5, "bpm": 100.0, "scale": {"key": "Bb"}},
            {"id": "t2", "positionSec": 0.9, "bpm": 150.0, "numerator": 6, "denominator": 8},
            {"id": "t3", "positionSec": 1.2, "bpm": 150.0, "numerator": 5, "denominator": 3},
            {"id": "t4", "positionSec": 1.4, "bpm": 75.25, "scale": {"key": "G#m"}},
            {"id": "t5", "positionSec": 1.6, "bpm": 75.25, "scale": {"notes": [0, 3, 7]}}]}),
        json!({"op": "export", "request": request(vec![
            entry("track_vox", "track_bus", "Vox", 0.0, 2.0)], 120.0, 4, "A")}),
        json!({"op": "tempo", "map": [
            {"id": "t0", "positionSec": 0.0, "bpm": 2000.0, "scale": {"key": "Db"}}]}),
        json!({"op": "export", "request": request(vec![bus(0.0, 2.0)], 120.0, 4, "nonsense")}),
        json!({"op": "tempo", "map": null}),
        // Clip fallbacks: pitch-reference notes (gap filling, a MIDI take) and an audio clip
        // whose analysis is unavailable (the track's curve is used).
        json!({"op": "export", "request": request(vec![
            clip_entry("track_ref", "track_ref", "Ref", 0.0, 4.0, "clip_ref"),
            clip_entry("track_ref", "track_ref", "Bend", 4.0, 6.0, "clip_bend"),
            clip_entry("track_vox", "track_bus", "Audio", 1.0, 2.0, "clip_audio"),
            clip_entry("track_ref", "track_ref", "Gone", 0.0, 1.0, "no_such")], 120.0, 4, "C")}),
        // Compose on with pitch on the track: the track's curve wins over the clip.
        json!({"op": "compose", "track": "track_bus", "enabled": true}),
        json!({"op": "frame_period", "root": "track_bus", "ms": 10.0}),
        json!({"op": "export", "request": request(vec![
            clip_entry("track_vox", "track_bus", "Composed", 0.0, 3.0, "clip_audio")], 120.0, 4, "C")}),
        // Near-stable pitch (10.4 cents off) does not split; a flat note 3 cents sharp bends;
        // a note above 127 clamps its key and its bend; a noisy stretch through the smoothing.
        json!({"op": "clear", "root": "track_ref"}),
        json!({"op": "pitch", "root": "track_ref", "field": "pitch_edit", "first": 0,
               "runs": [[20, 70.0], [20, 70.896], [5, 0.0], [30, 72.03], [5, 0.0],
                        [30, 130.0]]}),
        json!({"op": "pitch", "root": "track_ref", "field": "pitch_edit", "first": 120,
               "runs": noisy()}),
        json!({"op": "pitch", "root": "track_ref", "field": "pitch_edit", "first": 330,
               "runs": dyadic()}),
        // Neighbour triples whose f32 mean differs from the f64 one in the last bit, enough to
        // move a pitch bend.
        json!({"op": "pitch", "root": "track_ref", "field": "pitch_edit", "first": 540,
               "runs": [[20, 61.2], [1, 61.24141311645508], [1, 61.168582916259766],
                        [1, 61.041534423828125], [10, 61.2], [1, 61.13425064086914],
                        [1, 61.28083419799805], [1, 61.37555694580078], [20, 61.2]]}),
        json!({"op": "export", "request": request(vec![
            entry("track_ref", "track_ref", "Smooth", 2.7, 3.0),
            entry("track_ref", "track_ref", "Dyadic", 1.65, 2.6),
            entry("track_ref", "track_ref", "Near", 0.0, 0.225),
            entry("track_ref", "track_ref", "Flat", 0.225, 0.4),
            entry("track_ref", "track_ref", "High", 0.4, 0.6),
            entry("track_ref", "track_ref", "Noisy", 0.6, 1.6)], 120.0, 4, "C")}),
        // A 1/32 meter.
        json!({"op": "tempo", "map": [
            {"id": "t0", "positionSec": 0.0, "bpm": 120.0, "numerator": 7, "denominator": 32},
            {"id": "t1", "positionSec": 0.3, "bpm": 120.0, "numerator": 3, "denominator": 16},
            {"id": "t2", "positionSec": 0.6, "bpm": 120.0, "numerator": 3, "denominator": 1}]}),
        json!({"op": "export", "request": request(vec![
            entry("track_ref", "track_ref", "Meter", 0.0, 0.4)], 120.0, 4, "C")}),
        json!({"op": "tempo", "map": null}),
        // Pitch-reference clips: gaps filled, reversed, looped; Compose on a root without
        // pitch still reads the clip.
        json!({"op": "ref_notes", "clip": "clip_ref", "fill_gaps": true,
               "notes": [[0.0, 0.5, 60.0], [1.0, 1.5, 64.0], [2.25, 3.0, 67.0]]}),
        json!({"op": "ref_notes", "clip": "clip_bend", "fill_gaps": false,
               "notes": [[0.1, 0.4, 70.0], [0.6, 1.1, 71.5]]}),
        json!({"op": "geom", "clip": "clip_ref", "set": {"reversed": true,
               "source_end_sec": 3.5, "source_start_sec": 0.0, "playback_rate": 0.5}}),
        json!({"op": "geom", "clip": "clip_bend", "set": {"loop_enabled": true,
               "source_start_sec": 0.0, "source_end_sec": 0.8, "loop_period_sec": 0.8,
               "playback_rate": 1.25, "reversed": true, "duration_sec": 0.7}}),
        json!({"op": "clear", "root": "track_ref"}),
        json!({"op": "compose", "track": "track_ref", "enabled": true}),
        json!({"op": "export", "request": request(vec![
            clip_entry("track_ref", "track_ref", "Rev", 0.0, 4.0, "clip_ref"),
            clip_entry("track_ref", "track_ref", "Loop", 4.0, 6.0, "clip_bend")],
            120.0, 4, "C")}),
        // A loop window past the take's 1.1 s: the reversed anchor is the take end.
        json!({"op": "geom", "clip": "clip_bend", "set": {"source_end_sec": 1.4,
               "loop_period_sec": 1.4}}),
        json!({"op": "export", "request": request(vec![
            clip_entry("track_ref", "track_ref", "Loop", 4.0, 6.0, "clip_bend")],
            120.0, 4, "C")}),
    ]
    .into_iter()
    .chain(segmentation_script())
    .collect()
}

/// Segmentation modes, stored GAME notes, wide bends, the moved region and previews.
fn segmentation_script() -> Vec<Value> {
    let bus = |s: f64, e: f64| entry("track_bus", "track_bus", "Bus", s, e);
    let bend = || clip_entry("track_ref", "track_ref", "Loop", 4.0, 6.0, "clip_bend");
    let audio = || clip_entry("track_vox", "track_bus", "Audio", 0.0, 3.0, "clip_audio");
    let auto = || json!({"exportSlidesAsPitchBend": false});
    let legacy = || json!({"exportSlidesAsPitchBend": false, "segmentationMode": "legacy"});
    let moved = || json!({"moveExportRegionToStart": true});
    let analysis = |spans: Value, window: Value| {
        json!({"op": "analysis", "clip": "clip_audio",
        "spans": spans, "window": window})
    };
    vec![
        json!({"op": "frame_period", "root": "track_bus", "ms": 5.0}),
        json!({"op": "clear", "root": "track_bus"}),
        json!({"op": "pitch", "root": "track_bus", "field": "pitch_edit", "first": 10,
               "runs": sweep()}),
        // Pitch-reference notes are no audio; without a stored analysis the curve is scanned.
        export_with(vec![bend()], auto()),
        export_with(vec![bus(0.0, 6.0)], auto()),
        export_with(vec![bus(0.0, 6.0)], legacy()),
        json!({"op": "preview", "tracks": [bus(0.0, 6.0), bend(), audio(), bus(1.0, 1.0),
               entry("track_orphan", "track_gone", "Orphan", 0.0, 1.0)]}),
        json!({"op": "geom", "clip": "clip_audio", "set": {"reversed": false,
               "playback_rate": 1.0, "source_start_sec": 0.0, "source_end_sec": 3.0}}),
        // Notes that overlap, repeat, leave the window, or have no pitch under them.
        analysis(
            json!([
                [0.05, 0.3],
                [0.25, 0.6],
                [0.25, 0.6],
                [0.7, 0.7],
                [0.72, 0.9],
                [0.95, 40.0]
            ]),
            json!([-1e4, 1e4]),
        ),
        export_with(vec![bus(0.0, 6.0)], auto()),
        export_with(vec![bus(0.0, 6.0)], json!({})),
        export_with(vec![bus(0.0, 6.0)], legacy()),
        export_with(vec![bus(1.13, 1.71), bus(0.4, 5.0)], auto()),
        // Rate, reverse and loop move the notes with the clip.
        json!({"op": "geom", "clip": "clip_audio", "set": {"playback_rate": 1.5,
               "reversed": true}}),
        analysis(
            json!([[0.05, 0.3], [0.3, 0.6], [0.72, 0.9]]),
            json!([-1e4, 1e4]),
        ),
        export_with(vec![bus(0.0, 6.0)], auto()),
        json!({"op": "geom", "clip": "clip_audio", "set": {"playback_rate": 1.0,
               "reversed": false, "loop_enabled": true, "source_start_sec": 0.1,
               "source_end_sec": 0.7, "loop_period_sec": 0.6}}),
        analysis(
            json!([[0.05, 0.3], [0.3, 0.6], [0.72, 0.9]]),
            json!([-1e4, 1e4]),
        ),
        export_with(vec![bus(0.0, 6.0)], auto()),
        json!({"op": "preview", "tracks": [bus(0.0, 6.0), bus(1.2, 1.4)]}),
        // A window that is too narrow and another source's analysis are both stale.
        analysis(json!([[0.05, 0.3]]), json!([0.2, 0.3])),
        export_with(vec![bus(0.0, 6.0)], auto()),
        json!({"op": "analysis", "clip": "clip_audio", "spans": [[0.05, 0.3]],
               "window": [-1e4, 1e4], "digest": "other"}),
        export_with(vec![bus(0.0, 6.0)], auto()),
        // A long clip needs several GAME windows.
        json!({"op": "geom", "clip": "clip_audio", "set": {"loop_enabled": false,
               "source_start_sec": 0.0, "source_end_sec": 95.0, "length_sec": 95.0,
               "duration_sec": 200.0}}),
        json!({"op": "preview", "tracks": [bus(0.0, 100.0), audio()]}),
        json!({"op": "compose", "track": "track_bus", "enabled": false}),
        json!({"op": "preview", "tracks": [audio()]}),
        // The region at the start: without a map, before its first point, and past several.
        export_with(vec![bus(1.0, 3.0), bus(0.5, 2.0)], moved()),
        json!({"op": "tempo", "map": [
            {"id": "t0", "positionSec": 0.25, "bpm": 100.0, "numerator": 6, "denominator": 8,
             "scale": {"key": "Bb"}},
            {"id": "t1", "positionSec": 0.6, "bpm": 90.0},
            {"id": "t2", "positionSec": 1.1, "bpm": 150.0, "numerator": 3, "denominator": 4},
            {"id": "t3", "positionSec": 1.9, "bpm": 75.25, "scale": {"key": "G#m"}},
            {"id": "t4", "positionSec": 3.0, "bpm": 60.0}]}),
        export_with(vec![bus(0.1, 3.0)], moved()),
        export_with(vec![bus(0.7, 3.0)], moved()),
        export_with(vec![bus(0.7, 3.0)], json!({})),
        export_with(vec![bus(2.0, 2.5), bus(1.1, 1.8)], moved()),
        json!({"op": "tempo", "map": null}),
    ]
}

/// Steady notes, a slow glide of two octaves and one of five, and near-ties between semitones.
fn sweep() -> Value {
    let glide = |from: f64, to: f64, frames: u32| {
        (0..frames).map(move |i| json!([1, from + (to - from) * f64::from(i) / f64::from(frames)]))
    };
    let mut runs: Vec<Value> = vec![json!([60, 60.1]), json!([40, 62.0]), json!([30, 0.0])];
    runs.extend(glide(50.0, 56.0, 80));
    runs.extend([json!([20, 56.0]), json!([20, 57.0]), json!([10, 0.0])]);
    runs.extend(glide(45.0, 69.0, 90));
    runs.extend([
        json!([15, 0.0]),
        json!([24, 72.5]),
        json!([24, 71.4]),
        json!([5, 0.0]),
    ]);
    runs.extend(glide(36.0, 96.0, 160));
    json!(runs)
}

/// Values on bend-rounding boundaries (61 + (k + 0.5) / 4096), three frames each.
fn dyadic() -> Value {
    json!((0..60)
        .map(|k| json!([3, 61.0 + (f64::from(k) * 3.0 + 0.5) / 4096.0]))
        .collect::<Vec<_>>())
}

/// 200 one-frame runs of uneven values around 61.4.
fn noisy() -> Value {
    json!((0..200)
        .map(|i| json!([1, 61.0 + f64::from((i * 37 + 11) % 100) / 250.0 + 0.0137]))
        .collect::<Vec<_>>())
}

#[test]
fn pitch_midi_export_matches_fixture() {
    let mut tl = seed();
    let mut names = Names::default();
    names.note_timeline(&tl);
    let script = script();
    let trace: Vec<Value> = script.iter().map(|op| run(&mut tl, &names, op)).collect();
    check_fixture(
        "pitch-midi-export.json",
        &json!({ "script": script, "trace": trace }),
    );
}
