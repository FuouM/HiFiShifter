//! Clip creation with media, replayed by the TypeScript port (stage D2c-3): `add_clip` (blank,
//! a WAV source read from disk or inherited from a clip of the same source, missing and
//! unreadable sources, the import channel decision), `import_audio_item` (the app command's
//! header check, track resolution and channel decision) and `create_clips_bulk` (copies of a
//! clip, new clips from a source, template state, linked params, MIDI notes, selection).
//!
//! Each op runs what the app command does around the kernel call (`commands/timeline.rs`:
//! the channel decision computed first, then the state change); the TS test
//! (`frontend/src/tsBackend/session/clipCreateCommands.parity.test.ts`) replays the script
//! through the session commands. The media are WAVs of `fixtures/ts-port/channel/` plus two
//! small non-audio files, copied into `fixtures/ts-port/clips/files/` (ignored by git) with a
//! fixed modification time so both sides record the same file metadata.
//!
//! Regenerate with `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test --no-default-features --test
//! ts_port_clip_create` from `backend/hifishifter-kernel`.

mod ts_port_support;

use hifishifter_kernel::audio_utils::try_read_audio_header_only;
use hifishifter_kernel::channel_policy::{
    precompute_decision, precompute_decisions_grouped, ChannelResolution, ScanRequest,
};
use hifishifter_kernel::config::ChannelImportPolicy;
use hifishifter_kernel::models::PitchRange;
use hifishifter_kernel::state::{ClipPolicy, CreateClipsBulkPayload, TimelineState};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use ts_port_support::{check_trace, fixtures_dir, seed, Names};

/// The modification time every media file gets.
const MTIME_SEC: u64 = 1_700_000_000;

fn files_dir() -> PathBuf {
    fixtures_dir().join("ts-port/clips/files")
}

/// `<media>/name` in the script is a file of the files folder.
fn path(v: &Value) -> Option<String> {
    let s = v.as_str()?;
    Some(match s.strip_prefix("<media>/") {
        Some(name) => files_dir().join(name).to_string_lossy().into_owned(),
        None => s.to_string(),
    })
}

struct Policies {
    channel: ChannelImportPolicy,
    clip: ClipPolicy,
}

fn decision_for_source(source: Option<&str>, policy: &ChannelImportPolicy) -> ChannelResolution {
    match source.map(str::trim).filter(|p| !p.is_empty()) {
        Some(p) => precompute_decision(Some(Path::new(p)), None, None, policy),
        None => ChannelResolution::NOOP,
    }
}

fn run(tl: &mut TimelineState, names: &Names, policies: &mut Policies, op: &Value) -> Value {
    let id = |v: &Value| v.as_str().map(|s| names.id(s));
    match op["op"].as_str().unwrap() {
        "files" => {
            std::fs::create_dir_all(files_dir()).unwrap();
            let channel = fixtures_dir().join("ts-port/channel");
            for (name, file) in op["files"].as_object().unwrap() {
                let target = files_dir().join(name);
                match file["wav"].as_str() {
                    Some(wav) => {
                        std::fs::copy(channel.join(wav), &target).unwrap();
                    }
                    None => std::fs::write(&target, file["text"].as_str().unwrap()).unwrap(),
                }
                let f = std::fs::File::options().write(true).open(&target).unwrap();
                f.set_modified(UNIX_EPOCH + Duration::from_secs(MTIME_SEC))
                    .unwrap();
            }
            Value::Null
        }
        "rm" => {
            std::fs::remove_file(path(&op["file"]).unwrap()).unwrap();
            Value::Null
        }
        "pitch_range" => {
            let clip_id = id(&op["clip"]).unwrap();
            let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            clip.set_pitch_range(Some(PitchRange {
                min: op["min"].as_f64().unwrap() as f32,
                max: op["max"].as_f64().unwrap() as f32,
            }));
            clip.sync_take_from_flat();
            Value::Null
        }
        "flat_gain" => {
            let clip_id = id(&op["clip"]).unwrap();
            let clip = tl.clips.iter_mut().find(|c| c.id == clip_id).unwrap();
            clip.set_gain(op["gain"].as_f64().unwrap() as f32);
            Value::Null
        }
        "group" => {
            let ids: Vec<String> = op["clips"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| names.id(c.as_str().unwrap()))
                .collect();
            tl.group_clips(&ids);
            Value::Null
        }
        "policy" => {
            if let Some(mode) = op["channelMode"].as_str() {
                policies.channel.mode = mode.to_string();
            }
            if let Some(v) = op["loopNewClips"].as_bool() {
                policies.clip.loop_new_clips = v;
            }
            if let Some(v) = op["syncEditsAcrossTakes"].as_bool() {
                policies.clip.sync_edits_across_takes = v;
            }
            Value::Null
        }
        "add" => {
            let source = path(&op["sourcePath"]);
            let decision = decision_for_source(source.as_deref(), &policies.channel);
            let clip_id = tl.add_clip(
                id(&op["trackId"]),
                op["name"].as_str().map(str::to_string),
                op["startSec"].as_f64(),
                op["lengthSec"].as_f64(),
                source,
                policies.clip,
            );
            let changed = tl.apply_channel_decision_to_clip(&clip_id, decision);
            json!({ "clip": clip_id, "channel_changed": changed })
        }
        "import" => {
            let source = path(&op["audioPath"]).unwrap();
            let p = Path::new(&source);
            let header = if p.exists() {
                try_read_audio_header_only(p)
            } else {
                None
            };
            if p.exists() && header.is_none() {
                return json!({ "error": "media_has_no_audio_or_unsupported_codec" });
            }
            let decision = precompute_decision(
                Some(p),
                header.as_ref().map(|h| h.channels),
                None,
                &policies.channel,
            );
            let track_id = match op.get("trackId") {
                None => None,
                Some(Value::Null) => Some(tl.add_track(Some("Track".to_string()), None, None)),
                Some(v) => id(v),
            };
            let clip_id = tl.import_audio_item(
                &source,
                track_id,
                op["startSec"].as_f64(),
                decision,
                None,
                policies.clip,
            );
            json!({ "clip": clip_id })
        }
        "bulk" => {
            let mut payload = op["payload"].clone();
            for t in payload["templates"].as_array_mut().unwrap() {
                for key in ["trackId", "sourceClipId"] {
                    if let Some(name) = t[key].as_str() {
                        t[key] = Value::String(names.id(name));
                    }
                }
                if let Some(p) = path(&t["sourcePath"]) {
                    t["sourcePath"] = Value::String(p);
                }
            }
            let payload: CreateClipsBulkPayload = serde_json::from_value(payload).unwrap();
            let requests: Vec<ScanRequest<'_>> = payload
                .templates
                .iter()
                .map(|t| ScanRequest {
                    source_path: if t.source_clip_id.is_some() {
                        None
                    } else {
                        t.source_path
                            .as_deref()
                            .map(str::trim)
                            .filter(|p| !p.is_empty())
                            .map(Path::new)
                    },
                    source_channels: None,
                    region: None,
                })
                .collect();
            let decisions = precompute_decisions_grouped(&requests, &policies.channel);
            let created = tl.create_clips_bulk(&payload, policies.clip);
            for ((clip_id, decision), t) in created.iter().zip(decisions).zip(&payload.templates) {
                if t.source_clip_id.is_none() {
                    tl.apply_channel_decision_to_clip(clip_id, decision);
                }
            }
            json!({ "created": created })
        }
        other => panic!("unknown op {other}"),
    }
}

fn summary(tl: &TimelineState, names: &Names) -> Value {
    let n = |id: &str| names.name(id);
    json!({
        "clips": tl.clips.iter().map(|c| format!(
            "{} on {} '{}' at {} len {} src={} dur={:?} ch={:?} mode={} takes={}",
            n(&c.id), n(&c.track_id), c.name, c.start_sec, c.length_sec,
            c.source_path().as_deref().map(|p| Path::new(p).file_name().unwrap()
                .to_string_lossy().into_owned()).unwrap_or_default(),
            c.duration_sec(), c.source_channels(), c.channel_mode(), c.takes.len(),
        )).collect::<Vec<_>>(),
        "tracks": tl.tracks.len(),
        "selected": tl.selected_clip_id.as_deref().map(n),
        "playhead": tl.playhead_sec,
    })
}

fn script() -> Vec<Value> {
    let add = |v: Value| {
        let mut v = v;
        v["op"] = json!("add");
        v
    };
    let import = |v: Value| {
        let mut v = v;
        v["op"] = json!("import");
        v
    };
    let bulk = |templates: Value, select: bool| json!({"op": "bulk", "payload": {"templates": templates, "selectCreatedClips": select}});
    let template = |track: &str, name: &str, start: f64, len: f64, extra: Value| {
        let mut t = json!({"trackId": track, "name": name, "startSec": start, "lengthSec": len,
                           "sourcePath": null, "gain": null, "muted": null,
                           "sourceStartSec": null, "sourceEndSec": null, "playbackRate": null,
                           "reversed": null, "fadeInSec": null, "fadeOutSec": null,
                           "fadeInShape": null, "fadeOutShape": null, "fadeInDir": null,
                           "fadeOutDir": null, "linkedParams": null});
        for (k, v) in extra.as_object().unwrap() {
            t[k] = v.clone();
        }
        t
    };
    vec![
        json!({"op": "files", "files": {
            "mono.wav": {"wav": "mono16.wav"}, "fake.wav": {"wav": "fake16.wav"},
            "true.wav": {"wav": "true16.wav"}, "ext.wav": {"wav": "ext24.wav"},
            "three.wav": {"wav": "three16.wav"}, "empty.wav": {"wav": "empty16.wav"},
            "float.wav": {"wav": "truef32.wav"},
            "junk.wav": {"text": "not a wave file"}, "movie.mp4": {"text": "not a movie"},
        }}),
        // ── add_clip ──
        add(json!({})),
        add(
            json!({"trackId": "track_ref", "name": "Blank", "startSec": -3.0,
                   "lengthSec": 0.001}),
        ),
        add(json!({"trackId": "track_new", "name": "Fresh track", "startSec": 2.0})),
        add(
            json!({"trackId": "track_ref", "name": "Mono", "startSec": 1.0, "lengthSec": 2.0,
                   "sourcePath": "<media>/mono.wav"}),
        ),
        // Smart mode folds the fake stereo file to mono.
        add(
            json!({"trackId": "track_ref", "name": "Fake", "startSec": 4.0, "lengthSec": 1.0,
                   "sourcePath": "<media>/fake.wav"}),
        ),
        add(json!({"name": "True", "startSec": 5.0, "lengthSec": 1.0,
                   "sourcePath": "<media>/true.wav"})),
        // Same source as an existing clip: its metadata is inherited.
        add(
            json!({"trackId": "track_ref", "name": "Fake again", "startSec": 7.0,
                   "lengthSec": 1.0, "sourcePath": "<media>/fake.wav"}),
        ),
        add(json!({"name": "Missing", "lengthSec": 1.0, "sourcePath": "<media>/nope.wav"})),
        add(json!({"name": "Junk", "lengthSec": 1.0, "sourcePath": "<media>/junk.wav"})),
        add(json!({"name": "Movie", "lengthSec": 1.0, "sourcePath": "<media>/movie.mp4"})),
        add(json!({"name": "Blank path", "lengthSec": 1.0, "sourcePath": "  "})),
        json!({"op": "policy", "channelMode": "off", "loopNewClips": true}),
        add(json!({"name": "Fake off", "startSec": 9.0, "sourcePath": "<media>/fake.wav"})),
        json!({"op": "policy", "channelMode": "alwaysMono", "loopNewClips": false}),
        add(json!({"name": "True always", "startSec": 9.5, "sourcePath": "<media>/true.wav"})),
        json!({"op": "policy", "channelMode": "smart"}),
        // ── import_audio_item ──
        import(json!({"audioPath": "<media>/ext.wav"})),
        import(
            json!({"audioPath": "<media>/three.wav", "trackId": "track_ref",
                      "startSec": 12.0}),
        ),
        import(json!({"audioPath": "<media>/float.wav", "trackId": null, "startSec": 3.0})),
        import(
            json!({"audioPath": "<media>/fake.wav", "trackId": "track_ref",
                      "startSec": -1.0}),
        ),
        import(json!({"audioPath": "<media>/empty.wav", "startSec": 20.0})),
        import(json!({"audioPath": "<media>/junk.wav"})),
        import(json!({"audioPath": "<media>/movie.mp4"})),
        import(json!({"audioPath": "<media>/gone.wav", "trackId": "track_ref"})),
        // ── create_clips_bulk ──
        bulk(json!([]), true),
        bulk(
            json!([
                template(
                    "track_ref",
                    "Copy",
                    30.0,
                    1.5,
                    json!({"sourceClipId": "clip#4",
                    "gain": 0.5, "clipGain": 0.25, "muted": true, "fadeInSec": 0.2})
                ),
                template(
                    "track_ref",
                    "From file",
                    32.0,
                    1.0,
                    json!({
                    "sourcePath": "<media>/fake.wav", "sourceStartSec": 0.1,
                    "sourceEndSec": 0.6, "playbackRate": 2.0, "reversed": true,
                    "loopEnabled": true, "snapOffsetSec": 0.05, "fadeOutSec": 0.3,
                    "fadeInShape": 2.0, "fadeOutShape": 0.5, "fadeInDir": 0.5,
                    "fadeOutDir": -2.0, "autoFadeInSec": 0.01, "autoFadeOutSec": 0.02})
                ),
                template(
                    "track_ref",
                    "Gone source",
                    34.0,
                    1.0,
                    json!({
                    "sourceClipId": "no_such_clip", "sourcePath": "<media>/true.wav"})
                ),
                template(
                    "track_ref",
                    "Notes",
                    36.0,
                    2.0,
                    json!({
                    "midiNoteData": [
                        {"start_sec": 0.0, "end_sec": 0.5, "note": 60.0, "velocity": 90,
                         "channel": 0, "muted": false, "release_velocity": 0},
                        {"start_sec": 1.0, "end_sec": 1.5, "note": 64.0, "velocity": 90,
                         "channel": 0, "muted": false, "release_velocity": 0}],
                    "midiFillGaps": true})
                ),
                template(
                    "track_ref",
                    "Fill only",
                    38.0,
                    1.0,
                    json!({"midiFillGaps": true})
                ),
                template("track_new2", "New track", 40.0, 1.0, json!({})),
            ]),
            true,
        ),
        // A copy of a grouped clip whose projection was edited without a sync, past the
        // project end; a copy of a clip imported with the policy off keeps its channel mode.
        json!({"op": "group", "clips": ["clip#4", "clip#6"]}),
        json!({"op": "flat_gain", "clip": "clip#4", "gain": 0.5}),
        bulk(
            json!([
                template(
                    "track_ref",
                    "Far copy",
                    500.0,
                    1.0,
                    json!({"sourceClipId": "clip#4"})
                ),
                template(
                    "track_ref",
                    "Off copy",
                    46.0,
                    1.0,
                    json!({"sourceClipId": "clip#12", "sourcePath": "<media>/fake.wav"})
                ),
            ]),
            false,
        ),
        // A source's pitch range is inherited; a vanished file keeps nothing on import.
        json!({"op": "pitch_range", "clip": "clip#6", "min": -5.0, "max": 7.0}),
        add(json!({"name": "True inherited", "startSec": 47.0, "sourcePath": "<media>/true.wav"})),
        json!({"op": "rm", "file": "<media>/true.wav"}),
        add(json!({"name": "True gone", "startSec": 48.0, "sourcePath": "<media>/true.wav"})),
        import(json!({"audioPath": "<media>/true.wav", "startSec": 49.0})),
        bulk(
            json!([
                template(
                    "track_ref",
                    "Same source twice A",
                    42.0,
                    1.0,
                    json!({"sourcePath": "<media>/fake.wav"})
                ),
                template(
                    "track_ref",
                    "Same source twice B",
                    43.0,
                    1.0,
                    json!({"sourcePath": "<media>/fake.wav"})
                ),
                template(
                    "track_ref",
                    "Copy of copy",
                    44.0,
                    0.5,
                    json!({"sourceClipId": "clip#5"})
                ),
            ]),
            false,
        ),
    ]
}

#[test]
fn clip_create_trace_matches_fixture() {
    let mut policies = Policies {
        channel: ChannelImportPolicy {
            mode: "smart".to_string(),
            ..ChannelImportPolicy::default()
        },
        clip: ClipPolicy::default(),
    };
    check_trace(
        "clip-create-trace.json",
        script(),
        seed(),
        |tl, names, op| run(tl, names, &mut policies, op),
        summary,
    );
}
