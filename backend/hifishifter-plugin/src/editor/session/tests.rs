//! 会话 actor 的**测试支撑与回归测试**（自 `session.rs` 内联模块机械外移）。
//!
//! 【为什么不是 `#[cfg(test)]`】`workspace_fixture` 也被格式外壳的测试
//! （`hifishifter-vst3`）使用；`test-support` 特性让它在产品构建里依然不存在，
//! 同时对外壳的测试构建可见。判据见 format_feature_boundary。

use super::*;

/// 等后台投影线程"追上来"的上限。
///
/// 【为什么是 30 秒】这些断言判的是**最终一致**：宿主时钟或文档改动最终反映到
/// `editor.timeline`，而投影是另一个线程在做。4 核 runner 跑整包测试时 CPU 是满的，
/// 5 秒的窗口实测会输掉（`host_cursor_is_absolute_once_and_tracks_stopped_seeks`
/// 在 CI 上偶发红、本地连跑全过）。30 秒对"真的挂了"仍然是一道明确判据，而且同
/// 文件里等后台收敛的用例本来就有用 30 / 60 秒的。
const PROJECTION_CATCH_UP: Duration = Duration::from_secs(30);

/// 等 actor 回执的上限。
///
/// 【为什么不是 5 秒】这些用例往 actor 投一条命令、再等它回信。命令本身可能是
/// "两条长轨原子更新"这类要真算几十秒的活，而 runner 同时在跑另外几百条用例。
/// `linux-aarch64` 上 `two_long_tracks_update_atomically_with_old_ready_audio_inside_pcm_budget`
/// 就是在这里 5 秒超时的（本模块的 `call` 助手）。等不到仍然是失败，只是不再把
/// "机器慢"判成"actor 挂了"。
const ACTOR_REPLY_TIMEOUT: Duration = Duration::from_secs(30);

/// 同上，但允许容差。
///
/// 【为什么需要容差】权威是**源域**的：工程帧上的那一笔要按 clip 的源窗口重采样，
/// 两者不整除时落不到整数源帧上。断言"这一笔有没有落盘"因此要看"有没有接近它的
/// 取值"，而不是逐位相等。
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
use crate::render::ownership::region_owners;
use crate::render::source::SourcePcm;
use ara2_bridge::core::ApiGeneration;
use ara2_bridge::plugin::ExtensionRoles;

/// 建一个**真的录过一段**的 Capture 实例：没有 ARA 文档，素材来自输入总线。
fn capture_owner_with_a_take() -> Arc<ExtensionOwner> {
    let owner = Arc::new(ExtensionOwner::default());
    owner.set_setup_sample_rate(48_000.0);
    // 绑定窗口关闭且没有绑定 ⇒ 形态是 Capture（宿主没给 ARA）。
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
        capture.on_block(crate::capture::InputBlock {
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

/// 只替代真实DAW的建图/授权边界；使用真正owner、native扩展、actor与state编码。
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

pub(crate) fn fixture() -> (ModelHandle, Arc<ExtensionOwner>, Box<u8>) {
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
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline) = Some(timeline);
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
        crate::ara::AraPlaybackRegion {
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
    // SAFETY: identity和扩展owner在所有测试调用期间存活。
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

/// 两真实组件使用同源的不同区域，测试原actor而不是拼接UI快照。
pub fn workspace_fixture() -> (ModelHandle, Vec<Arc<ExtensionOwner>>, Vec<Box<u8>>) {
    let (model, a, first) = fixture();
    let document = model.session();
    {
        let mut host = document
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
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
    // SAFETY: 模型、两owner和真实region身份由返回值保留。
    unsafe {
        let ext = &*raw;
        ((*ext.playbackRendererInterface).addPlaybackRegion.unwrap())(
            ext.playbackRendererRef,
            key as *mut _,
        );
    }
    (model, vec![a, b], vec![first, second])
}

/// 与已有WORLD oracle相同的谐波源，双轨同源但持久modification身份不同。
fn task34_world_fixture() -> (ModelHandle, Vec<Arc<ExtensionOwner>>, Vec<Box<u8>>) {
    let (model, owners, ids) = workspace_fixture();
    let document = model.session();
    {
        let mut known = document
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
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

// Topic suites are test-only; `test-support` builds expose just the fixtures above.
#[cfg(test)]
mod actor_render;
#[cfg(test)]
mod capture_session;
#[cfg(test)]
mod display_inventory;
#[cfg(test)]
mod host_sync;
#[cfg(test)]
mod pcm_sources;
#[cfg(test)]
mod pitch_apply;
#[cfg(test)]
mod render_output;
#[cfg(test)]
mod syllables;
#[cfg(test)]
mod task34_world;
#[cfg(test)]
mod workspace;
