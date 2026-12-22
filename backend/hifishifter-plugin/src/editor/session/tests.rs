//! Test support and regression tests of the session actor.
//!
//! The shared document fixtures live in `crate::test_support`; the helpers here need
//! session internals (`UiSink`, `UiRequest`) and stay private to the crate's tests.

use super::*;
use crate::test_support::{fixture, workspace_fixture};
use hifishifter_plugin_core::sync;

/// Upper bound for the background projection thread to catch up. 30 s: these assertions are
/// eventually consistent and a full run on a loaded 4-core runner lost a 5 s window.
const PROJECTION_CATCH_UP: Duration = Duration::from_secs(30);

/// Upper bound for an actor reply; a command may legitimately compute for tens of seconds on a
/// slow runner, which must not be misread as "actor hung".
const ACTOR_REPLY_TIMEOUT: Duration = Duration::from_secs(30);

/// As above, with a tolerance: the authority is in the **source domain**, so a project-frame
/// stroke is resampled by the clip's source window and need not land on an integer source frame.
fn authority_curve_has_near(bytes: &[u8], key: &str, value: f64, tolerance: f64) -> bool {
    let saved: Value = crate::state_codec::decode_component_state_json(bytes);
    if let Some(roots) = saved["edits"]["authority"]["roots"].as_object() {
        if roots.values().any(|root| {
            root["runs"][key].as_array().is_some_and(|runs| {
                runs.iter().any(|run| {
                    run["values"].as_array().is_some_and(|values| {
                        values.iter().any(|v| {
                            v.as_f64()
                                .is_some_and(|sample| (sample - value).abs() <= tolerance)
                        })
                    })
                })
            })
        }) {
            return true;
        }
    }
    let Some(authorities) = saved["edits"]["atlas"]["authorities"].as_object() else {
        return false;
    };
    authorities.values().any(|authority| {
        authority["edits"][key]["runs"]
            .as_array()
            .is_some_and(|runs| {
                runs.iter().any(|run| {
                    run["values"].as_array().is_some_and(|values| {
                        values.iter().any(|v| {
                            v.as_f64()
                                .is_some_and(|sample| (sample - value).abs() <= tolerance)
                        })
                    })
                })
            })
    })
}

use crate::ara::model::ModelHandle;
use crate::render::extension::ExtensionOwner;
use crate::render::source::SourcePcm;

/// Build a Capture instance that **really recorded** a segment: no ARA document, material from
/// the input bus.
fn capture_owner_with_a_take() -> Arc<ExtensionOwner> {
    let owner = Arc::new(ExtensionOwner::default());
    owner.set_setup_sample_rate(48_000.0);
    // Binding window closed and nothing bound: the form is Capture (no ARA from the host).
    owner.note_binding_window_closed_without_ara();
    assert_eq!(
        owner.mode(),
        crate::render::extension::InstanceMode::Capture,
        "这个夹具的全部意义就是宿主没给 ARA"
    );
    let capture = owner.capture();
    capture.note_project_rate(48_000.0);
    capture.start().unwrap();
    let samples: &'static [f32] = Box::leak(vec![0.4_f32; 4096].into_boxed_slice());
    for index in 0..4_i64 {
        capture.on_block(hifishifter_capture::recorder::InputBlock {
            start: index * 4096,
            frames: 4096,
            sample_rate: 48_000.0,
            planes: [Some(samples), Some(samples)],
            playing: true,
        });
    }
    capture.stop().unwrap();
    owner
}

pub(crate) fn wait_for_source_files(editor: &EditorSession) {
    let (reply, receiver) = mpsc::channel();
    let (events, _event_receiver) = mpsc::sync_channel(128);
    let sink = UiSink {
        view_id: "source-files-wait".into(),
        reply,
        events,
        closed: Arc::new(AtomicBool::new(false)),
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        call(
            editor,
            &sink,
            &receiver,
            0,
            "get_timeline_state_lite",
            json!({}),
        );
        if editor.is_loaded() && !editor.source_files_pending() {
            return;
        }
        assert!(Instant::now() < deadline, "{:?}", editor.state());
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn call(
    editor: &EditorSession,
    sink: &UiSink,
    receiver: &mpsc::Receiver<Value>,
    id: u64,
    command: &str,
    args: Value,
) -> Value {
    editor
        .enqueue(UiRequest {
            id,
            command: command.into(),
            args,
            sink: sink.clone(),
            link: None,
        })
        .unwrap();
    let result = receiver.recv_timeout(ACTOR_REPLY_TIMEOUT).unwrap();
    assert_eq!(result["id"], id);
    assert_eq!(result["ok"], true, "{result}");
    result["value"].clone()
}

/// Same harmonic source as the existing WORLD oracle; two tracks share one source but have
/// different persistent modification identities.
fn task34_world_fixture() -> (ModelHandle, Vec<Arc<ExtensionOwner>>, Vec<Box<u8>>) {
    let (model, owners, ids) = workspace_fixture();
    let document = model.session();
    {
        let mut known = document
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        let timeline = known.as_mut().unwrap();
        timeline.project_sec = 2.;
        for track in &mut timeline.tracks {
            track.compose_enabled = true;
            track.pitch_analysis_algo = PitchAnalysisAlgo::WorldDll;
        }
        for clip in &mut timeline.clips {
            clip.length_sec = 2.;
            clip.takes[0].source_end_sec = 2.;
            clip.normalize_takes();
        }
    }
    for region in document.regions.lock_or_recover().values_mut() {
        region.duration_in_modification_time = 2.;
        region.duration_in_playback_time = 2.;
    }
    let samples = (0..88200)
        .map(|n| {
            let phase = 2. * std::f64::consts::PI * 220. * n as f64 / 44100.;
            (1..=16)
                .map(|harmonic| (phase * harmonic as f64).sin() * 0.2 / harmonic as f64)
                .sum::<f64>() as f32
        })
        .collect();
    let pcm = Arc::new(SourcePcm {
        covered: Vec::new(),
        sample_rate: 44100,
        planes: vec![samples],
        version: 0,
        _reservation: None,
    });
    document
        .edit_sources
        .lock_or_recover()
        .insert("ara://source".into(), pcm.clone());
    document
        .sources
        .lock_or_recover()
        .insert("ara://source".into(), pcm);
    (model, owners, ids)
}

mod actor_render;
mod capture_session;
mod display_inventory;
mod host_sync;
mod pcm_sources;
mod pitch_apply;
mod render_output;
mod syllables;
mod task34_world;
mod workspace;
