use super::*;
use crate::audio_engine::resource_manager::ResourceManager;
use crate::audio_engine::types::{EngineCommand, EngineSnapshot};
use crate::state::{Clip, TimelineState, TrackParamsState};
use arc_swap::ArcSwap;
use hifishifter_kernel::time_stretch::{update_runtime_stretch_settings, UserStretchAlgorithm};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{mpsc, Arc, Mutex};

fn make_plain_stretch_timeline() -> TimelineState {
    let mut timeline = TimelineState::default();
    let track_id = timeline.tracks[0].id.clone();
    timeline.clips.push({
        let mut clip = Clip::default();
        clip.set_content_id(None);
        clip.loop_period_sec = None;
        clip.takes = vec![];
        clip.active_take_id = None;
        clip.clip_playback_rate = 1.0;
        clip.id = "clip-1".to_string();
        clip.track_id = track_id;
        clip.name = "clip".to_string();
        clip.start_sec = 0.0;
        clip.length_sec = 1.0;
        clip.color = "#ffffff".to_string();
        clip.set_source_path(Some("E:/virtual/test.wav".to_string()));
        clip.set_source_path_relative(None);
        clip.set_duration_sec(Some(1.0));
        clip.set_duration_frames(Some(44_100));
        clip.set_source_sample_rate(Some(44_100));
        clip.set_source_file_mtime(None);
        clip.set_source_file_size(None);
        clip.set_source_file_fingerprint(None);
        clip.set_waveform_preview(None);
        clip.set_pitch_range(None);
        clip.set_gain(1.0);
        clip.clip_gain = 1.0;
        clip.muted = false;
        clip.set_source_start_sec(0.0);
        clip.set_source_end_sec(1.0);
        clip.set_playback_rate(0.75);
        clip.set_reversed(false);
        clip.set_channel_mode(0);
        clip.set_source_channels(None);
        clip.set_loop_enabled(false);
        clip.snap_offset_sec = 0.0;
        clip.fade_in_sec = 0.0;
        clip.fade_out_sec = 0.0;
        clip.fade_in_curve = "sine".to_string();
        clip.fade_out_curve = "sine".to_string();
        clip.fade_in_shape = 0.0;
        clip.fade_out_shape = 0.0;
        clip.fade_in_dir = 0.0;
        clip.fade_out_dir = 0.0;
        clip.fade_in_s = 0.0;
        clip.fade_out_s = 0.0;
        clip.auto_fade_in_sec = 0.0;
        clip.auto_fade_out_sec = 0.0;
        clip.extra_curves = None;
        clip.extra_params = None;
        clip.formant_morph = None;
        clip.group_id = None;
        clip.set_midi_fill_gaps(false);
        clip.set_midi_note_data(None);
        clip
    });
    timeline
}

/// Preview gain must keep 0 and negative takes: 0 can be raised, negative stays inverted.
#[test]
fn preview_gain_preserves_zero_and_take_polarity() {
    let timeline = make_plain_stretch_timeline();
    let clip = &timeline.clips[0];
    assert_eq!(preview_clip_gain(clip, Some(0.0), Some(1.0)), 0.0);
    assert_eq!(preview_clip_gain(clip, Some(2.0), Some(-0.5)), -1.0);
    assert_eq!(preview_clip_gain(clip, Some(16.0), Some(16.0)), 256.0);
}

/// Curve-push criterion regression. These two cases were once missed, leaving stale pitch-line
/// ghosts in the parameter editor: a new clip (right half of a split) and a `length_sec`-only
/// edit (Loop split leaves the source window alone).
#[test]
fn clip_pitch_data_needs_emit_covers_new_and_resized_clips() {
    let clip = make_plain_stretch_timeline().clips.remove(0);

    // New: must emit (the right half of a split gets its curve this way).
    assert!(clip_pitch_data_needs_emit(None, &clip));
    // Unchanged: no emit (or every timeline update would resend the whole curve).
    assert!(!clip_pitch_data_needs_emit(Some(&clip), &clip));

    // Moved.
    let mut moved = clip.clone();
    moved.start_sec += 1.0;
    assert!(clip_pitch_data_needs_emit(Some(&clip), &moved));

    // Length only (Loop split: the source window is untouched).
    let mut shorter = clip.clone();
    shorter.length_sec -= 0.25;
    assert!(clip_pitch_data_needs_emit(Some(&clip), &shorter));

    // Source window only (Slip).
    let mut slipped = clip.clone();
    slipped.set_source_start_sec(slipped.source_start_sec() + 0.25);
    slipped.set_source_end_sec(slipped.source_end_sec() + 0.25);
    assert!(clip_pitch_data_needs_emit(Some(&clip), &slipped));

    // Muted: the curve is no longer drawn, so it must resend (the payload curve becomes empty).
    let mut muted = clip.clone();
    muted.muted = true;
    assert!(clip_pitch_data_needs_emit(Some(&clip), &muted));
}

#[test]
fn track_params_affect_render_detects_curve_and_static_param_changes() {
    let old = TrackParamsState::default();
    let mut new = old.clone();

    assert!(!track_params_affect_render(&old, &new));

    new.tension_edit.push(1.0);
    assert!(track_params_affect_render(&old, &new));

    new = old.clone();
    new.extra_curves
        .insert("breath_gain".to_string(), vec![0.5]);
    assert!(track_params_affect_render(&old, &new));

    new = old.clone();
    new.extra_params.insert("synth_mode".to_string(), 1.0);
    assert!(track_params_affect_render(&old, &new));
}

/// Switching the synth algorithm / Compose must count as a render-settings change. They decide
/// the render key (`renderer_id` / `compose_enabled`) but are not in the clip-level comparison;
/// missing it leaves caches valid and background pre-render idle, so the audio does not change.
#[test]
fn track_render_settings_differ_covers_algo_and_compose() {
    let base = TimelineState::default().tracks[0].clone();
    assert!(!track_render_settings_differ(&base, &base.clone()));

    let mut algo_changed = base.clone();
    algo_changed.pitch_analysis_algo = crate::state::PitchAnalysisAlgo::WorldDll;
    assert!(
        track_render_settings_differ(&base, &algo_changed),
        "切换合成算法必须判定为渲染设置变化"
    );

    let mut compose_changed = base.clone();
    compose_changed.compose_enabled = !base.compose_enabled;
    assert!(
        track_render_settings_differ(&base, &compose_changed),
        "切换 Compose 必须判定为渲染设置变化"
    );
}

/// Cache invalidation works per **root track group**: child-track clips are hit by root changes.
#[test]
fn invalidate_root_group_clips_resolves_child_tracks_to_their_root() {
    let mut timeline = make_plain_stretch_timeline();
    let root_id = timeline.tracks[0].id.clone();
    let mut child = timeline.tracks[0].clone();
    child.id = "child-track".to_string();
    child.parent_id = Some(root_id.clone());
    timeline.tracks.push(child);
    timeline.clips[0].track_id = "child-track".to_string();

    // The clip sits on a child track, but a root-track change must hit it.
    assert!(invalidate_root_group_clips(
        &timeline,
        Some(root_id.as_str())
    ));

    // A child track id is not a root id: passing it must not hit (the resolved root differs).
    assert!(!invalidate_root_group_clips(&timeline, Some("child-track")));

    // An empty track group has nothing to render: false, so callers skip an idle render pass.
    assert!(!invalidate_root_group_clips(
        &timeline,
        Some("no-such-track")
    ));
}

#[test]
fn audio_ready_requeues_stretch_jobs_for_plain_audio_clips() {
    update_runtime_stretch_settings(UserStretchAlgorithm::Signalsmith, false, None, None);

    let timeline = make_plain_stretch_timeline();
    let (engine_tx, _engine_rx) = mpsc::channel::<EngineCommand>();
    let (stretch_tx, stretch_rx) = mpsc::channel();

    let resources = ResourceManager::new(engine_tx.clone());
    let cache = resources.cache().clone();
    let stretch_cache = Arc::new(Mutex::new(ByteBudgetCache::new(8, u64::MAX)));
    let stretch_inflight = Arc::new(Mutex::new(HashSet::new()));
    let snapshot = Arc::new(ArcSwap::from_pointee(EngineSnapshot {
        sample_rate: 44_100,
        duration_frames: 0,
        track_ids: Arc::new(vec![]),
        clips: Arc::new(vec![]),
        midi_preview: Arc::new(hifishifter_kernel::midi_preview::MidiPreviewSchedule::default()),
    }));
    let is_playing = Arc::new(AtomicBool::new(false));
    let play_start_wait = Arc::new(AtomicBool::new(false));
    let target = Arc::new(Mutex::new(None));
    let base_frames = Arc::new(AtomicU64::new(0));
    let position_frames = Arc::new(AtomicU64::new(0));
    let duration_frames = Arc::new(AtomicU64::new(0));
    let meter_state = Arc::new(Mutex::new(HashMap::new()));
    let meter_generation = Arc::new(AtomicU64::new(0));
    let mut last_timeline = Some(Arc::new(timeline));
    let mut last_play_file = None;
    let mut retired_snapshots = RetirementKeeper::<Arc<EngineSnapshot>>::new(3);
    let live_gain = Arc::new(ArcSwap::from_pointee(LiveGainFrame::empty(Arc::new(
        EngineSnapshot::empty(44_100),
    ))));
    let mut live_gain_targets = None;
    let mut retired_live_gains = RetirementKeeper::<Arc<LiveGainFrame>>::new(3);

    let mut worker = EngineWorkerState {
        sr: 44_100,
        is_playing: &is_playing,
        play_start_wait: &play_start_wait,
        target: &target,
        base_frames: &base_frames,
        position_frames: &position_frames,
        duration_frames: &duration_frames,
        snapshot: &snapshot,
        live_gain: &live_gain,
        live_gain_targets: &mut live_gain_targets,
        retired_live_gains: &mut retired_live_gains,
        cache: &cache,
        stretch_cache: &stretch_cache,
        stretch_inflight: &stretch_inflight,
        stretch_tx: &stretch_tx,
        resources: &resources,
        tx: &engine_tx,
        last_timeline: &mut last_timeline,
        last_play_file: &mut last_play_file,
        retired_snapshots: &mut retired_snapshots,
        app_handle: None,
        meter_state: &meter_state,
        meter_generation: &meter_generation,
    };

    handle_audio_ready(&mut worker, (PathBuf::from("E:/virtual/test.wav"), 44_100));

    let job = stretch_rx
        .try_recv()
        .expect("audio_ready should requeue stretch work once source audio becomes available");
    assert!(matches!(
        job.algorithm,
        hifishifter_kernel::time_stretch::StretchAlgorithm::SignalsmithStretch
    ));
}

/// Stop must keep the real stop point: the engine is the single authority on where playback
/// resumes. Regression anchor: `handle_stop` used to zero `position_frames` while natural end /
/// auto pause only froze it, giving two exclusive states for "stop" and a frontend-anchor
/// dependency. Pins: (1) `position_frames` still equals the stop point after Stop; (2)
/// `base_frames` is zero (timeline playback uses absolute frames). File preview must reset to 0.
#[test]
fn stop_preserves_the_real_stop_point_for_timeline_playback() {
    let sample_rate = 48_000u32;
    let (engine_tx, _engine_rx) = mpsc::channel::<EngineCommand>();
    let (stretch_tx, _stretch_rx) = mpsc::channel();

    let resources = ResourceManager::new(engine_tx.clone());
    let cache = resources.cache().clone();
    let stretch_cache = Arc::new(Mutex::new(ByteBudgetCache::new(8, u64::MAX)));
    let stretch_inflight = Arc::new(Mutex::new(HashSet::new()));
    let snapshot = Arc::new(ArcSwap::from_pointee(EngineSnapshot::empty(sample_rate)));
    let is_playing = Arc::new(AtomicBool::new(false));
    let play_start_wait = Arc::new(AtomicBool::new(false));
    let target = Arc::new(Mutex::new(None));
    let base_frames = Arc::new(AtomicU64::new(0));
    let position_frames = Arc::new(AtomicU64::new(0));
    let duration_frames = Arc::new(AtomicU64::new(0));
    let meter_state = Arc::new(Mutex::new(HashMap::new()));
    let meter_generation = Arc::new(AtomicU64::new(0));
    let mut last_timeline = Some(Arc::new(make_plain_stretch_timeline()));
    let mut last_play_file = None;
    let mut retired_snapshots = RetirementKeeper::<Arc<EngineSnapshot>>::new(3);
    let live_gain = Arc::new(ArcSwap::from_pointee(LiveGainFrame::empty(Arc::new(
        EngineSnapshot::empty(44_100),
    ))));
    let mut live_gain_targets = None;
    let mut retired_live_gains = RetirementKeeper::<Arc<LiveGainFrame>>::new(3);

    let mut worker = EngineWorkerState {
        sr: sample_rate,
        is_playing: &is_playing,
        play_start_wait: &play_start_wait,
        target: &target,
        base_frames: &base_frames,
        position_frames: &position_frames,
        duration_frames: &duration_frames,
        snapshot: &snapshot,
        live_gain: &live_gain,
        live_gain_targets: &mut live_gain_targets,
        retired_live_gains: &mut retired_live_gains,
        cache: &cache,
        stretch_cache: &stretch_cache,
        stretch_inflight: &stretch_inflight,
        stretch_tx: &stretch_tx,
        resources: &resources,
        tx: &engine_tx,
        last_timeline: &mut last_timeline,
        last_play_file: &mut last_play_file,
        retired_snapshots: &mut retired_snapshots,
        app_handle: None,
        meter_state: &meter_state,
        meter_generation: &meter_generation,
    };

    handle_play_from(&mut worker, Some(12.5));
    let start_frame = worker.position_frames.load(Ordering::Relaxed);
    assert_eq!(start_frame, 600_000, "12.5s @ 48kHz");
    assert!(worker.is_playing.load(Ordering::Relaxed));

    // Playback advances to the stop point.
    worker.position_frames.store(700_000, Ordering::Relaxed);
    handle_stop(&mut worker);

    assert!(
        !worker.is_playing.load(Ordering::Relaxed),
        "stop must pause"
    );
    assert_eq!(
        worker.base_frames.load(Ordering::Relaxed),
        0,
        "timeline playback always reports absolute frames"
    );
    assert_eq!(
        worker.position_frames.load(Ordering::Relaxed),
        700_000,
        "the stop point must survive so the next play resumes exactly there"
    );

    // Play again: the start point must be that stop point (no frontend anchor needed).
    handle_play_from(&mut worker, Some(700_000.0 / f64::from(sample_rate)));
    assert_eq!(worker.position_frames.load(Ordering::Relaxed), 700_000);
}

/// File-preview stop still resets to 0: its position is not a project-timeline coordinate.
#[test]
fn stop_resets_a_file_preview_position() {
    let (engine_tx, _engine_rx) = mpsc::channel::<EngineCommand>();
    let (stretch_tx, _stretch_rx) = mpsc::channel();
    let resources = ResourceManager::new(engine_tx.clone());
    let cache = resources.cache().clone();
    let stretch_cache = Arc::new(Mutex::new(ByteBudgetCache::new(8, u64::MAX)));
    let stretch_inflight = Arc::new(Mutex::new(HashSet::new()));
    let snapshot = Arc::new(ArcSwap::from_pointee(EngineSnapshot::empty(44_100)));
    let is_playing = Arc::new(AtomicBool::new(false));
    let play_start_wait = Arc::new(AtomicBool::new(false));
    let target = Arc::new(Mutex::new(None));
    let base_frames = Arc::new(AtomicU64::new(44_100));
    let position_frames = Arc::new(AtomicU64::new(22_050));
    let duration_frames = Arc::new(AtomicU64::new(0));
    let meter_state = Arc::new(Mutex::new(HashMap::new()));
    let meter_generation = Arc::new(AtomicU64::new(0));
    let mut last_timeline = None;
    let mut last_play_file = Some((
        PathBuf::from("E:/virtual/example-media.wav"),
        1.0,
        "file".to_string(),
    ));
    let mut retired_snapshots = RetirementKeeper::<Arc<EngineSnapshot>>::new(3);
    let live_gain = Arc::new(ArcSwap::from_pointee(LiveGainFrame::empty(Arc::new(
        EngineSnapshot::empty(44_100),
    ))));
    let mut live_gain_targets = None;
    let mut retired_live_gains = RetirementKeeper::<Arc<LiveGainFrame>>::new(3);

    let mut worker = EngineWorkerState {
        sr: 44_100,
        is_playing: &is_playing,
        play_start_wait: &play_start_wait,
        target: &target,
        base_frames: &base_frames,
        position_frames: &position_frames,
        duration_frames: &duration_frames,
        snapshot: &snapshot,
        live_gain: &live_gain,
        live_gain_targets: &mut live_gain_targets,
        retired_live_gains: &mut retired_live_gains,
        cache: &cache,
        stretch_cache: &stretch_cache,
        stretch_inflight: &stretch_inflight,
        stretch_tx: &stretch_tx,
        resources: &resources,
        tx: &engine_tx,
        last_timeline: &mut last_timeline,
        last_play_file: &mut last_play_file,
        retired_snapshots: &mut retired_snapshots,
        app_handle: None,
        meter_state: &meter_state,
        meter_generation: &meter_generation,
    };

    handle_stop(&mut worker);
    assert_eq!(worker.base_frames.load(Ordering::Relaxed), 0);
    assert_eq!(worker.position_frames.load(Ordering::Relaxed), 0);
    assert!(worker.last_play_file.is_none());
}

/// A render-result push (`RenderedClipsChanged`) must swap in a new snapshot: the only mechanism
/// that releases "wait in place for render" (producer publishes, worker swaps in a snapshot with
/// the latest rendered_pcm, the next audio block re-judges readiness and continues).
#[test]
fn rendered_clips_changed_swaps_in_a_fresh_snapshot() {
    update_runtime_stretch_settings(UserStretchAlgorithm::Signalsmith, false, None, None);

    let timeline = make_plain_stretch_timeline();
    let (engine_tx, _engine_rx) = mpsc::channel::<EngineCommand>();
    let (stretch_tx, _stretch_rx) = mpsc::channel();

    let resources = ResourceManager::new(engine_tx.clone());
    let cache = resources.cache().clone();
    let stretch_cache = Arc::new(Mutex::new(ByteBudgetCache::new(8, u64::MAX)));
    let stretch_inflight = Arc::new(Mutex::new(HashSet::new()));
    let snapshot = Arc::new(ArcSwap::from_pointee(EngineSnapshot::empty(44_100)));
    let is_playing = Arc::new(AtomicBool::new(false));
    let play_start_wait = Arc::new(AtomicBool::new(false));
    let target = Arc::new(Mutex::new(None));
    let base_frames = Arc::new(AtomicU64::new(0));
    let position_frames = Arc::new(AtomicU64::new(0));
    let duration_frames = Arc::new(AtomicU64::new(0));
    let meter_state = Arc::new(Mutex::new(HashMap::new()));
    let meter_generation = Arc::new(AtomicU64::new(0));
    let mut last_timeline = Some(Arc::new(timeline.clone()));
    let mut last_play_file = None;
    let mut retired_snapshots = RetirementKeeper::<Arc<EngineSnapshot>>::new(3);
    let live_gain = Arc::new(ArcSwap::from_pointee(LiveGainFrame::empty(Arc::new(
        EngineSnapshot::empty(44_100),
    ))));
    let mut live_gain_targets = None;
    let mut retired_live_gains = RetirementKeeper::<Arc<LiveGainFrame>>::new(3);

    let mut worker = EngineWorkerState {
        sr: 44_100,
        is_playing: &is_playing,
        play_start_wait: &play_start_wait,
        target: &target,
        base_frames: &base_frames,
        position_frames: &position_frames,
        duration_frames: &duration_frames,
        snapshot: &snapshot,
        live_gain: &live_gain,
        live_gain_targets: &mut live_gain_targets,
        retired_live_gains: &mut retired_live_gains,
        cache: &cache,
        stretch_cache: &stretch_cache,
        stretch_inflight: &stretch_inflight,
        stretch_tx: &stretch_tx,
        resources: &resources,
        tx: &engine_tx,
        last_timeline: &mut last_timeline,
        last_play_file: &mut last_play_file,
        retired_snapshots: &mut retired_snapshots,
        app_handle: None,
        meter_state: &meter_state,
        meter_generation: &meter_generation,
    };

    // Baseline snapshot (simulating the play command's update_timeline).
    handle_update_timeline(&mut worker, timeline.clone());
    let before = snapshot.load_full();
    let before_ptr = Arc::as_ptr(&before) as usize;

    // Render-thread push: the snapshot must be replaced (a waiting transport resumes on it).
    // Remember the timeline allocation to pin "no deep copy" (see the assertion below).
    let stored_timeline = worker
        .last_timeline
        .as_ref()
        .expect("update_timeline must store a timeline")
        .clone();
    handle_rendered_clips_changed(&mut worker);

    // The timeline must be the **shared** allocation, not a deep copy. The handler runs once per
    // finished clip; a deep `TimelineState` clone (MB-sized) per clip was costly, and
    // `Arc::ptr_eq` is the direct evidence that none happens.
    assert!(
            Arc::ptr_eq(
                &stored_timeline,
                worker
                    .last_timeline
                    .as_ref()
                    .expect("timeline must survive the refresh")
            ),
            "handle_rendered_clips_changed must reuse the stored timeline allocation, not deep-clone it"
        );

    let after = snapshot.load_full();
    let after_ptr = Arc::as_ptr(&after) as usize;
    assert_ne!(
        before_ptr, after_ptr,
        "a render result push must swap in a freshly built snapshot"
    );

    // The swapped-out snapshot must still be held by the retirement stage. `ArcSwap::store`
    // would drop the old snapshot on this thread while the audio callback still holds it, so
    // the callback becomes the last owner and `EngineSnapshot` drops on the RT thread. A count
    // of >= 2 is the evidence; plain `store` would drop it to 1. See `crate::rt_retirement`.
    assert!(
        Arc::strong_count(&before) >= 2,
        "retired snapshot must stay retained by the worker instead of being dropped on swap"
    );

    // With no timeline it is a safe no-op (no crash, no snapshot replacement).
    *worker.last_timeline = None;
    handle_rendered_clips_changed(&mut worker);
    assert_eq!(
        Arc::as_ptr(&snapshot.load_full()) as usize,
        after_ptr,
        "without a timeline the refresh is a no-op"
    );
}
