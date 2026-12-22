//! Contract tests for the timeline content fingerprint (advances only on visible changes).

use super::*;

fn timeline() -> TimelineState {
    serde_json::from_value(serde_json::json!({
        "tracks": [{"id": "track", "name": "t", "order": 0}],
        "clips": [{
            "id": "ara-item-a", "track_id": "track", "name": "A",
            "start_sec": 0.0, "length_sec": 2.0,
            "takes": [{"id": "take", "source_start_sec": 0.0, "source_end_sec": 2.0}]
        }],
        "bpm": 120.0, "project_sec": 2.0
    }))
    .unwrap()
}

/// The same timeline hashed twice must be equal, or "unchanged" can never be detected and
/// notifications degrade to unconditional broadcasts.
#[test]
fn the_fingerprint_is_stable_for_identical_timelines() {
    assert_eq!(
        timeline_fingerprint(&timeline()),
        timeline_fingerprint(&timeline())
    );
}

/// Every GUI-visible quantity must change the fingerprint: the guard against "a missed field =
/// the UI stays on the old value", wider than per-field assertions but enough to catch a new
/// field that was not folded in.
#[test]
fn every_user_visible_change_moves_the_fingerprint() {
    let base = timeline_fingerprint(&timeline());
    let mutations: Vec<(&str, fn(&mut TimelineState))> = vec![
        ("clip geometry", |t| t.clips[0].start_sec = 1.0),
        ("clip length", |t| t.clips[0].length_sec = 3.0),
        ("clip name", |t| t.clips[0].name = "B".into()),
        ("clip mute", |t| t.clips[0].muted = true),
        ("clip loop", |t| t.clips[0].loop_enabled = true),
        ("clip window", |t| t.clips[0].source_end_sec = 1.5),
        ("take rate", |t| t.clips[0].takes[0].playback_rate = 2.0),
        ("track name", |t| t.tracks[0].name = "u".into()),
        ("track mute", |t| t.tracks[0].muted = true),
        ("track volume", |t| t.tracks[0].volume = 0.5),
        ("track order", |t| t.tracks[0].order = 3),
        ("bpm", |t| t.bpm = 90.0),
        ("project length", |t| t.project_sec = 9.0),
        ("scale", |t| t.project_scale_notes = vec![0, 1]),
        ("param curve", |t| {
            t.params_by_root_track.insert(
                "track".into(),
                serde_json::from_value(serde_json::json!({"pitch_edit": [1.0, 2.0]})).unwrap(),
            );
        }),
    ];
    for (label, mutate) in mutations {
        let mut changed = timeline();
        mutate(&mut changed);
        assert_ne!(
            timeline_fingerprint(&changed),
            base,
            "{label} 变化必须改变指纹，否则界面会停在旧值"
        );
    }
}

/// **The original pitch line landing must change the fingerprint, or the UI stays on "no
/// original line".** Field case: after capture, analysis fills `pitch_orig` from zeros with real
/// F0 and `plugin_host_changed` is the only generic "refetch" signal; the old fingerprint hashed
/// only `pitch_edit`, so the frontend showed blank until the user drew a stroke.
#[test]
fn a_landed_pitch_baseline_moves_the_fingerprint() {
    let mut timeline = timeline();
    timeline.params_by_root_track.insert(
        "track".into(),
        serde_json::from_value(serde_json::json!({
            "pitch_orig": [0.0, 0.0],
            "pitch_edit": [0.0, 0.0],
        }))
        .unwrap(),
    );
    let before = timeline_fingerprint(&timeline);
    {
        let entry = timeline.params_by_root_track.get_mut("track").unwrap();
        entry.pitch_orig = vec![60.0, 62.0];
        entry.pitch_orig_key = Some("analysis-key".into());
    }
    assert_ne!(
        timeline_fingerprint(&timeline),
        before,
        "分析算完的原线必须让界面重取，否则用户永远等不到那条线"
    );
}

/// Selection must enter the fingerprint (the plugin has no other channel to the GUI); the
/// playhead must **not** (it changes every frame and `get_playback_state` delivers it).
#[test]
fn selection_moves_the_fingerprint_but_the_playhead_does_not() {
    let base = timeline_fingerprint(&timeline());
    let mut playhead = timeline();
    playhead.playhead_sec = 42.0;
    assert_eq!(timeline_fingerprint(&playhead), base);
    let mut selected = timeline();
    selected.selected_clip_id = Some("ara-item-a".into());
    assert_ne!(timeline_fingerprint(&selected), base);
}

/// Build a normalized local MIDI take (not just a legacy pitch-reference mirror).
fn midi_timeline() -> TimelineState {
    let mut tl: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks": [{"id": "track", "name": "t", "order": 0}],
        "clips": [{
            "id": "clip", "track_id": "track", "name": "MIDI",
            "start_sec": 0.0, "length_sec": 2.0,
            "takes": [{
                "id": "take", "name": "take-name",
                "source_start_sec": 0.0, "source_end_sec": 2.0,
                "midi_take": {
                    "notes": [{
                        "start_sec": 0.0, "end_sec": 0.5,
                        "note": 60.0, "velocity": 100, "channel": 0
                    }],
                    "length_sec": 2.0, "name": "take-name"
                }
            }]
        }],
        "bpm": 120.0, "project_sec": 2.0
    }))
    .unwrap();
    tl.normalize_clip_takes();
    tl
}

fn refresh_midi_hash(tl: &mut TimelineState) {
    tl.clips[0].takes[0]
        .midi_take
        .as_mut()
        .expect("midi take")
        .refresh_hash();
}

/// A MIDI edit need not change clip geometry or curves: changing one note's velocity / pitch /
/// channel, or just flipping the pitch_source switch, must still advance the edit fingerprint, or
/// MCP revision, scope CAS and `committed` stay on the old value.
#[test]
fn midi_take_content_and_derived_state_move_both_fingerprints() {
    let base = midi_timeline();
    let base_full = timeline_fingerprint(&base);
    let base_edit = timeline_edit_fingerprint(&base);
    let mutations: Vec<(&str, fn(&mut TimelineState))> = vec![
        ("note pitch", |t| {
            t.clips[0].takes[0].midi_take.as_mut().unwrap().notes[0].note = 61.0;
            refresh_midi_hash(t);
        }),
        ("note velocity", |t| {
            t.clips[0].takes[0].midi_take.as_mut().unwrap().notes[0].velocity = 90;
            refresh_midi_hash(t);
        }),
        ("note channel", |t| {
            t.clips[0].takes[0].midi_take.as_mut().unwrap().notes[0].channel = 1;
            refresh_midi_hash(t);
        }),
        ("note muted", |t| {
            t.clips[0].takes[0].midi_take.as_mut().unwrap().notes[0].muted = true;
            refresh_midi_hash(t);
        }),
        ("note time", |t| {
            let data = t.clips[0].takes[0].midi_take.as_mut().unwrap();
            data.notes[0].start_sec = 0.1;
            data.notes[0].end_sec = 0.6;
            refresh_midi_hash(t);
        }),
        ("midi expression", |t| {
            let data = t.clips[0].takes[0].midi_take.as_mut().unwrap();
            data.expression.push(
                serde_json::from_value(serde_json::json!({
                    "time_sec": 0.25,
                    "kind": {
                        "type": "control_change",
                        "channel": 0, "controller": 64, "value": 127
                    }
                }))
                .unwrap(),
            );
            refresh_midi_hash(t);
        }),
        ("take name", |t| {
            t.clips[0].takes[0].midi_take.as_mut().unwrap().name = "renamed".into();
        }),
        ("pitch-source switch", |t| {
            let data = t.clips[0].takes[0].midi_take.as_mut().unwrap();
            data.pitch_source.enabled = !data.pitch_source.enabled;
        }),
        ("pitch-source options", |t| {
            let data = t.clips[0].takes[0].midi_take.as_mut().unwrap();
            data.pitch_source.options.channels = 0x0001;
            data.pitch_source.options.fill_gaps = true;
        }),
        ("pitch-source target", |t| {
            t.clips[0].takes[0].midi_take.as_mut().unwrap().pitch_target =
                crate::midi_take::PitchSourceTarget::Clip {
                    clip_id: "other-clip".into(),
                    take_id: None,
                };
        }),
        ("preview settings", |t| {
            let data = t.clips[0].takes[0].midi_take.as_mut().unwrap();
            data.preview.enabled = !data.preview.enabled;
        }),
        ("bend range", |t| {
            t.clips[0].takes[0]
                .midi_take
                .as_mut()
                .unwrap()
                .pitch_bend_ranges[0] = 12.0;
        }),
        ("source path", |t| {
            t.clips[0].takes[0].midi_take.as_mut().unwrap().source_path =
                "C:/music/input.mid".into();
        }),
    ];
    for (label, mutate) in mutations {
        let mut changed = midi_timeline();
        mutate(&mut changed);
        assert_ne!(
            timeline_fingerprint(&changed),
            base_full,
            "{label} must move the GUI/render fingerprint"
        );
        assert_ne!(
            timeline_edit_fingerprint(&changed),
            base_edit,
            "{label} must move the MCP edit fingerprint"
        );
    }
}

/// Editing a non-active take must move the fingerprint just like editing the active one.
#[test]
fn an_inactive_midi_take_change_moves_the_fingerprint() {
    let mut tl = midi_timeline();
    let mut second = tl.clips[0].takes[0].clone();
    second.id = "take-2".into();
    second.name = "second".into();
    second.midi_take.as_mut().unwrap().name = "second".into();
    tl.clips[0].takes.push(second);
    let before_full = timeline_fingerprint(&tl);
    let before_edit = timeline_edit_fingerprint(&tl);
    let data = tl.clips[0].takes[1].midi_take.as_mut().unwrap();
    data.notes[0].velocity = 42;
    data.refresh_hash();
    assert_ne!(timeline_fingerprint(&tl), before_full);
    assert_ne!(timeline_edit_fingerprint(&tl), before_edit);
}
