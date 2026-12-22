use super::*;
use hifishifter_plugin_core::sync;

/// A confirmed host creation that flowed back does not wait for neural PCM; an unauthorized
/// source stays explicitly pending with no readable path.
#[test]
fn goal_feedback_media_receipt_returns_before_audio_is_ready() {
    let host = crate::host::reaper::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let track = api.ui_track(&|| true).unwrap();
    let geometry = track.items[0].geometry.clone();
    let document = DocumentSession::new(987654);
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track.clone());
    let mut timeline = hifishifter_kernel::state::TimelineState::default();
    document.present_host_inventory(&mut timeline, "fast-");
    let mut payload = serde_json::to_value(timeline.to_payload()).unwrap();
    let receipt = MediaReceipt {
        created: vec![(track.guid.clone(), geometry)],
        deleted: vec![],
    };
    assert!(receipt.matches(&document, "fast-", &mut payload));
    assert_eq!(payload["host_audio_pending"], true);
    assert!(payload["clips"][0]["source_path"].is_null());
    payload["clips"][0]["start_sec"] = json!(99.);
    assert!(!receipt.matches(&document, "fast-", &mut payload));
    document.close();
}

fn clipboard(count: usize) -> ClipboardItems {
    let mut before:Clip=serde_json::from_value(json!({"id":"clip","track_id":"track","name":"ka","start_sec":1.,"length_sec":0.1,
            "takes":[{"id":"take","source_path":"source","source_start_sec":0.,"source_end_sec":0.1}]})).unwrap();
    before.normalize_takes();
    ClipboardItems {
        format: FORMAT.into(),
        version: 1,
        kind: "clips".into(),
        origin_sec: 1.,
        tracks: vec![ClipboardTrack {
            name: "人力测试".into(),
        }],
        items: (0..count)
            .map(|index| {
                let mut before = before.clone();
                before.start_sec += index as f64 * 0.11;
                ClipboardItem {
                    track: 0,
                    chunk: "<ITEM>".into(),
                    before,
                    seed: None,
                }
            })
            .collect(),
    }
}

/// Saves the full data independently first, then decodes; no live item is referenced, so the
/// relative positions of a hundred short clips survive a cut.
#[test]
fn native_clipboard_decode_keeps_hundred_short_clip_offsets() {
    let bytes = serde_json::to_vec(&clipboard(100)).unwrap();
    let decoded = decode(&bytes).unwrap();
    assert_eq!(decoded.items.len(), 100);
    assert_eq!(decoded.tracks[0].name, "人力测试");
    assert!((decoded.items[99].before.start_sec - 1. - 99. * 0.11).abs() < 1e-12);
    assert_eq!(decoded.items[0].before.length_sec, 0.1);
}
/// Real edits are not default source start/rate: with the Clip projection omitted in storage it
/// must be restored from the Take, so do not test only the 0/1 sample.
#[test]
fn native_clipboard_decode_restores_slipped_and_stretched_take_geometry() {
    let mut object = clipboard(1);
    let before = &mut object.items[0].before;
    before.takes[0].source_start_sec = 2.75;
    before.takes[0].source_end_sec = 3.;
    before.takes[0].playback_rate = 2.5;
    before.normalize_takes();
    let decoded = decode(&serde_json::to_vec(&object).unwrap()).unwrap();
    let copied = &decoded.items[0].before;
    assert_eq!(copied.source_start_sec(), 2.75);
    assert_eq!(copied.playback_rate(), 2.5);
    assert_eq!(copied.length_sec, 0.1);
}
/// Param and clip both take part in shortcut routing; clips data not belonging to this native
/// protocol is rejected.
#[test]
fn native_clipboard_kind_routes_clips_without_breaking_parameter_paste() {
    assert_eq!(
        clipboard_kind(&json!({"kind":"param","version":2})),
        Some("param")
    );
    assert_eq!(
        clipboard_kind(&json!({"kind":"clips","format":FORMAT,"version":1})),
        Some("clips")
    );
    assert_eq!(
        clipboard_kind(&json!({"kind":"clips","format":"foreign","version":1})),
        None
    );
}

/// An external clipboard's track index, geometry, type and version must be rejected first and
/// never trigger a host creation.
#[test]
fn native_clipboard_decode_rejects_invalid_slots_geometry_and_foreign_formats() {
    for variant in 0..5 {
        let mut data = clipboard(1);
        match variant {
            0 => data.items[0].track = 99,
            1 => data.items[0].before.length_sec = -1.,
            2 => data.origin_sec = 2.,
            3 => data.version = 99,
            _ => data.format = "foreign".into(),
        }
        assert!(decode(&serde_json::to_vec(&data).unwrap()).is_err());
    }
    let mut unused = clipboard(1);
    unused.tracks.push(ClipboardTrack {
        name: "unused".into(),
    });
    assert!(decode(&serde_json::to_vec(&unused).unwrap()).is_err());
    assert!(decode(&serde_json::to_vec(&clipboard(MAX_CLIPS + 1)).unwrap()).is_err());
}
