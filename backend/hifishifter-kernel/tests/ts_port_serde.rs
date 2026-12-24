//! Serde samples for the TypeScript port's reader and writer.
//!
//! The TS backend (docs/plans/2026-12-20-ts-port.md) reads and writes kernel types with a
//! schema generated from these sources (`scripts/ts-port/gen_kernel_schema.py`) plus a few
//! hand-written codecs. This test pins what the kernel does with a set of inputs that cover
//! every serde feature the schema uses: aliases, defaults, skipped fields, legacy forms,
//! internally and externally tagged enums, `#[serde(other)]`, `from = "Wire"`, f32 vs f64,
//! 64-bit integers and sorted maps. For each input it records the kernel's JSON
//! (`serde_json::to_string`) and MessagePack (`rmp_serde::to_vec_named`) output; the TS test
//! (`frontend/src/tsBackend/serde/serdeSamples.parity.test.ts`) must produce the same.
//!
//! It also pins the hand-written `Default` values the TS side copies.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_serde`.

use base64::Engine as _;
use hifishifter_kernel::config::{
    AutoBackupSettings, ChannelImportPolicy, ExportSettings, FileBrowserViewSettings,
    FolderImportSettings, McpSettings, MidiEditorSettings, RecordingSettings, RenderCacheSettings,
    SearchSettings, SilenceDetectSettings, TimelineSnapSettings, UiSettings,
};
use hifishifter_kernel::midi_take::{MidiPreviewSettings, MidiTakeData, PitchSourceOptions};
use hifishifter_kernel::param_blocks::ParamBlockEditSet;
use hifishifter_kernel::project::ProjectFile;
use hifishifter_kernel::state::{
    Clip, ClipTake, PluginMusicalContext, TimelineState, Track, TrackParamsState,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ts-port/serde-samples.json")
}

/// One case: decode `input` as `T`, then write it back in both formats.
fn case<T: DeserializeOwned + Serialize>(name: &str, ty: &str, input: Value) -> Value {
    let input_text = serde_json::to_string(&input).unwrap();
    let value: T = serde_json::from_str(&input_text)
        .unwrap_or_else(|e| panic!("{name}: the kernel rejects the input: {e}"));
    let msgpack = rmp_serde::to_vec_named(&value).unwrap();
    // The kernel must read its own MessagePack back to the same value.
    let reread: T = rmp_serde::from_slice(&msgpack).unwrap();
    assert_eq!(
        serde_json::to_string(&reread).unwrap(),
        serde_json::to_string(&value).unwrap(),
        "{name}: MessagePack round trip"
    );
    json!({
        "name": name,
        "type": ty,
        "input": input_text,
        "json": serde_json::to_string(&value).unwrap(),
        "msgpack": base64::engine::general_purpose::STANDARD.encode(&msgpack),
    })
}

fn midi_take_input() -> Value {
    json!({
        "pitch_source": { "channels": 5, "flatten": "lowest", "fill_gaps": true },
        "pitch_target": { "kind": "clip", "clip_id": "clip_ref" },
        "role": "pitch_reference",
        "notes": [
            { "startSec": 0.0, "endSec": 0.5, "note": 60.1, "velocity": 100, "channel": 0 },
            { "start_sec": 0.5, "end_sec": 1.25, "note": 64.0, "velocity": 90, "channel": 2,
              "muted": true, "release_velocity": 64 }
        ],
        "expression": [
            { "time_sec": 0.0, "kind": { "type": "control_change", "channel": 0, "controller": 7, "value": 100 } },
            { "time_sec": 0.1, "kind": { "type": "pitch_bend", "channel": 0, "value": -8192 } },
            { "time_sec": 0.2, "kind": { "type": "program_change", "channel": 1, "program": 5 } },
            { "time_sec": 0.3, "kind": { "type": "channel_aftertouch", "channel": 1, "value": 3 } },
            { "time_sec": 0.4, "kind": { "type": "poly_aftertouch", "channel": 1, "key": 60, "value": 4 } },
            { "time_sec": 0.5, "kind": { "type": "sys_ex", "data": [240, 1, 247] } },
            { "time_sec": 0.6, "kind": { "type": "meta", "kind": 1, "data": [104, 105] } },
            { "time_sec": 0.7, "kind": { "type": "raw", "data": [144, 60, 0] } }
        ],
        "length_sec": 4.0,
        "source_bpm": 128.5,
        "ticks_per_beat": 480,
        "tempo_map": [{ "time_sec": 0.0, "bpm": 128.5 }],
        "time_signatures": [{ "time_sec": 0.0, "numerator": 7, "denominator": 8 }],
        "key_signatures": [{ "time_sec": 0.0, "sharps_flats": -3, "minor": true }],
        "name": "lead",
        "content_hash": "ignored-on-write",
        "preview": { "gain_db": -6.5, "timbre": "saw" }
    })
}

fn take_input() -> Value {
    json!({
        "id": "take_1",
        "name": "lead.wav",
        "gain": 0.8,
        "source_path": "/media/lead.wav",
        "source_path_relative": "media/lead.wav",
        "duration_sec": 6.0,
        "duration_frames": 288000,
        "source_sample_rate": 48000,
        "source_file_fingerprint": 18446744073709551557u64,
        "content_id": "c1",
        "content_identity": { "token": "file:///media/lead.wav" },
        "waveform_preview": [0.1, -0.25, 1.0e-7],
        "pitch_range": { "min": 48.5, "max": 72.25 },
        "trim_start_sec": 1.0,
        "trim_end_sec": 5.0,
        "playback_rate": 1.1,
        "reversed": true,
        "loop_enabled": true,
        "channel_mode": 3,
        "source_channels": 2,
        "channel_decision": { "origin": 1, "verdict": 5, "fingerprint": 12345678901234567890u64,
                              "policySig": 9007199254740993u64, "regionQ": [-5, 1200] },
        "midi_note_data": [{ "start_sec": 0.0, "end_sec": 1.0, "note": 61.0, "velocity": 1, "channel": 0 }],
        "midi_fill_gaps": true,
        "midi_take": midi_take_input(),
        "syllable_analysis": {
            "algorithm": "hfspeaks", "algorithmVersion": 2, "sourceDigest": "abc",
            "sourceSpansSec": [{ "startSec": 0.0, "endSec": 0.5, "midiNote": 60, "eventId": "e1" }],
            "analyzedWindowSec": [0.0, 4.0]
        },
        "game_block_baseline": {
            "revision": 3, "algorithm": "game", "algorithmVersion": 1,
            "sourceSpansSec": [{ "startSec": 1.0, "endSec": 2.0 }],
            "analyzedWindowSec": [0.0, 6.0]
        },
        "stretch_markers": [{ "offset_sec": 0.0, "position_sec": 1.5, "velocity_change": 0.25 }],
        "envelopes": { "frame_period_ms": 5.0, "curves": { "volume": [1.0, 0.5], "pan": [0.0] } }
    })
}

fn edit_set_input() -> Value {
    let span = |clip: &str, start: f64| {
        json!({ "clipId": clip, "takeId": "take_1", "cycle": 0, "sourceStartSec": start,
                "sourceEndSec": start + 0.5, "label": "syllable" })
    };
    json!({
        "schemaVersion": 1,
        "revision": 7,
        "blocks": [
            { "id": "b1", "geometry": { "kind": "take", "members": [span("clip_1", 0.0)] },
              "value": 0.25, "createdSeq": 1,
              "baseCover": { "spans": [span("clip_1", 0.0)], "full": true } },
            { "id": "b2", "geometry": { "kind": "root", "span": { "startSec": 1.0, "endSec": 2.0 } },
              "deleted": true, "manual": true, "transitionOutSec": 0.05, "createdSeq": 2 },
            { "id": "b3", "geometry": { "kind": "take", "members": [] }, "createdSeq": 3,
              "groupedFrom": [
                  { "id": "b3a", "geometry": { "kind": "take", "members": [span("clip_2", 0.5)] } },
                  { "id": "b3b", "geometry": { "kind": "root", "span": { "startSec": 3.0, "endSec": 3.5 } } }
              ] },
            { "id": "b4", "geometry": { "kind": "group", "children": [
                  { "id": "b4a", "geometry": { "kind": "root", "span": { "startSec": 4.0, "endSec": 4.5 } } }
              ] }, "createdSeq": 4 }
        ]
    })
}

fn cases() -> Vec<Value> {
    vec![
        case::<ClipTake>(
            "take: every field, aliases, legacy MIDI forms",
            "ClipTake",
            take_input(),
        ),
        case::<ClipTake>(
            "take: minimal (defaults)",
            "ClipTake",
            json!({ "id": "take_min" }),
        ),
        case::<Clip>(
            "clip: legacy flat media fields, formant morph defaults",
            "Clip",
            json!({
                "id": "clip_1", "track_id": "track_main", "name": "lead", "start_sec": 2.0,
                "length_sec": 4.0, "source_path": "/media/lead.wav", "gain": 0.5,
                "trim_start_sec": 0.5, "fade_in_curve": "sine", "fade_in_sec": 0.1,
                "fade_out_shape": 2.0, "fade_in_s": -0.5, "extra_curves": { "breath": [0.5] },
                "extra_params": { "formant": 1.5 }, "formant_morph": { "enabled": true },
                "loop_period_sec": 3.5, "takes": [{ "id": "take_1", "gain": 0.25 }],
                "active_take_id": "take_1", "clip_playback_rate": 0.75, "clip_gain": 2.0,
                "muted": true, "snap_offset_sec": 0.25, "group_id": "g1"
            }),
        ),
        case::<TrackParamsState>(
            "params: sorted maps, param block edit set v1 with groupedFrom",
            "TrackParamsState",
            json!({
                "frame_period_ms": 10.0,
                "pitch_orig": [60.0, 60.5],
                "pitch_edit": [61.0, 0.0],
                "pitch_edit_user_modified": true,
                "tension_edit": [0.1],
                "extra_curves": { "zeta": [1.0], "alpha": [0.5, 0.25], "mid": [] },
                "extra_params": { "z": 1.0, "a": 0.1, "m": 2.0 },
                "extra_params_removed": ["y", "b"],
                "param_block_edits": edit_set_input()
            }),
        ),
        case::<TimelineState>(
            "timeline: tracks, unknown algo, tempo map with scale",
            "TimelineState",
            json!({
                "tracks": [
                    { "id": "track_main", "name": "Main", "order": 0, "volume": 0.7,
                      "pitch_analysis_algo": "world_dll", "color": "#4a8fd1" },
                    { "id": "track_2", "name": "Child", "parent_id": "track_main", "order": 1,
                      "pitch_analysis_algo": "some_future_algo" },
                    { "id": "track_3", "name": "Vs", "order": 2, "pitch_analysis_algo": "vslib" }
                ],
                "clips": [],
                "bpm": 140.0,
                "project_sec": 64.0,
                "selected_track_id": "track_main",
                "tempo_map": [
                    { "id": "t0", "positionSec": 0.0, "bpm": 140.0, "numerator": 3, "denominator": 4,
                      "scale": { "key": "D", "notes": [2, 4, 6] } },
                    { "id": "t1", "positionSec": 8.0, "bpm": 70.5 }
                ],
                "disabled_group_ids": ["g1"],
                "params_by_root_track": { "track_main": { "pitch_orig": [60.0] } }
            }),
        ),
        case::<Track>(
            "track: defaults",
            "Track",
            json!({ "id": "t", "name": "T", "order": 3 }),
        ),
        case::<ProjectFile>(
            "project: notebook, custom scale, media registry, synth config",
            "ProjectFile",
            json!({
                "version": 8,
                "name": "Song",
                "notes_markdown": "# Notes",
                "notebook_assets": {
                    "a2": { "kind": "clip_payload", "ext": "json", "byte_len": 2,
                            "meta": { "clipCount": 2, "durationSec": 1.5, "nested": [1, 2.5, null, "x"] },
                            "data": "e30=" },
                    "a1": { "ext": "png" }
                },
                "timeline": { "tracks": [], "clips": [], "bpm": 120.0, "project_sec": 32.0 },
                "base_scale": "Am",
                "beats_per_bar": 3,
                "grid_size": "1/8",
                "use_custom_scale": true,
                "custom_scale": { "id": "c", "name": "Mine", "notes": [0, 3, 7] },
                "media_registry": [{ "id": "m1", "original_path": "/a.wav", "relative_path": "a.wav",
                                     "sha256": [0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,
                                                20,21,22,23,24,25,26,27,28,29,30,255] }],
                "synth_config": { "default_pipeline": "world_vocoder", "stretch_algorithm_override": "soundtouch",
                                  "hifigan_mel_stretch_override": false },
                "save_undo_history": true
            }),
        ),
        case::<ProjectFile>(
            "project: v1 minimal",
            "ProjectFile",
            json!({ "version": 1, "name": "Old",
                    "timeline": { "tracks": [], "clips": [], "bpm": 99.5, "project_sec": 10.0 } }),
        ),
    ]
}

fn defaults() -> Value {
    json!({
        "MidiPreviewSettings": serde_json::to_string(&MidiPreviewSettings::default()).unwrap(),
        "ParamBlockEditSet": serde_json::to_string(&ParamBlockEditSet::default()).unwrap(),
        "PitchSourceOptions": serde_json::to_string(&PitchSourceOptions::default()).unwrap(),
        // Settings (stage G).
        "AutoBackupSettings": serde_json::to_string(&AutoBackupSettings::default()).unwrap(),
        "ChannelImportPolicy": serde_json::to_string(&ChannelImportPolicy::default()).unwrap(),
        "ExportSettings": serde_json::to_string(&ExportSettings::default()).unwrap(),
        "FileBrowserViewSettings":
            serde_json::to_string(&FileBrowserViewSettings::default()).unwrap(),
        "FolderImportSettings": serde_json::to_string(&FolderImportSettings::default()).unwrap(),
        "McpSettings": serde_json::to_string(&McpSettings::default()).unwrap(),
        "MidiEditorSettings": serde_json::to_string(&MidiEditorSettings::default()).unwrap(),
        "PluginMusicalContext": serde_json::to_string(&PluginMusicalContext::default()).unwrap(),
        "RecordingSettings": serde_json::to_string(&RecordingSettings::default()).unwrap(),
        "RenderCacheSettings": serde_json::to_string(&RenderCacheSettings::default()).unwrap(),
        "SearchSettings": serde_json::to_string(&SearchSettings::default()).unwrap(),
        "SilenceDetectSettings": serde_json::to_string(&SilenceDetectSettings::default()).unwrap(),
        "TimelineSnapSettings": serde_json::to_string(&TimelineSnapSettings::default()).unwrap(),
        "UiSettings": serde_json::to_string(&UiSettings::default()).unwrap(),
    })
}

/// MIDI content hashes (`MidiTakeData::refresh_hash`, BLAKE3 over canonical JSON): render
/// keys depend on them, and the hash is never written to a file, so it is pinned here. The
/// long case spans several BLAKE3 chunks.
fn midi_hashes() -> Value {
    let hash = |input: Value| {
        let mut data: MidiTakeData = serde_json::from_value(input).unwrap();
        data.normalize();
        data.refresh_hash();
        json!({
            "input": serde_json::to_string(&serde_json::to_value(&data).unwrap()).unwrap(),
            "contentHash": data.content_hash,
        })
    };
    let long_notes: Vec<Value> = (0..80)
        .map(|i| {
            json!({ "start_sec": f64::from(i) * 0.25, "end_sec": f64::from(i) * 0.25 + 0.2,
                    "note": 48.0 + f64::from(i % 24) + 0.1, "velocity": 64 + i % 50, "channel": i % 16 })
        })
        .collect();
    json!([
        hash(midi_take_input()),
        hash(json!({ "notes": long_notes, "length_sec": 30.0, "source_bpm": 99.25 })),
        hash(json!({})),
    ])
}

#[test]
fn ts_port_serde_samples_match_the_fixture() {
    let actual = json!({ "cases": cases(), "defaults": defaults(), "midiHashes": midi_hashes() });
    let rendered = format!("{}\n", serde_json::to_string_pretty(&actual).unwrap());
    if std::env::var("HFS_UPDATE_TS_PORT_FIXTURES").as_deref() == Ok("1") {
        std::fs::write(fixture_path(), &rendered).unwrap();
        return;
    }
    let on_disk = std::fs::read_to_string(fixture_path()).expect(
        "missing tests/fixtures/ts-port/serde-samples.json; regenerate with \
         HFS_UPDATE_TS_PORT_FIXTURES=1",
    );
    assert_eq!(on_disk.replace("\r\n", "\n"), rendered);
}
