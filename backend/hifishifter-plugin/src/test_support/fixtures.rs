//! Shared document fixtures: a real `ModelHandle` with one or two bound ARA regions.
//!
//! Plugin tests across `editor`, `host`, `render` and `capture` build on these, and the
//! format shells (`hifishifter-vst3`) reach them through the `test-support` feature.

use crate::ara::model::ModelHandle;
use crate::render::extension::ExtensionOwner;
use crate::render::ownership::region_owners;
use crate::render::source::SourcePcm;
use ara2_bridge::core::ApiGeneration;
use ara2_bridge::plugin::ExtensionRoles;
use hifishifter_kernel::state::TimelineState;
use hifishifter_plugin_core::sync::{self, MutexExt};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Replaces only the real DAW's graph-building/authorization boundary; uses the real owner,
/// native extension, actor and state encoding.
pub fn fixture() -> (ModelHandle, Arc<ExtensionOwner>, Box<u8>) {
    let model = ModelHandle::new();
    let document = model.session();
    let mut timeline:TimelineState=serde_json::from_value(json!({
        "tracks":[{"id":"track","name":"host","order":0,"pitch_analysis_algo":"none"}],
        "clips":[{"id":"clip","track_id":"track","name":"source","start_sec":0,"length_sec":4.0/44100.0,
            "takes":[{"id":"take","source_path":"ara://source","source_start_sec":0,"source_end_sec":4.0/44100.0}]}],
        "bpm":120,"project_sec":1
    })).unwrap();
    for clip in &mut timeline.clips {
        clip.normalize_takes();
    }
    *document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline) = Some(timeline);
    document.track_bindings.lock_or_recover().insert(
        "track".into(),
        vec![("modification".into(), "ara://source".into())],
    );
    document.edit_sources.lock_or_recover().insert(
        "ara://source".into(),
        Arc::new(SourcePcm {
            covered: Vec::new(),
            sample_rate: 44100,
            planes: vec![vec![0.1, 0.2, 0.3, 0.4]],
            version: 0,
            _reservation: None,
        }),
    );
    let identity = Box::new(0_u8);
    let key = (&*identity as *const u8) as u64;
    region_owners()
        .lock_or_recover()
        .register(key, document.id, 0)
        .unwrap();
    document
        .clip_ids
        .lock_or_recover()
        .insert(key, "clip".into());
    document.regions.lock_or_recover().insert(
        key,
        hifishifter_ara::mapping::AraPlaybackRegion {
            audio_source_persistent_id: "ara://source".into(),
            audio_modification_persistent_id: "modification".into(),
            duration_in_modification_time: 4.0 / 44100.0,
            duration_in_playback_time: 4.0 / 44100.0,
            ..Default::default()
        },
    );
    let owner = Arc::new(ExtensionOwner::default());
    let raw = owner
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::PLAYBACK_RENDERER | ExtensionRoles::EDITOR_RENDERER,
            None,
        )
        .unwrap();
    // SAFETY: the identity and the extension owner outlive every test call.
    unsafe {
        let ext = &*raw;
        ((*ext.playbackRendererInterface).addPlaybackRegion.unwrap())(
            ext.playbackRendererRef,
            key as *mut _,
        );
    }
    document.model_settled.store(true, Ordering::Release);
    (model, owner, identity)
}

/// Two real components use different regions of the same source; tests drive the actual
/// actor instead of stitching UI snapshots.
pub fn workspace_fixture() -> (ModelHandle, Vec<Arc<ExtensionOwner>>, Vec<Box<u8>>) {
    let (model, a, first) = fixture();
    let document = model.session();
    {
        let mut host = document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let host = host.as_mut().unwrap();
        let mut track = host.tracks[0].clone();
        track.id = "b".into();
        track.order = 1;
        host.tracks.push(track);
        let mut clip = host.clips[0].clone();
        clip.id = "cb".into();
        clip.track_id = "b".into();
        host.clips.push(clip);
    }
    document.track_bindings.lock_or_recover().insert(
        "b".into(),
        vec![("modification-b".into(), "ara://source".into())],
    );
    let second = Box::new(0_u8);
    let key = (&*second as *const u8) as u64;
    region_owners()
        .lock_or_recover()
        .register(key, document.id, 1)
        .unwrap();
    document.clip_ids.lock_or_recover().insert(key, "cb".into());
    let mut region = document
        .regions
        .lock_or_recover()
        .values()
        .next()
        .unwrap()
        .clone();
    region.audio_modification_persistent_id = "modification-b".into();
    document.regions.lock_or_recover().insert(key, region);
    let b = Arc::new(ExtensionOwner::default());
    let raw = b
        .bind_to_document(
            document.clone(),
            ApiGeneration::V2Final,
            ExtensionRoles::all(),
            ExtensionRoles::PLAYBACK_RENDERER | ExtensionRoles::EDITOR_RENDERER,
            None,
        )
        .unwrap();
    // SAFETY: the model, both owners and the real region identities are kept alive by the
    // return value.
    unsafe {
        let ext = &*raw;
        ((*ext.playbackRendererInterface).addPlaybackRegion.unwrap())(
            ext.playbackRendererRef,
            key as *mut _,
        );
    }
    (model, vec![a, b], vec![first, second])
}
