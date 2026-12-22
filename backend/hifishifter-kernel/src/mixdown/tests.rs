use super::host_pcm::{host_processor_flight, lock_host_processor_flight};
use super::pitch_stage::export_clip_render_cache_key;
use super::*;
use crate::encode::OutputSpec;
use crate::gain::GainScope;
use crate::state::TimelineState;
use crate::sync::MutexExt;
use crate::time_stretch::StretchAlgorithm;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

/// Fixed content identity for the cases (same content => same identity).
pub(super) fn test_identity() -> SourceIdentity {
    SourceIdentity {
        version: 0,
        stamp: 0,
    }
}

/// Round-trip contract of "export reuses the whole-clip render cache": pass A renders and
/// backfills the disk cache, pass B hits and must equal A sample for sample, pass C overwrites
/// the cache with a sentinel and the result must change (proving the read path is live).
///
/// The reuse gate needs the exported audio to equal the cached audio: non-Loop, no leading
/// silence, `playback_rate == 1`, no breath/tension, segment length == clip local frames.
/// `pitch_edit == pitch_orig` makes the processor return `Ok(false)` early, so no synthesis
/// backend (ONNX / model) is needed.
///
/// Mutex of the reuse tests. The render-cache directory/switch is process-global
/// (`render_cache::init` / `apply_settings`) while tests run in parallel, so two reuse tests
/// with their own temp dirs would redirect each other (sporadic misses, 3/8 failures
/// observed). Lock order: cache lock first, then the read lock of `render_key::test_locks`.
pub(super) static REUSE_CACHE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Fixture of the export-reuse tests: a 0.5 s @44.1k stereo source plus a clip that needs
/// processor rendering. `clip_id` determines the cache key (different id => different key);
/// `breath_enabled` switches breath on via extra_params.
pub(super) fn reuse_test_timeline(
    source_path: &str,
    clip_id: &str,
    breath_enabled: bool,
) -> crate::state::TimelineState {
    use crate::state::{Clip, TimelineState};

    let mut tl = TimelineState::default();
    let track_id = tl.tracks[0].id.clone();
    // Make the clip take part in processor rendering (=> has a cache key): algo is not Bypass
    // and the curve is user-modified.
    tl.tracks[0].pitch_analysis_algo = crate::state::PitchAnalysisAlgo::NsfHifiganOnnx;
    let mut entry = crate::state::TrackParamsState::default();
    entry.pitch_edit_user_modified = true;
    entry.frame_period_ms = 5.0;
    // Equal curves => no user edit in range => the processor returns Ok(false) early (no model).
    entry.pitch_edit = vec![60.0; 8];
    entry.pitch_orig = vec![60.0; 8];
    if breath_enabled {
        entry.extra_params.insert("breath_enabled".to_string(), 1.0);
    }
    tl.params_by_root_track.insert(track_id.clone(), entry);

    let clip = Clip {
        loop_period_sec: None,
        id: clip_id.to_string(),
        group_id: None,
        track_id: track_id.clone(),
        name: "V".to_string(),
        start_sec: 0.0,
        length_sec: 0.5,
        color: "#000000".to_string(),
        takes: vec![],
        active_take_id: None,
        clip_playback_rate: 1.0,
        source_path: Some(source_path.to_string()),
        source_path_relative: None,
        duration_sec: Some(0.5),
        duration_frames: Some(22_050),
        source_sample_rate: Some(44_100),
        source_channels: Some(2),
        source_file_mtime: None,
        source_file_size: None,
        source_file_fingerprint: None,
        content_id: None,
        content_identity: None,
        waveform_preview: None,
        pitch_range: None,
        gain: 1.0,
        clip_gain: 1.0,
        muted: false,
        source_start_sec: 0.0,
        source_end_sec: 0.5,
        playback_rate: 1.0,
        reversed: false,
        channel_mode: 0,
        loop_enabled: false,
        snap_offset_sec: 0.0,
        fade_in_sec: 0.0,
        fade_out_sec: 0.0,
        fade_in_shape: 0.0,
        fade_out_shape: 0.0,
        fade_in_dir: 0.0,
        fade_out_dir: 0.0,
        fade_in_s: 0.0,
        fade_out_s: 0.0,
        fade_in_curve: String::new(),
        fade_out_curve: String::new(),
        auto_fade_in_sec: 0.0,
        auto_fade_out_sec: 0.0,
        extra_curves: None,
        extra_params: None,
        formant_morph: None,
        midi_note_data: None,
        midi_fill_gaps: false,
        midi_take: None,
    };
    tl.clips.push(clip);
    tl.normalize_clip_takes();
    tl
}

/// WP-2b: criteria for windowed source reads. Windowed rendering must equal the whole source
/// sample for sample; an insufficient window must fail loudly; the media length must come
/// from `total_frames`, not the window length.
mod source_window;

/// Real-audio assertions for host PCM injection.
mod host_pcm;

mod clip_cache;
mod loop_tiling;
mod render_modes;

// -- export encoding (render_mixdown_to_file) --
// Covers WAV 16/32f, FLAC (magic + lossless readback), MP3 (ID3 + Xing header + decode
// round trip), mono downmix, cancellation and the hard MP3 sample-rate check.
mod encode_render;
