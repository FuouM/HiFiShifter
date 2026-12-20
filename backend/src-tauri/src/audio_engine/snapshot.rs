//! Builds the standalone app's in-memory playback snapshot.
//!
//! Design notes: docs/backend/src-tauri/audio_engine/snapshot.md
use hifishifter_kernel::sync::MutexExt;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};

use hifishifter_kernel::byte_budget_cache::ByteBudgetCache;

use crate::state::{Clip, TimelineState, Track};

use super::io::{decode_resampled_stereo, get_resampled_stereo_cached, is_audio_path};
use super::types::{EngineClip, EngineSnapshot, ResampledStereo, StretchJob, StretchKey};
use super::util::{quantize_i64, quantize_u32};

pub(crate) fn compute_track_gains(tracks: &[Track]) -> HashMap<&str, (f32, bool, bool)> {
    // The one semantics lives in the kernel: only project the owned map into borrowed keys, so
    // snapshot, offline mixdown and MIDI preview share one parent-chain and solo rule.
    let outputs = hifishifter_kernel::state::compute_track_output_gains(tracks);
    tracks
        .iter()
        .filter_map(|track| {
            outputs.get(&track.id).map(|output| {
                (
                    track.id.as_str(),
                    (output.gain, output.muted, output.solo_ok),
                )
            })
        })
        .collect()
}

pub(crate) fn source_bounds_frames(
    source_start_sec: f64,
    source_end_sec: f64,
    src_total_frames: usize,
    sr: u32,
) -> (u64, u64) {
    let source_start_sec = source_start_sec.max(0.0);

    let total_sec = (src_total_frames as f64) / sr.max(1) as f64;
    let start = (source_start_sec * sr as f64).round().max(0.0);
    let end_limit_sec = source_end_sec.min(total_sec).max(source_start_sec);
    let end = (end_limit_sec * sr as f64).round().max(start);

    // Keep within source length.
    let max_start = src_total_frames.saturating_sub(1) as u64;
    let mut start_u = (start as u64).min(max_start);
    let mut end_u = (end as u64).min(src_total_frames as u64);
    if end_u <= start_u {
        end_u = (start_u + 1).min(src_total_frames as u64);
    }
    // Ensure exclusive end.
    if end_u > src_total_frames as u64 {
        end_u = src_total_frames as u64;
    }
    if start_u >= end_u {
        start_u = end_u.saturating_sub(1);
    }
    (start_u, end_u)
}

fn clip_source_bounds_frames(clip: &Clip, src_total_frames: usize, sr: u32) -> (u64, u64) {
    // Consumption window model (same as offline render):
    // - non-Loop: forward [ss, ss+len*r), reversed [se-len*r, se), clamped into the media; the
    //   out-of-domain part is expressed by directional leading silence in local_src_offset_frames.
    // - Loop: window fields only carry the anchor phase and take no part in the wrap math.
    let (win_start, win_end) = crate::state::clip_playback_window_sec(clip);
    source_bounds_frames(win_start.max(0.0), win_end, src_total_frames, sr)
}

pub(crate) fn make_stretch_key(
    path: &Path,
    out_rate: u32,
    algorithm: hifishifter_kernel::time_stretch::UserStretchAlgorithm,
    source_start: f64,
    source_end: f64,
    playback_rate: f64,
) -> StretchKey {
    StretchKey {
        path: path.to_path_buf(),
        out_rate,
        algorithm,
        bpm_q: 0, // no longer depends on BPM
        trim_start_q: quantize_i64(source_start, 1000.0),
        trim_end_q: quantize_i64(source_end, 1000.0),
        playback_rate_q: quantize_u32(playback_rate, 10000.0),
    }
}

pub(crate) fn schedule_stretch_jobs(
    timeline: &TimelineState,
    out_rate: u32,
    stretch_tx: &mpsc::Sender<StretchJob>,
    inflight: &Mutex<HashSet<StretchKey>>,
    stretch_cache: &Arc<Mutex<ByteBudgetCache<StretchKey, ResampledStereo>>>,
    app_handle: Option<&tauri::AppHandle>,
) {
    // Compute track_gain
    let track_gain = compute_track_gains(&timeline.tracks);
    let stretch_algorithm =
        hifishifter_kernel::time_stretch::resolved_user_external_stretch_algorithm();
    let runtime_stretch_algorithm = stretch_algorithm.to_runtime();

    for clip in &timeline.clips {
        if clip.muted {
            continue;
        }

        // Direct map lookup, no extra HashSet allocation
        let (_, track_muted, track_solo_ok) = track_gain
            .get(clip.track_id.as_str())
            .cloned()
            .unwrap_or((1.0, false, true));

        // Skip when the track is muted or not soloed
        if track_muted || !track_solo_ok {
            continue;
        }

        let Some(source_path) = clip.source_path().as_ref() else {
            continue;
        };
        // Same predicate as build_snapshot's swap-in decision (processor_should_handle_stretch):
        // no external stretch job when the processor stretches internally, or CPU is wasted and
        // producer and consumer drift apart.
        let processor_handles_stretch =
            hifishifter_kernel::pitch_editing::processor_should_handle_stretch(timeline, clip);
        let playback_rate = clip.playback_rate() as f64;
        let playback_rate = if playback_rate.is_finite() && playback_rate > 0.0 {
            playback_rate
        } else {
            1.0
        };
        if processor_handles_stretch || (playback_rate - 1.0).abs() <= 1e-6 {
            continue;
        }
        let path = Path::new(source_path);
        if !is_audio_path(path) {
            continue;
        }

        // Loop: the stretch target is the **whole file** (wrapping happens on the stretched full
        // media). Must use the same `clip_loop_wrap_total_sec` as build_snapshot's swap-in key, or
        // the keys never match. Non-Loop: stretch window.
        let (job_start_sec, job_end_sec) = if clip.loop_enabled() {
            (0.0f64, crate::state::clip_loop_wrap_total_sec(clip))
        } else {
            // Derived window: must pair with build_snapshot's swap-in key (same endpoints).
            (
                clip.source_start_sec().max(0.0),
                crate::state::clip_effective_source_end_sec(clip),
            )
        };

        let key = make_stretch_key(
            path,
            out_rate,
            stretch_algorithm,
            job_start_sec,
            job_end_sec,
            playback_rate,
        );
        if let Ok(m) = stretch_cache.lock() {
            if m.contains_key(&key) {
                continue;
            }
        }

        // The dedup result must be honoured (early return): guarded by
        // `schedule_stretch_jobs_enqueues_each_key_only_once`. Lock poison is tolerated
        // (`into_inner`) rather than skipping the job. See the design notes.
        let should_enqueue = {
            let mut in_flight = inflight.lock_or_recover();
            if in_flight.contains(&key) {
                false
            } else {
                in_flight.insert(key.clone());
                true
            }
        };
        if !should_enqueue {
            continue;
        }

        // Allocate strings only when the job really needs enqueueing
        let clip_name = clip
            .source_path()
            .as_deref()
            .and_then(|p| Path::new(p).file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();

        let _ = stretch_tx.send(StretchJob {
            key,
            algorithm: runtime_stretch_algorithm,
            source_start_sec: job_start_sec,
            source_end_sec: job_end_sec,
            playback_rate,
            clip_name,
            app_handle: app_handle.map(|h| std::sync::Arc::new(h.clone())),
        });
    }
}

pub(crate) fn build_snapshot(
    timeline: &TimelineState,
    out_rate: u32,
    cache: &Arc<Mutex<ByteBudgetCache<(PathBuf, u32), ResampledStereo>>>,
    stretch_cache: &Arc<Mutex<ByteBudgetCache<StretchKey, ResampledStereo>>>,
    gain_scope: hifishifter_kernel::gain::GainScope,
) -> EngineSnapshot {
    let debug = hifishifter_kernel::log_policy::probes_enabled();
    let stretch_algorithm =
        hifishifter_kernel::time_stretch::resolved_user_external_stretch_algorithm();

    let duration_frames = (timeline.project_sec.max(0.0) * out_rate as f64)
        .round()
        .max(0.0) as u64;
    let midi_preview = std::sync::Arc::new(
        hifishifter_kernel::midi_preview::MidiPreviewSchedule::from_timeline(timeline),
    );

    let mut track_gain = compute_track_gains(&timeline.tracks);
    if gain_scope == hifishifter_kernel::gain::GainScope::HostOwned {
        for value in track_gain.values_mut() {
            value.0 = 1.0;
        }
    }
    let tracks_by_id: HashMap<&str, &Track> =
        timeline.tracks.iter().map(|t| (t.id.as_str(), t)).collect();
    // `track_id -> root_track_id`: built once, O(1) lookups in the per-clip hot loop.
    let root_by_track = timeline.root_track_map();
    // Effective scale signature: must match the render thread's key convention (it walks the
    // Tempo Map, so compute it once outside the loop), or hashes never match its keys.
    let scale_signature = timeline.render_scale_signature();

    // Preallocate
    let mut clips_out: Vec<EngineClip> = Vec::with_capacity(timeline.clips.len());

    for clip in &timeline.clips {
        if clip.muted {
            continue;
        }

        let (track_gain_value, track_muted, track_solo_ok) = track_gain
            .get(clip.track_id.as_str())
            .cloned()
            .unwrap_or((1.0, false, true));

        if track_muted || !track_solo_ok {
            continue;
        }

        let Some(source_path) = clip.source_path().as_ref() else {
            continue;
        };
        let path = Path::new(source_path);
        if !is_audio_path(path) {
            continue;
        }

        // The snapshot stores the gain pre-multiplied per scope: AppOwned = item x take x track,
        // HostOwned = 1.0. Negative is inverted. Keep 0 too: drag preview must be able to raise a
        // 0-gain clip (the mix hot path skips g == 0 anyway).
        let gain = clip.render_gain(gain_scope) * track_gain_value;

        let timeline_len_sec = clip.length_sec.max(0.0);
        if !(timeline_len_sec.is_finite() && timeline_len_sec > 1e-6) {
            continue;
        }
        let length_frames = (timeline_len_sec * out_rate as f64).round().max(1.0) as u64;

        let start_sec = clip.start_sec.max(0.0);
        let start_frame = (start_sec * out_rate as f64).round().max(0.0) as u64;

        let playback_rate = clip.playback_rate() as f64;
        let playback_rate = if playback_rate.is_finite() && playback_rate > 0.0 {
            playback_rate
        } else {
            1.0
        };
        let processor_handles_stretch =
            hifishifter_kernel::pitch_editing::processor_should_handle_stretch(timeline, clip);

        let src = match get_resampled_stereo_cached(path, out_rate, cache) {
            Some(v) => {
                // Runtime cache validity: compare the clip's recorded file mtime with the disk
                // mtime; a mismatch means the file was replaced and the cached decode is stale.
                let cache_valid = clip.source_file_mtime().is_none_or(|expected_mtime| {
                    std::fs::metadata(path)
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        == Some(expected_mtime)
                });
                if cache_valid {
                    v
                } else {
                    // File changed: re-decode synchronously and update the cache
                    if debug {
                        log::warn!(
                            "[snapshot] clip_id={} source_file_mtime mismatch — forcing re-decode path={}",
                            clip.id,
                            path.display()
                        );
                    }
                    match decode_resampled_stereo(path, out_rate) {
                        Some(fresh) => {
                            let key = (path.to_path_buf(), out_rate);
                            if let Ok(mut map) = cache.lock() {
                                let pcm_bytes = fresh.pcm_bytes();
                                map.insert(key, fresh.clone(), pcm_bytes);
                            }
                            fresh
                        }
                        None => {
                            if debug {
                                log::error!("[snapshot] clip_id={} re-decode failed, using cached data as fallback", clip.id);
                            }
                            v
                        }
                    }
                }
            }
            None => {
                if debug {
                    log::warn!(
                        "[snapshot] SKIP clip_id={} reason=source_not_in_resource_cache path={}",
                        clip.id,
                        path.display()
                    );
                }
                continue;
            }
        };

        let (mut src_start, mut src_end) = clip_source_bounds_frames(clip, src.frames, out_rate);
        // Keep 1-frame slices audible; only drop truly empty source ranges.
        // Loop depends only on the anchor + full media buffer (window fields carry the anchor
        // phase, possibly a wrapped split window) and must not be skipped for a degenerate
        // window, or realtime is silent while offline export is not.
        if !clip.loop_enabled() && src_end.saturating_sub(src_start) == 0 {
            continue;
        }

        // -- Loop --
        // Modulo wrap over the **whole media file** (like REAPER Loop source):
        //   forward  src(t) = floor_mod(source_start + t*rate, D)
        //   backward src(t) = floor_mod(source_end   - t*rate, D)
        // The anchor is on the entering side; negative / out-of-range anchors wrap via floor_mod.
        // Stretch / Formant buffers cover the whole file, anchors rescale to the buffer domain.
        let decoded_total_frames = src.frames.max(1) as i64;
        // Total media length (s): the exclusive reversed-anchor end is clamped to it, as in offline
        // render (min(end, D)), so an out-of-range source_end cannot pick a wrong wrap phase.
        let decoded_dur_sec = decoded_total_frames as f64 / out_rate.max(1) as f64;

        // Non-Loop: a window fully outside the media is pure silence; skip explicitly, since the
        // bounds function forces an empty window into a 1-frame "audible" slice (phantom samples).
        if !clip.loop_enabled() {
            let (win_start, win_end) = crate::state::clip_playback_window_sec(clip);
            if win_end <= 1e-9 || win_start >= decoded_dur_sec - 1e-9 {
                continue;
            }
        }

        let rev_anchor_sec = clip.source_end_sec().min(decoded_dur_sec);
        let mut loop_anchor_frame: Option<i64> = if clip.loop_enabled() {
            let raw = if clip.reversed() {
                (rev_anchor_sec * out_rate as f64).round() as i64 - 1
            } else {
                (clip.source_start_sec() * out_rate as f64).round() as i64
            };
            Some(raw.rem_euclid(decoded_total_frames))
        } else {
            None
        };
        let repeat = clip.loop_enabled();

        // Loop mode: rescales the anchor to a buffer length (stretch domain scales by 1/rate).
        let rescale_anchor = |buf_frames: usize, rate_scale: f64| -> Option<i64> {
            let rate_scale = if rate_scale.is_finite() && rate_scale > 1e-6 {
                rate_scale
            } else {
                1.0
            };
            let raw = if clip.reversed() {
                (rev_anchor_sec * out_rate as f64 / rate_scale).round() as i64 - 1
            } else {
                (clip.source_start_sec() * out_rate as f64 / rate_scale).round() as i64
            };
            Some(raw.rem_euclid(buf_frames.max(1) as i64))
        };

        // Leading silence by **consumption direction** (as offline render): forward ss<0, reversed
        // se>D; Loop has none (negative source_start is a wrap anchor). Negative local offset =
        // silence first, then content.
        let local_src_offset_frames: i64 = if clip.loop_enabled() {
            0
        } else if clip.reversed() {
            let pr = playback_rate.max(1e-6);
            let decoded_dur_sec = decoded_total_frames as f64 / out_rate.max(1) as f64;
            // Compare the **raw** (unclamped) source_end with the media end: excess = silence.
            let pre_silence_sec = (clip.source_end_sec() - decoded_dur_sec).max(0.0) / pr;
            if pre_silence_sec > 0.0 {
                -((pre_silence_sec * out_rate as f64).round().max(0.0) as i64)
            } else {
                0
            }
        } else if clip.source_start_sec().is_finite() && clip.source_start_sec() < 0.0 {
            let pr = playback_rate.max(1e-6);
            let pre_silence_sec = (-clip.source_start_sec()) / pr;
            let frames = (pre_silence_sec * out_rate as f64).round().max(0.0) as i64;
            -frames
        } else {
            0
        };

        // If the clip has formant morph enabled, build/use a clip-local preprocessed buffer first,
        // then feed that buffer into later stretch / processor stages.
        let formant_params = clip.formant_morph.as_ref().filter(|params| params.enabled);
        let mut src_render = src;
        let mut playback_rate_render = playback_rate;
        if let Some(params) = formant_params {
            // Loop: Formant over the whole file (natural order; direction is handled by mix's
            // anchor wrap, no pre-reversal); non-Loop keeps window slice + pre-reversal.
            let slice_start = if clip.loop_enabled() {
                0usize
            } else {
                (src_start as usize).saturating_mul(2)
            };
            let slice_end = if clip.loop_enabled() {
                src_render.pcm.len()
            } else {
                (src_end as usize)
                    .saturating_mul(2)
                    .min(src_render.pcm.len())
            };
            let key = hifishifter_kernel::formant_cache::make_formant_cache_key(
                &clip.id,
                path,
                out_rate,
                if clip.loop_enabled() {
                    0.0
                } else {
                    // Non-Loop: window start (forward=ss, reversed=se-len*r, clamp >=0), paired
                    // with the offline render key (mixdown / render_single_clip).
                    crate::state::clip_playback_window_sec(clip).0.max(0.0)
                },
                if clip.loop_enabled() {
                    // Same source as the precompute (compute_formant_cache_entry_for_clip), clip
                    // metadata first, so wav-header and decoded durations cannot straddle a 1 ms
                    // quantization boundary and the precompute never hits.
                    crate::state::clip_source_media_duration_sec(clip)
                        .unwrap_or_else(|| src_render.frames as f64 / out_rate as f64)
                } else {
                    // Window end: forward derived (start+length*rate), reversed is the stored se.
                    crate::state::clip_playback_window_sec(clip).1
                },
                clip.reversed() && !clip.loop_enabled(),
                clip.channel_mode(),
                // This domain feeds **raw** stereo (the mode is applied per frame at mix time);
                // the offline domain is conditioned input, which differs under MonoLeft/MonoRight
                // while mode is equal on both sides, so isolate with the preconditioned flag.
                false,
                // Realtime domain: full file in natural order / window slice (not wrap-tiled).
                false,
                params,
            );
            // Peek the cache before materializing the input: this function rebuilds on every
            // finished clip (200 ms throttle) and in Loop mode the slice is the **whole file**
            // (3 min song about 63 MB, 1 h about 1.27 GB), copied only on a miss. Shape mismatch
            // counts as a miss, as in `get_or_compute_formant_audio`.
            let expected_frames = (slice_end - slice_start) / 2;
            let cached = hifishifter_kernel::formant_cache::get_cached_formant_audio(
                &key,
                expected_frames,
                out_rate,
            );
            let computed =
                || -> Result<hifishifter_kernel::formant_cache::FormantCacheEntry, String> {
                    let mut clip_pcm = src_render.pcm[slice_start..slice_end].to_vec();
                    if clip.reversed() && !clip.loop_enabled() {
                        hifishifter_kernel::mixdown::reverse_interleaved_frames(&mut clip_pcm, 2);
                    }
                    hifishifter_kernel::formant_cache::get_or_compute_formant_audio(
                        key, &clip_pcm, out_rate, params,
                    )
                };
            match cached.map(Ok).unwrap_or_else(computed) {
                Ok(entry) => {
                    if hifishifter_kernel::formant_cache::formant_debug_enabled() {
                        hifishifter_kernel::formant_cache::formant_debug_log(format!(
                            "snapshot using formant clip_id={} frames={} processor_handles_stretch={} playback_rate={:.4}",
                            clip.id,
                            entry.frames,
                            processor_handles_stretch,
                            playback_rate,
                        ));
                    }
                    src_render = ResampledStereo {
                        sample_rate: entry.sample_rate,
                        frames: entry.frames,
                        pcm: entry.pcm_stereo,
                    };
                    src_start = 0;
                    src_end = src_render.frames as u64;
                    if clip.loop_enabled() {
                        // Formant keeps the duration: the anchor maps to a same-length buffer.
                        loop_anchor_frame = rescale_anchor(src_render.frames, 1.0);
                    }
                    if !processor_handles_stretch && (playback_rate - 1.0).abs() > 1e-6 {
                        let target_frames = ((src_render.frames as f64) / playback_rate)
                            .round()
                            .max(2.0) as usize;
                        let stretched = hifishifter_kernel::time_stretch::time_stretch_interleaved(
                            src_render.pcm.as_slice(),
                            2,
                            out_rate,
                            target_frames,
                            stretch_algorithm.to_runtime(),
                        );
                        src_render = ResampledStereo {
                            sample_rate: out_rate,
                            frames: target_frames,
                            pcm: Arc::new(stretched),
                        };
                        src_end = src_render.frames as u64;
                        playback_rate_render = 1.0;
                        if clip.loop_enabled() {
                            // The stretched buffer covers D/rate s: scale the anchor by 1/rate.
                            loop_anchor_frame = rescale_anchor(src_render.frames, playback_rate);
                        }
                    }
                }
                Err(error) => {
                    if hifishifter_kernel::formant_cache::formant_debug_enabled() {
                        hifishifter_kernel::formant_cache::formant_debug_log(format!(
                            "snapshot formant error clip_id={} error={}",
                            clip.id, error
                        ));
                    }
                }
            }
        } else if !processor_handles_stretch && (playback_rate - 1.0).abs() > 1e-6 {
            // Loop: the stretch target is the **whole file**, so the cache key is [0, file length],
            // sharing `clip_loop_wrap_total_sec` with schedule_stretch_jobs' job key (same
            // fallback chain, or no hit); non-Loop keeps window stretch.
            let (key_start, key_end) = if clip.loop_enabled() {
                (0.0f64, crate::state::clip_loop_wrap_total_sec(clip))
            } else {
                // Derived window: paired with the producer key in schedule_stretch_jobs above.
                (
                    clip.source_start_sec().max(0.0),
                    crate::state::clip_effective_source_end_sec(clip),
                )
            };
            let key = make_stretch_key(
                path,
                out_rate,
                stretch_algorithm,
                key_start,
                key_end,
                playback_rate,
            );
            if let Ok(mut m) = stretch_cache.lock() {
                if let Some(stretched) = m.get(&key) {
                    src_render = stretched.clone();
                    src_start = 0;
                    src_end = src_render.frames as u64;
                    playback_rate_render = 1.0;
                    if clip.loop_enabled() {
                        // The stretched buffer covers D/rate s; scale the anchor by 1/rate.
                        loop_anchor_frame = rescale_anchor(src_render.frames, playback_rate);
                    }
                }
            }
        }

        let fade_in_frames = (clip.effective_fade_in_sec().max(0.0) * out_rate as f64)
            .round()
            .max(0.0) as u64;
        let fade_out_frames = (clip.effective_fade_out_sec().max(0.0) * out_rate as f64)
            .round()
            .max(0.0) as u64;
        // Shaped-fade lookup: built only when the length is valid; the mixer caches by (shape,dir).
        let fade_in_lut = if fade_in_frames > 0 {
            Some(hifishifter_kernel::fade_curves::global_fade_lut(
                clip.fade_in_shape,
                clip.fade_in_dir,
                false,
            ))
        } else {
            None
        };
        let fade_out_lut = if fade_out_frames > 0 {
            Some(hifishifter_kernel::fade_curves::global_fade_lut(
                clip.fade_out_shape,
                clip.fade_out_dir,
                true,
            ))
        } else {
            None
        };

        // Compute root_track_id early. Use the prebuilt table, not
        // `timeline.resolve_root_track_id(...)`, which walks the parent chain with a `String`
        // allocation per hop (cost multiplies per clip). The table is equivalent (unknown id
        // returns itself), pinned by `hifishifter-kernel/tests/root_track_map.rs`.
        let root_track_id = if clip.track_id.trim().is_empty() {
            None
        } else {
            Some(
                root_by_track
                    .get(clip.track_id.as_str())
                    .copied()
                    .unwrap_or(clip.track_id.as_str())
                    .to_string(),
            )
        };
        let processor_params = root_track_id.as_ref().and_then(|root| {
            let entry = timeline.params_by_root_track.get(root)?;
            let track = tracks_by_id.get(root.as_str())?;
            let kind = crate::state::SynthPipelineKind::from_track_algo(&track.pitch_analysis_algo);
            let renderer_id = hifishifter_kernel::renderer::get_renderer(kind).id();
            Some((
                entry.pitch_orig.as_slice(),
                entry.pitch_edit.as_slice(),
                entry.frame_period_ms.max(0.1),
                renderer_id,
                entry,
                &entry.extra_curves,
                &entry.extra_params,
            ))
        });
        let (breath_curve, breath_curve_frame_period_ms) = processor_params
            .and_then(
                |(_, _, frame_period_ms, renderer_id, _, extra_curves, extra_params)| {
                    if renderer_id == "nsf_hifigan_onnx"
                        && hifishifter_kernel::param_defaults::extra_param_enabled(
                            extra_params,
                            "breath_enabled",
                        )
                    {
                        Some((
                            extra_curves
                                .get("breath_gain")
                                .cloned()
                                .map(std::sync::Arc::new),
                            frame_period_ms,
                        ))
                    } else {
                        None
                    }
                },
            )
            .unwrap_or((None, 5.0));

        let (
            volume_curve,
            volume_curve_frame_period_ms,
            pan_curve,
            pan_curve_frame_period_ms,
            dyn_curve,
            dyn_orig_curve,
            dyn_curve_frame_period_ms,
        ) = processor_params
            .map(|(_, _, frame_period_ms, _, entry, _, _)| {
                // All algorithms apply common volume / pan / dynamics at mix time (synth output
                // excludes them), so there is no per-algorithm skip branch here.
                let volume_curve = hifishifter_kernel::pitch_editing::common_volume_curve_for_clip(entry, clip)
                    .map(|curve| std::sync::Arc::new(curve.to_vec()));
                let pan_curve = hifishifter_kernel::pitch_editing::common_pan_curve_for_clip(entry, clip)
                    .map(|curve| std::sync::Arc::new(curve.to_vec()));
                let dyn_orig_source = hifishifter_kernel::pitch_editing::dyn_orig_curve_for_clip(entry, clip);
                // The dynamics curve/baseline must become **audio-path form** before the engine:
                // resolve the follow-original sentinel and clamp like the denominator, or
                // interpolation clicks at drawn/undrawn edges (`resolve_dyn_curves_for_audio`).
                let (dyn_curve, dyn_orig_curve) =
                    match hifishifter_kernel::pitch_editing::common_dyn_curve_for_clip(entry, clip) {
                        Some(curve) => {
                            let resolved =
                                hifishifter_kernel::renderer::common_params::resolve_dyn_curves_for_audio(
                                    curve,
                                    dyn_orig_source,
                                );
                            (
                                Some(std::sync::Arc::new(resolved.target)),
                                // Non-empty baseline: use the assembly-time clamped version; empty
                                // means analysis not ready and the engine falls back to gain 1.
                                (dyn_orig_source.is_some_and(|c| !c.is_empty())
                                    && !resolved.baseline.is_empty())
                                .then(|| std::sync::Arc::new(resolved.baseline)),
                            )
                        }
                        None => (None, None),
                    };
                (
                    volume_curve,
                    frame_period_ms,
                    pan_curve,
                    frame_period_ms,
                    dyn_curve,
                    dyn_orig_curve,
                    frame_period_ms,
                )
            })
            .unwrap_or((None, 5.0, None, 5.0, None, None, 5.0));

        // -- whole-Clip render cache lookup --
        // Prefer the cache_key the render thread left in pending_rendered_keys (avoids double
        // hashing inconsistencies); if absent, compute the hash.
        let (rendered_pcm, breath_noise_pcm, needs_synthesis) = {
            let needs_pitch_edit =
                hifishifter_kernel::pitch_editing::does_clip_need_processor_render(
                    timeline, clip, start_sec,
                );

            debug_eprintln!(
                "[snapshot] clip_id={} needs_pitch_edit={}",
                clip.id,
                needs_pitch_edit
            );

            if needs_pitch_edit {
                // Prefer the cache_key from pending_rendered_keys
                let pending_key =
                    hifishifter_kernel::synth_clip_cache::lookup_pending_rendered_key(&clip.id);

                let cache_key = if let Some(pk) = pending_key {
                    if debug {
                        log::warn!(
                            "[snapshot] clip_id={} using pending_rendered_key hash={:#018x}",
                            clip.id,
                            pk.param_hash
                        );
                    }
                    Some(pk)
                } else {
                    // Fallback: compute the hash ourselves (non-prerender paths, e.g. AudioReady)
                    if let Some((
                        pitch_orig,
                        pitch_edit,
                        frame_period_ms,
                        renderer_id,
                        _,
                        extra_curves,
                        extra_params,
                    )) = processor_params
                    {
                        let end_frame = start_frame.saturating_add(length_frames);
                        // Same input convention as the render thread (see
                        // `commands::playback::build_rendered_hash_input`): a missing field makes
                        // the snapshot miss the cache via the pending key.
                        let param_hash =
                            hifishifter_kernel::synth_clip_cache::compute_rendered_clip_hash(
                                &hifishifter_kernel::synth_clip_cache::RenderedClipHashInput {
                                    clip_id: &clip.id,
                                    source_path,
                                    source_file_mtime: clip.source_file_mtime(),
                                    source_file_fingerprint: clip.source_file_fingerprint(),
                                    active_take_id: clip.active_take_id.as_deref(),
                                    renderer_id,
                                    start_frame,
                                    end_frame,
                                    sample_rate: out_rate,
                                    playback_rate,
                                    reversed: clip.reversed(),
                                    loop_enabled: clip.loop_enabled(),
                                    channel_mode: clip.channel_mode(),
                                    source_range_q: (
                                        (clip.source_start_sec() * 1000.0).round() as i64,
                                        (clip.source_end_sec() * 1000.0).round() as i64,
                                    ),
                                    pitch_edit,
                                    pitch_orig: Some(pitch_orig),
                                    frame_period_ms,
                                    extra_curves,
                                    extra_params,
                                    formant_morph: clip
                                        .formant_morph
                                        .as_ref()
                                        .filter(|params| params.enabled),
                                    input_pitch_curve: None,
                                    // As in `commands::playback::build_rendered_hash_input`:
                                    // Compose and the effective scale change the render output.
                                    compose_enabled: root_track_id
                                        .as_ref()
                                        .and_then(|root| {
                                            timeline.tracks.iter().find(|t| &t.id == root)
                                        })
                                        .map(|t| t.compose_enabled)
                                        .unwrap_or(false),
                                    scale_signature: scale_signature.as_str(),
                                    source_file_size: clip.source_file_size(),
                                },
                            );
                        if debug {
                            log::warn!(
                                "[snapshot] clip_id={} fallback self-computed hash={:#018x} (no pending key)",
                                clip.id, param_hash
                            );
                        }
                        Some(hifishifter_kernel::synth_clip_cache::RenderedClipCacheKey {
                            clip_id: clip.id.clone(),
                            param_hash,
                        })
                    } else {
                        None
                    }
                };
                if let Some(key) = cache_key {
                    // Keep the lock scope small to avoid deadlock. No `mut` needed: tension moved
                    // into the vocoder, so there is no second lookup overriding pcm.
                    let (pcm, breath_noise) = {
                        let mut rendered_cache =
                            hifishifter_kernel::synth_clip_cache::global_rendered_clip_cache()
                                .lock_or_recover();
                        let cache_entry = rendered_cache.get(&key).cloned();
                        (
                            cache_entry.as_ref().map(|e| e.pcm_stereo.clone()),
                            cache_entry.and_then(|e| e.breath_noise_stereo.clone()),
                        )
                    };

                    // Tension has no separate cache variant: it is a mel-domain vocoder operation
                    // (see `audio/rd_tension.rs`) reflected in `RenderedClipCache` with the
                    // `hifigan_tension` curve (part of the render key hash).
                    if debug {
                        log::warn!(
                            "[snapshot] clip_id={} hash={:#018x} rendered_cache_hit={} needs_synthesis=true",
                            clip.id, key.param_hash, pcm.is_some()
                        );
                    }

                    if pcm.is_none() {
                        // -- seamless pad --
                        // On a miss for the current params, pad with the clip's latest successful
                        // render and switch seamlessly when the new one lands (parameter edits
                        // mid-playback: the old render is what is playing, so zero interruption).
                        // During the start wait the whole fallback is skipped (pad suppression
                        // registered by play_original, see synth_clip_cache): play when ready,
                        // freeze honestly otherwise. The entry is removed when the current render
                        // hits (else branch below).
                        let pad_suppressed =
                            hifishifter_kernel::synth_clip_cache::is_pad_suppressed(&clip.id);
                        let mut fallback_pcm = None;
                        let mut fallback_breath = None;
                        if !pad_suppressed {
                            let needs_breath = processor_params.is_some_and(
                                |(_, _, _, renderer_id, entry, _, _)| {
                                    renderer_id == "nsf_hifigan_onnx"
                                        && hifishifter_kernel::param_defaults::extra_param_enabled(
                                            &entry.extra_params,
                                            "breath_enabled",
                                        )
                                },
                            );

                            // Tension needs no separate pad source: it is part of the render key,
                            // so `get_latest_rendered_pcm` returns the current-tension render.
                            if fallback_pcm.is_none() {
                                if let Some((p, b)) =
                                    hifishifter_kernel::synth_clip_cache::get_latest_rendered_pcm(
                                        &clip.id,
                                        clip.active_take_id.as_deref(),
                                        Some(length_frames),
                                    )
                                {
                                    fallback_pcm = Some(p);
                                    fallback_breath = b;
                                }
                            }

                            // With breath enabled, never fall back to an old render without the
                            // separate breath stem (the first play would lack breath).
                            if needs_breath && fallback_breath.is_none() {
                                fallback_pcm = None;
                            }
                        } else if debug {
                            log::warn!(
                                "[snapshot] clip_id={} exact hash missed, pad suppressed (arm-time pending), keep muted waiting render",
                                clip.id
                            );
                        }

                        if let Some(old_pcm) = fallback_pcm {
                            if debug {
                                log::warn!("[snapshot] clip_id={} exact hash missed, seamless fallback to PREVIOUS rendered PCM", clip.id);
                            }
                            // Even for an old cache set needs_synthesis to true, so the next play
                            // notices the latest hash is unrendered and re-renders.
                            (Some(old_pcm), fallback_breath, true)
                        } else {
                            // No old version either (probably the first edit): do not fall back to
                            // the original (avoids mixing original and processed audio); wait
                            // silently until the render for the current params is available.
                            let state =
                                hifishifter_kernel::synth_clip_cache::get_clip_rendering_state(
                                    &clip.id,
                                );
                            let is_rendering = matches!(
                                state,
                                Some(hifishifter_kernel::clip_rendering_state::ClipRenderingState::Rendering)
                            );

                            let pitch_analysis_ready = root_track_id
                                .as_ref()
                                .and_then(|root| {
                                    timeline.params_by_root_track.get(root).map(|entry| {
                                        hifishifter_kernel::pitch_analysis::cache::get_clip_pitch_midi_global(
                                            clip,
                                            entry.frame_period_ms.max(0.1),
                                        )
                                        .is_some()
                                    })
                                })
                                .unwrap_or(false);

                            if debug {
                                log::warn!(
                                    "[snapshot] clip_id={} cache missing, keep muted waiting render (ready={}, rendering={})",
                                    clip.id,
                                    pitch_analysis_ready,
                                    is_rendering
                                );
                            }
                            if is_rendering || pitch_analysis_ready {
                                debug_eprintln!("[snapshot:WARN] clip_id={} hash={:#018x} cache_key found but rendered_pcm=None (rendering in progress, muting)", clip.id, key.param_hash);
                            }
                            (None, None, true)
                        }
                    } else {
                        // The current-param render is ready: release the start-wait pad suppression
                        // (if any); later mid-playback edits pad again.
                        hifishifter_kernel::synth_clip_cache::remove_pad_suppressed_clip(&clip.id);
                        (pcm, breath_noise, true)
                    }
                } else {
                    (None, None, false)
                }
            } else {
                (None, None, false)
            }
        };

        // The breath branch must be the **same length** as the harmonic branch: `mix.rs` reads
        // both with one index, so a shorter breath stem vanishes abruptly (a click). Export
        // already checks this (`mixdown.rs`). Mismatch drops the whole stem (not truncate:
        // truncation would just vanish elsewhere), a clear downgrade to "no breath layer".
        let breath_noise_pcm = match (rendered_pcm.as_ref(), breath_noise_pcm) {
            (Some(harm), Some(stem)) if harm.len() != stem.len() => {
                log::warn!(
                    "[snapshot] dropping breath stem for clip {} — length {} != harmonic {}",
                    clip.id,
                    stem.len(),
                    harm.len()
                );
                None
            }
            (_, other) => other,
        };

        clips_out.push(EngineClip {
            clip_id: clip.id.clone(),
            track_id: clip.track_id.clone(),
            start_frame,
            length_frames,
            src: src_render,
            src_start_frame: src_start,
            src_end_frame: src_end,
            channel_mode: clip.take_channel_mode(),
            // Non-Loop: the Formant buffer is pre-reversed, so direction is zeroed for forward
            // traversal. Loop: natural order, reversal comes from mix's anchor wrap (anchor - f);
            // zeroing it here would misplay reverse loops as forward loops from the file end.
            reversed: if clip.loop_enabled() {
                clip.reversed()
            } else {
                if formant_params.is_some() {
                    false
                } else {
                    clip.reversed()
                }
            },
            playback_rate: playback_rate_render,
            local_src_offset_frames,
            repeat,
            loop_anchor_frame,
            fade_in_frames,
            fade_out_frames,
            fade_in_lut,
            fade_out_lut,
            gain,
            rendered_pcm,
            breath_noise_pcm,
            breath_curve,
            breath_curve_frame_period_ms,
            volume_curve,
            volume_curve_frame_period_ms,
            pan_curve,
            pan_curve_frame_period_ms,
            dyn_curve,
            dyn_orig_curve,
            dyn_curve_frame_period_ms,
            needs_synthesis,
        });
    }

    clips_out.sort_by_key(|c| c.start_frame);

    if hifishifter_kernel::log_policy::probes_enabled() {
        log::warn!(
            "AudioEngine: snapshot built: tracks={} clips_in_timeline={} clips_audible={} duration_frames={} sr={}",
            timeline.tracks.len(),
            timeline.clips.len(),
            clips_out.len(),
            duration_frames,
            out_rate
        );
        if let Some(c0) = clips_out.first() {
            log::warn!(
                "AudioEngine: first clip: start_frame={} len_frames={} src_start={:.1} src_end={:.1} gain={:.3} rate={:.3}",
                c0.start_frame,
                c0.length_frames,
                c0.src_start_frame,
                c0.src_end_frame,
                c0.gain,
                c0.playback_rate
            );
        }
    }

    let mut track_ids = Vec::new();
    let mut seen_track_ids = std::collections::HashSet::new();
    for clip in &clips_out {
        if seen_track_ids.insert(clip.track_id.clone()) {
            track_ids.push(clip.track_id.clone());
        }
    }

    EngineSnapshot {
        sample_rate: out_rate,
        duration_frames,
        track_ids: Arc::new(track_ids),
        clips: Arc::new(clips_out),
        midi_preview,
    }
}

pub(crate) fn build_snapshot_for_file(
    path: &Path,
    out_rate: u32,
    offset_sec: f64,
    cache: &Arc<Mutex<ByteBudgetCache<(PathBuf, u32), ResampledStereo>>>,
) -> EngineSnapshot {
    let src = match get_resampled_stereo_cached(path, out_rate, cache) {
        Some(v) => v,
        None => return EngineSnapshot::empty(out_rate),
    };

    let offset_frames = (offset_sec.max(0.0) * out_rate as f64).round().max(0.0) as u64;
    let offset_frames = offset_frames.min(src.frames.saturating_sub(1) as u64);
    let available_frames = src.frames.saturating_sub(offset_frames as usize);
    let length_frames = available_frames.max(1) as u64;
    let src_end_frame = offset_frames
        .saturating_add(length_frames)
        .min(src.frames as u64);

    EngineSnapshot {
        sample_rate: out_rate,
        duration_frames: length_frames,
        track_ids: Arc::new(vec!["__file_preview__".to_string()]),
        midi_preview: Arc::new(hifishifter_kernel::midi_preview::MidiPreviewSchedule::default()),
        clips: Arc::new(vec![EngineClip {
            clip_id: "__file_preview__".to_string(),
            track_id: "__file_preview__".to_string(),
            start_frame: 0,
            length_frames,
            src,
            src_start_frame: offset_frames,
            src_end_frame,
            reversed: false,
            channel_mode: hifishifter_kernel::channel_mode::TakeChannelMode::Normal,
            playback_rate: 1.0,
            local_src_offset_frames: 0,
            repeat: false,
            loop_anchor_frame: None,
            fade_in_frames: 0,
            fade_out_frames: 0,
            fade_in_lut: None,
            fade_out_lut: None,
            gain: 1.0,
            rendered_pcm: None,
            breath_noise_pcm: None,
            breath_curve: None,
            breath_curve_frame_period_ms: 5.0,
            volume_curve: None,
            volume_curve_frame_period_ms: 5.0,
            pan_curve: None,
            pan_curve_frame_period_ms: 5.0,
            dyn_curve: None,
            dyn_orig_curve: None,
            dyn_curve_frame_period_ms: 5.0,
            needs_synthesis: false,
        }]),
    }
}

#[cfg(test)]
mod tests;
