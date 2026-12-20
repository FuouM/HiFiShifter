use super::*;
use crate::ara::model::ModelHandle;
use crate::render::extension::ExtensionOwner;
use ara2_bridge::core::ApiGeneration;
use ara2_bridge::plugin::ExtensionRoles;
use hifishifter_plugin_core::sync;
use std::sync::Arc;

pub(super) fn fixture() -> (
    ModelHandle,
    Vec<Arc<ExtensionOwner>>,
    Vec<Box<u8>>,
    Vec<*const ara2_bridge::sys::ARAPlugInExtensionInstance>,
) {
    let model = ModelHandle::new();
    let document = model.session();
    *document.timeline.lock_or_recover_ranked(sync::LockRank::Timeline)=Some(serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"a","name":"same-name","order":0},{"id":"b","name":"same-name","order":1}],"bpm":120,"project_sec":1,
            "clips":[{"id":"ca","name":"A","track_id":"a","start_sec":0,"length_sec":0.5,"takes":[{"id":"ta","source_path":"shared-source"}]},
                {"id":"cb","name":"B","track_id":"b","start_sec":0,"length_sec":0.5,"takes":[{"id":"tb","source_path":"shared-source"}]}]
        })).unwrap());
    let identities = vec![Box::new(0_u8), Box::new(0_u8)];
    let mut owners = vec![];
    let mut interfaces = vec![];
    for (index, id) in ["ca", "cb"].into_iter().enumerate() {
        let key = (&*identities[index] as *const u8) as u64;
        region_owners()
            .lock_or_recover()
            .register(key, document.id, index)
            .unwrap();
        document.clip_ids.lock_or_recover().insert(key, id.into());
        let owner = Arc::new(ExtensionOwner::default());
        let raw = owner
            .bind_to_document(
                document.clone(),
                ApiGeneration::V2Final,
                ExtensionRoles::all(),
                ExtensionRoles::PLAYBACK_RENDERER,
                None,
            )
            .unwrap();
        // SAFETY: region identity and the native extension are kept until the fixture is dropped.
        unsafe {
            let ext = &*raw;
            ((*ext.playbackRendererInterface).addPlaybackRegion.unwrap())(
                ext.playbackRendererRef,
                key as *mut _,
            );
        }
        owners.push(owner);
        interfaces.push(raw);
    }
    document.model_settled.store(true, Ordering::Release);
    (model, owners, identities, interfaces)
}

mod assembly;
mod fades;
mod gain;
mod imports;
mod inventory;
mod locks;
mod midi;
mod reversed;
mod scope;
