use super::*;
use hifishifter_plugin_core::sync;

/// **A MIDI clip's media state is `midi_ready`, not `ready`.** Their readers differ on "fetch
/// PCM?": a `ready` reader asks for a waveform, but a MIDI item has no authorizable source (a
/// field log `media ready=8` hid that 7 of 8 were MIDI).
#[test]
fn midi_clips_report_midi_ready_not_audio_ready() {
    let document = DocumentSession::new(40_003);
    let mut payload = serde_json::json!({
        "clips": [
            {"id": "ara-region-7", "track_id": "t", "start_sec": 0.0, "length_sec": 1.0,
             "midi_role": "midi_take"},
            {"id": "ara-region-8", "track_id": "t", "start_sec": 1.0, "length_sec": 1.0,
             "source_path": "C:/a.wav"},
        ],
    });
    document.decorate_host_media_locked(&mut payload, "");
    assert_eq!(
        payload["clips"][0]["host_media"], "midi_ready",
        "MIDI 内容没有音频通路；报 ready 会让调用方去要一份不存在的 PCM"
    );
    assert_eq!(payload["clips"][1]["host_media"], "ready");
    // Wait timers and reason codes must not appear on MIDI clips.
    assert!(payload["clips"][0].get("host_media_reason").is_none());
    assert!(payload["clips"][0].get("wait_seconds").is_none());
    document.close();
}

/// **A MIDI item has no ARA region but must still appear in the workspace.** Its clip only carries
/// the host inventory's track id while workspace track rows come from the region side; the old
/// parent-chain solve failed on that, so one MIDI item could make the whole timeline unopenable.
#[test]
fn a_midi_item_without_any_region_does_not_break_the_workspace_timeline() {
    let document = DocumentSession::new(40_004);
    *document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline) = Some(
        serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"host-track-{midi}","name":"MIDI","order":0}],
            "clips":[{
                "id":"ara-item-{midi}", "track_id":"host-track-{midi}", "name":"MIDI",
                "start_sec":0.0, "length_sec":2.0,
                "takes":[{"id":"t","midi_take":{"role":"midi_take","notes":[],"length_sec":2.0}}]
            }],
            "bpm":120,"project_sec":2.0
        }))
        .unwrap(),
    );
    let timeline = document
        .workspace_timeline_locked()
        .expect("MIDI item 不得让工作区时间线整体失败");
    assert_eq!(timeline.clips.len(), 1, "MIDI clip 必须仍然可见");
    assert!(
        timeline
            .tracks
            .iter()
            .any(|track| track.id == "host-track-{midi}"),
        "它的轨道必须被呈现出来（否则片段没有落脚处）"
    );
}

/// **MIDI content is not "waiting for host audio".** A MIDI item never has an authorizable audio
/// source, so a missing `source_path` is its normal shape.
#[test]
fn a_midi_clip_is_ready_instead_of_waiting_for_host_audio() {
    let document = DocumentSession::new(40_005);
    let mut payload = serde_json::json!({
        "clips": [{
            "id": "ara-item-{midi}", "track_id": "t",
            "start_sec": 0.0, "length_sec": 2.0,
            "midi_role": "midi_take", "midi_take_note_count": 0
        }],
    });
    document.decorate_host_media_locked(&mut payload, "");
    // `midi_ready` rather than `ready`: see `midi_clips_report_midi_ready_not_audio_ready`.
    assert_eq!(
        payload["clips"][0]["host_media"], "midi_ready",
        "MIDI 内容没有音频可等，不得被标成占位，也不得冒充音频就绪"
    );
    assert!(payload["clips"][0].get("wait_seconds").is_none());
}

/// **The criterion is `midi_role`, not the note count.** A take whose notes were all deleted is
/// still a MIDI take (host `TakeIsMidi`, see the read-back check in `host/reaper/midi.rs`);
/// keying on `midi_take_note_count > 0` would drop "delete all notes" into the audio placeholder
/// branch. Role present => `midi_ready`; role absent => still an audio placeholder.
#[test]
fn the_midi_role_decides_not_the_note_count() {
    let document = DocumentSession::new(40_006);
    let mut with_role = serde_json::json!({
        "clips": [{ "id": "ara-item-{midi}", "track_id": "t",
            "start_sec": 0.0, "length_sec": 2.0,
            "midi_role": "midi_take", "midi_take_note_count": 0 }],
    });
    document.decorate_host_media_locked(&mut with_role, "");
    assert_eq!(with_role["clips"][0]["host_media"], "midi_ready");

    let document = DocumentSession::new(40_007);
    let mut without_role = serde_json::json!({
        "clips": [{ "id": "ara-item-{other}", "track_id": "t",
            "start_sec": 0.0, "length_sec": 2.0,
            "midi_take_note_count": 0 }],
    });
    document.decorate_host_media_locked(&mut without_role, "");
    assert_eq!(
        without_role["clips"][0]["host_media"], "pending",
        "没有 MIDI role 的 item 仍是音频占位 —— 音符数不是判据"
    );
}
