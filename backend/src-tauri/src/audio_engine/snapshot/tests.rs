use super::build_snapshot;
use crate::audio_engine::resource_manager::DecodeCache;
use crate::audio_engine::types::{ResampledStereo, StretchKey};
use crate::state::Clip;
use hifishifter_kernel::byte_budget_cache::ByteBudgetCache;
use hifishifter_kernel::sync::MutexExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[test]
fn make_stretch_key_distinguishes_algorithm() {
    let path = std::path::Path::new("demo.wav");
    let linear = super::make_stretch_key(
        path,
        48_000,
        hifishifter_kernel::time_stretch::UserStretchAlgorithm::Linear,
        0.0,
        1.0,
        0.75,
    );
    let soundtouch = super::make_stretch_key(
        path,
        48_000,
        hifishifter_kernel::time_stretch::UserStretchAlgorithm::Soundtouch,
        0.0,
        1.0,
        0.75,
    );
    assert_ne!(linear, soundtouch);
}

/// Temporary source used only as a cache-existence fixture; unique per call, assumes no Unix
/// /tmp and touches no shared system directory.
fn snapshot_test_source() -> PathBuf {
    std::env::temp_dir().join(format!(
        "hifishifter-snapshot-{}.aiff",
        uuid::Uuid::new_v4()
    ))
}
/// Builds the volume-curve fixture with a real temp source path (same identity as the decode
/// cache).
fn timeline_with_volume_curve(source: &Path) -> crate::state::TimelineState {
    let mut tl = crate::state::TimelineState::default();
    let root = tl.tracks[0].id.clone();
    tl.tracks[0].pitch_analysis_algo = crate::state::PitchAnalysisAlgo::NsfHifiganOnnx;
    tl.clips.push({
        let mut clip = Clip::default();
        clip.set_content_id(None);
        clip.loop_period_sec = None;
        clip.takes = vec![];
        clip.active_take_id = None;
        clip.clip_playback_rate = 1.0;
        clip.id = "clip-volume".to_string();
        clip.track_id = root.clone();
        clip.name = "volume clip".to_string();
        clip.start_sec = 0.0;
        clip.length_sec = 0.5;
        clip.color = "#ffffff".to_string();
        clip.set_source_path(Some(source.to_string_lossy().into_owned()));
        clip.set_source_path_relative(None);
        clip.set_duration_sec(Some(0.5));
        clip.set_duration_frames(Some(22_050));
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
        clip.set_source_end_sec(0.5);
        clip.set_playback_rate(1.0);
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
    let params = tl.params_by_root_track.entry(root).or_default();
    params
        .extra_curves
        .insert("volume".to_string(), vec![0.25f32; 10]);
    tl
}

#[test]
fn build_snapshot_attaches_volume_curve_to_rendered_and_raw_clips() {
    let path = snapshot_test_source();
    let tl = timeline_with_volume_curve(&path);
    let out_rate = 44_100;
    let source_path = path.clone();
    std::fs::write(&source_path, b"stub").expect("create source stub");

    // Prefill the decode cache to bypass disk I/O; build_snapshot only reads the cache.
    // The buffer covers at least 1 s; the test clip consumes only 0.5 s.
    let pcm = vec![0.5f32; 44_100 * 2];
    let decoded = ResampledStereo {
        sample_rate: out_rate,
        frames: pcm.len() / 2,
        pcm: Arc::new(pcm),
    };
    let cache: Arc<Mutex<DecodeCache>> = Arc::new(Mutex::new(ByteBudgetCache::new(4, u64::MAX)));
    cache
        .lock()
        .unwrap()
        .insert((path.clone(), out_rate), decoded, 44_100 * 2 * 4);
    let stretch_cache: Arc<Mutex<ByteBudgetCache<StretchKey, ResampledStereo>>> =
        Arc::new(Mutex::new(ByteBudgetCache::new(4, u64::MAX)));

    let snap = build_snapshot(
        &tl,
        out_rate,
        &cache,
        &stretch_cache,
        hifishifter_kernel::gain::GainScope::AppOwned,
    );
    std::fs::remove_file(&source_path).ok();
    assert_eq!(snap.clips.len(), 1);
    let engine_clip = &snap.clips[0];

    let volume = engine_clip
        .volume_curve
        .as_ref()
        .expect("volume curve must be attached");
    assert_eq!(volume.as_slice(), &[0.25f32; 10]);
    let fp = engine_clip.volume_curve_frame_period_ms;
    assert!(fp > 0.0 && fp.is_finite(), "invalid frame period {fp}");
    // volume is a mix-level parameter: it applies live even if the clip needs no synthesis.
    assert!(
        !engine_clip.needs_synthesis,
        "plain clip should use source PCM"
    );
    assert!(
        engine_clip.breath_curve.is_none(),
        "breath should not hijack plain clip volume"
    );
}

// -- pad suppression regression tests (while the transport waits to start) --

/// Cases touching the global render cache / pending keys / pad-suppression set must run
/// serially and clean the global state at the end, so parallel cases do not pollute each other.
static PAD_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Same skeleton as timeline_with_volume_curve, but the track enables Compose with a non-zero
/// pitch_edit curve + user_modified: the clip needs processor rendering, so the snapshot queries
/// the whole-Clip render cache (the scope of pad / freeze decisions).
fn timeline_with_pending_render_clip(source: &Path) -> crate::state::TimelineState {
    let mut tl = timeline_with_volume_curve(source);
    {
        let clip = &mut tl.clips[0];
        clip.id = "clip-pad".to_string();
        clip.name = "pad clip".to_string();
    }
    let root = tl
        .resolve_root_track_id(&tl.clips[0].track_id)
        .expect("root");
    tl.tracks
        .iter_mut()
        .find(|t| t.id == root)
        .expect("root track exists")
        .compose_enabled = true;
    let params = tl.params_by_root_track.get_mut(&root).unwrap();
    params.pitch_edit = vec![72.0f32; 10];
    params.pitch_edit_user_modified = true;
    tl
}

/// Prefills the decode cache (bypassing disk I/O), like the volume test.
fn pad_test_caches(
    path: &Path,
) -> (
    Arc<Mutex<DecodeCache>>,
    Arc<Mutex<ByteBudgetCache<StretchKey, ResampledStereo>>>,
) {
    let out_rate = 44_100;
    let pcm = vec![0.5f32; 44_100 * 2];
    let decoded = ResampledStereo {
        sample_rate: out_rate,
        frames: pcm.len() / 2,
        pcm: Arc::new(pcm),
    };
    let cache: Arc<Mutex<DecodeCache>> = Arc::new(Mutex::new(ByteBudgetCache::new(4, u64::MAX)));
    cache
        .lock()
        .unwrap()
        .insert((path.to_path_buf(), out_rate), decoded, 44_100 * 2 * 4);
    let stretch_cache: Arc<Mutex<ByteBudgetCache<StretchKey, ResampledStereo>>> =
        Arc::new(Mutex::new(ByteBudgetCache::new(4, u64::MAX)));
    (cache, stretch_cache)
}

/// Inserts a whole-clip render with the given hash into the global render cache (0.5 s @44.1k
/// stereo, sample value = `level`, to tell the old pad render from the current-parameter render).
fn insert_rendered_entry(clip_id: &str, param_hash: u64, level: f32) {
    let entry = hifishifter_kernel::synth_clip_cache::RenderedClipCacheEntry {
        pcm_stereo: Arc::new(vec![level; 22_050 * 2]),
        breath_noise_stereo: None,
        frames: 22_050,
        sample_rate: 44_100,
        rendered_take_id: None,
    };
    hifishifter_kernel::synth_clip_cache::global_rendered_clip_cache()
        .lock()
        .unwrap()
        .insert(
            hifishifter_kernel::synth_clip_cache::RenderedClipCacheKey {
                clip_id: clip_id.to_string(),
                param_hash,
            },
            entry,
        );
}

#[test]
fn build_snapshot_pads_from_previous_render_for_mid_playback_miss() {
    let _guard = PAD_TEST_LOCK.lock_or_recover();
    hifishifter_kernel::synth_clip_cache::clear_pad_suppressed_clips();
    let path = snapshot_test_source();
    let tl = timeline_with_pending_render_clip(&path);
    std::fs::write(&path, b"stub").expect("create source stub");
    let (cache, stretch_cache) = pad_test_caches(&path);

    // Old render entry (hash differs from current params): a mid-playback parameter miss should
    // pad, so edit-while-playing has zero interruption (the old render is what is playing).
    insert_rendered_entry("clip-pad", 0x1234_5678_9ABC_DEF0, 0.25);

    let snap = build_snapshot(
        &tl,
        44_100,
        &cache,
        &stretch_cache,
        hifishifter_kernel::gain::GainScope::AppOwned,
    );
    std::fs::remove_file(&path).ok();
    hifishifter_kernel::synth_clip_cache::invalidate_clip_all_caches("clip-pad");
    hifishifter_kernel::synth_clip_cache::clear_pad_suppressed_clips();

    assert_eq!(snap.clips.len(), 1);
    let engine_clip = &snap.clips[0];
    assert!(engine_clip.needs_synthesis, "clip needs processor render");
    let rendered = engine_clip
        .rendered_pcm
        .as_ref()
        .expect("mid-playback miss must pad from the previous render");
    assert_eq!(rendered[0], 0.25, "pad content is the PREVIOUS render");
}

#[test]
fn build_snapshot_suppresses_pad_at_transport_arm() {
    let _guard = PAD_TEST_LOCK.lock_or_recover();
    // Start wait: the clip is registered into the suppression set by play_original. Until the
    // current-parameter render is ready it must not fall back to the old pad but freeze honestly
    // (wait in place, auto resume), never letting the user hear the previous version first.
    hifishifter_kernel::synth_clip_cache::set_pad_suppressed_clips(["clip-pad".to_string()]);
    let path = snapshot_test_source();
    let tl = timeline_with_pending_render_clip(&path);
    std::fs::write(&path, b"stub").expect("create source stub");
    let (cache, stretch_cache) = pad_test_caches(&path);

    // The old render entry exists: without suppression the snapshot would pad with it.
    insert_rendered_entry("clip-pad", 0x1234_5678_9ABC_DEF0, 0.25);

    let snap = build_snapshot(
        &tl,
        44_100,
        &cache,
        &stretch_cache,
        hifishifter_kernel::gain::GainScope::AppOwned,
    );
    std::fs::remove_file(&path).ok();
    hifishifter_kernel::synth_clip_cache::invalidate_clip_all_caches("clip-pad");
    hifishifter_kernel::synth_clip_cache::clear_pad_suppressed_clips();

    assert_eq!(snap.clips.len(), 1);
    let engine_clip = &snap.clips[0];
    assert!(engine_clip.needs_synthesis);
    assert!(
        engine_clip.rendered_pcm.is_none(),
        "arm-time pending clip must freeze, not play the stale render"
    );
}

#[test]
fn build_snapshot_releases_pad_suppression_when_current_render_hits() {
    let _guard = PAD_TEST_LOCK.lock_or_recover();
    hifishifter_kernel::synth_clip_cache::set_pad_suppressed_clips(["clip-pad".to_string()]);
    let path = snapshot_test_source();
    let tl = timeline_with_pending_render_clip(&path);
    std::fs::write(&path, b"stub").expect("create source stub");
    let (cache, stretch_cache) = pad_test_caches(&path);

    // The render thread finished the current-parameter render: delivered via the pending key.
    let current_key = hifishifter_kernel::synth_clip_cache::RenderedClipCacheKey {
        clip_id: "clip-pad".to_string(),
        param_hash: 0x0F0F_0F0F_0F0F_0F0F,
    };
    hifishifter_kernel::synth_clip_cache::register_pending_rendered_key("clip-pad", current_key);
    insert_rendered_entry("clip-pad", 0x0F0F_0F0F_0F0F_0F0F, 0.75);

    let snap = build_snapshot(
        &tl,
        44_100,
        &cache,
        &stretch_cache,
        hifishifter_kernel::gain::GainScope::AppOwned,
    );
    std::fs::remove_file(&path).ok();
    hifishifter_kernel::synth_clip_cache::invalidate_clip_all_caches("clip-pad");
    hifishifter_kernel::synth_clip_cache::clear_pad_suppressed_clips();

    assert_eq!(snap.clips.len(), 1);
    let engine_clip = &snap.clips[0];
    let rendered = engine_clip
        .rendered_pcm
        .as_ref()
        .expect("current render must be used once it lands");
    assert_eq!(rendered[0], 0.75, "content is the CURRENT render");
    assert!(
        !hifishifter_kernel::synth_clip_cache::is_pad_suppressed("clip-pad"),
        "current render landed: pad suppression must be released so later \
             mid-playback edits pad normally"
    );
}

/// The same stretch key may be enqueued only once while in flight. The dedup result was once
/// bound to an unused `_should_enqueue`, so every `UpdateTimeline` re-enqueued the same job;
/// the `_` prefix hides it from `unused_variables`, so only a behaviour assertion guards it.
#[test]
fn schedule_stretch_jobs_enqueues_each_key_only_once() {
    let path = snapshot_test_source();
    let mut tl = timeline_with_volume_curve(&path);
    // The `None` algo -> `PitchEditAlgorithm::Bypass` takes the **external** stretch path;
    // NsfHifiganOnnx hands stretching to the processor at rate != 1 and is never scheduled
    // (see `processor_should_handle_stretch`), so dedup would go untested.
    tl.tracks[0].pitch_analysis_algo = crate::state::PitchAnalysisAlgo::None;
    tl.clips[0].set_playback_rate(0.75);

    let (tx, rx) = std::sync::mpsc::channel();
    let inflight = Mutex::new(std::collections::HashSet::new());
    let stretch_cache = Arc::new(Mutex::new(ByteBudgetCache::new(4, u64::MAX)));

    super::schedule_stretch_jobs(&tl, 44_100, &tx, &inflight, &stretch_cache, None);
    super::schedule_stretch_jobs(&tl, 44_100, &tx, &inflight, &stretch_cache, None);

    let enqueued = rx.try_iter().count();
    assert_eq!(
        enqueued, 1,
        "同一个拉伸键在 in-flight 期间被重复投递：去重守卫（`_should_enqueue`）没有生效"
    );
}
/// An AppOwned snapshot must pre-multiply item x take x track; HostOwned stays 1.0.
#[test]
fn snapshot_gain_applies_all_layers_only_for_app_owned_scope() {
    fn snapshot_gain(
        item: f32,
        take: f32,
        track: f32,
        scope: hifishifter_kernel::gain::GainScope,
    ) -> f32 {
        let path = snapshot_test_source();
        std::fs::write(&path, b"stub").expect("create source stub");
        let mut tl = timeline_with_volume_curve(&path);
        tl.tracks[0].volume = track;
        tl.clips[0].clip_gain = item;
        tl.clips[0].set_gain(take);
        tl.clips[0].sync_take_from_flat();
        let pcm = vec![0.5f32; 44_100 * 2];
        let decoded = ResampledStereo {
            sample_rate: 44_100,
            frames: pcm.len() / 2,
            pcm: Arc::new(pcm),
        };
        let cache: Arc<Mutex<DecodeCache>> =
            Arc::new(Mutex::new(ByteBudgetCache::new(4, u64::MAX)));
        cache
            .lock()
            .unwrap()
            .insert((path.clone(), 44_100), decoded, 44_100 * 2 * 4);
        let stretch_cache: Arc<Mutex<ByteBudgetCache<StretchKey, ResampledStereo>>> =
            Arc::new(Mutex::new(ByteBudgetCache::new(4, u64::MAX)));
        let snap = build_snapshot(&tl, 44_100, &cache, &stretch_cache, scope);
        std::fs::remove_file(&path).ok();
        snap.clips[0].gain
    }
    assert!(
        (snapshot_gain(2.0, 0.5, 2.0, hifishifter_kernel::gain::GainScope::AppOwned) - 2.0).abs()
            < 1e-6
    );
    assert!(
        (snapshot_gain(
            2.0,
            -0.5,
            1.0,
            hifishifter_kernel::gain::GainScope::AppOwned
        ) + 1.0)
            .abs()
            < 1e-6
    );
    assert_eq!(
        snapshot_gain(
            2.0,
            0.5,
            2.0,
            hifishifter_kernel::gain::GainScope::HostOwned
        ),
        1.0
    );
    // 0 gain is legal silence: it must stay in the snapshot, or preview cannot be raised from 0.
    assert_eq!(
        snapshot_gain(0.0, 1.0, 1.0, hifishifter_kernel::gain::GainScope::AppOwned),
        0.0
    );
}
