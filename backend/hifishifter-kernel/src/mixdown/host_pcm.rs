//! Host PCM identity hashing, single-flight locking and the host pitch-edit processor.
//!
//! Design notes: docs/backend/hifishifter-kernel/mixdown/host_pcm.md

use super::gain::sample_automation_curve_at_sec;
use super::source::SourceIdentity;
use crate::error_code::ErrorCode;
use crate::state::TimelineState;
use crate::sync::MutexExt;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// Feeds an f32 slice into the hash as one block of raw bits (per-sample updates cost ~3e7 calls
/// on long material). SAFETY: `[f32]` has no padding, so reinterpreting it as `[u8]` is always
/// valid, equivalent to `bytemuck::cast_slice`.
fn hash_f32_slice(hash: &mut blake3::Hasher, samples: &[f32]) {
    if samples.is_empty() {
        return;
    }
    let bytes = unsafe {
        std::slice::from_raw_parts(
            samples.as_ptr().cast::<u8>(),
            std::mem::size_of_val(samples),
        )
    };
    hash.update(bytes);
}

/// Source identity hash: content generation + geometry, not which window was fetched. The id is
/// mixed in too, so identical copies stay distinguishable (see docs page).
pub(super) fn host_pcm_hash(
    id: &str,
    identity: &SourceIdentity,
    sample_rate: u32,
    channels: usize,
    total_frames: usize,
) -> blake3::Hash {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"host-pcm-v2");
    hasher.update(id.as_bytes());
    hasher.update(&identity.version.to_le_bytes());
    hasher.update(&identity.stamp.to_le_bytes());
    hasher.update(&sample_rate.to_le_bytes());
    hasher.update(&(channels as u16).to_le_bytes());
    hasher.update(&(total_frames as u64).to_le_bytes());
    hasher.finalize()
}

/// Concurrent ARA renderers with the same real DSP source content share one flight; it neither
/// serializes the project nor holds the document lock.
pub(super) fn host_processor_flight(content: blake3::Hash) -> Arc<Mutex<()>> {
    static FLIGHTS: OnceLock<Mutex<HashMap<blake3::Hash, Weak<Mutex<()>>>>> = OnceLock::new();
    let mut flights = FLIGHTS.get_or_init(Default::default).lock_or_recover();
    flights.retain(|_, flight| flight.strong_count() > 0);
    if let Some(flight) = flights.get(&content).and_then(Weak::upgrade) {
        return flight;
    }
    let flight = Arc::new(Mutex::new(()));
    flights.insert(content, Arc::downgrade(&flight));
    flight
}
/// Waiting happens only in the worker; cancel waits at most one 2 ms round, not for another
/// neural task to finish.
pub(super) fn lock_host_processor_flight<'a>(
    flight: &'a Arc<Mutex<()>>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<std::sync::MutexGuard<'a, ()>, String> {
    loop {
        if cancel.is_some_and(|cancel| cancel.load(Ordering::Acquire)) {
            return Err(ErrorCode::ExportCancelled.code().into());
        }
        match flight.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(std::sync::TryLockError::Poisoned(_)) => {
                return Err("host processor flight poisoned".into())
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(2))
            }
        }
    }
}

/// Host DSP consumes the parameter curves directly, bypassing the file analysis cache that
/// depends on the source path.
///
/// Curve index domain: all samples are read with `values[0]` = frame 0 of this clip's curve, and
/// `clip.start_sec` is the zero point of that domain on both paths (App/export: absolute project
/// array; ARA: clip-local array with `clip.start_sec` = 0). So no extra zero point belongs here
/// (the real offset bug was on the projection side, see `CurveDomain` in `parameter_atlas.rs`).
pub(super) fn apply_host_pitch_edit(
    timeline: &TimelineState,
    clip: &crate::state::Clip,
    seg_start_sec: f64,
    sample_rate: u32,
    channels: u16,
    source_hash: blake3::Hash,
    pcm_stereo: &mut Vec<f32>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<bool, String> {
    let Some(root) = timeline.resolve_root_track_id(&clip.track_id) else {
        return Ok(false);
    };
    let Some(track) = timeline.tracks.iter().find(|track| track.id == root) else {
        return Ok(false);
    };
    let Some(entry) = timeline.params_by_root_track.get(&root) else {
        return Ok(false);
    };
    // Manual curves stay effective with compose off; one render gate shared with the original GUI.
    if !crate::pitch_editing::does_clip_need_processor_render(timeline, clip, clip.start_sec) {
        return Ok(false);
    }

    let fp = entry.frame_period_ms.max(0.1);
    // -- Curve index domain: `values[0]` = frame 0 of this clip's curve --
    // See the function doc: the convention holds on both paths, so every sample point uses
    // `clip.start_sec + frame index`. The original formulas are kept on purpose.
    // -- Source F0: content-addressed per-clip analysis first, project-domain curve as fallback --
    // `entry.pitch_orig` is a project-domain array invalidated by any host edit (split / move /
    // trim) and cleared by the plugin on model updates; sampling the cleared array gives a
    // non-empty all-zero curve that bypasses the vocoder `is_empty` guard and renders silence.
    // The per-clip content cache (`pitch_analysis::cache::get_clip_pitch_midi_global`) is keyed by source
    // path + file signature + frame period and survives such edits (see docs page).
    let mut clip_midi: Vec<f32> = crate::pitch_editing::build_clip_input_pitch_curve(
        timeline,
        clip,
        clip.start_sec,
        fp,
        (clip.playback_rate as f64).max(1e-6),
        false,
    )
    .unwrap_or_default();
    // Fallback: when the content cache is not built yet, use the project-domain source; it still
    // has to pass the renderability guard below.
    if !crate::renderer::pitch_curve_is_renderable(&clip_midi) {
        let frame_count = (clip.length_sec * 1000.0 / fp).ceil() as usize + 1;
        let fallback: Vec<f32> = (0..frame_count)
            .map(|i| {
                // The fallback curve is built per frame i of this clip, in the same domain as
                // `pitch_edit` below (ARA: clip-local frame number; App: absolute project time).
                sample_automation_curve_at_sec(
                    Some(&entry.pitch_orig),
                    clip.start_sec + i as f64 * fp / 1000.0,
                    fp,
                    0.0,
                )
            })
            .collect();
        if crate::renderer::pitch_curve_is_renderable(&fallback) {
            clip_midi = fallback;
        }
    }
    let pitch_pending = entry.pitch_edit_user_modified || entry.has_pitch_adjustment_active;
    if !crate::renderer::pitch_curve_is_renderable(&clip_midi) {
        // Pitch synthesis needed but no usable F0: skip this render and let a re-render after
        // analysis fill it in; an all-zero F0 in the vocoder gives silence / pure breath.
        if pitch_pending {
            // One-shot diagnostic: print the key itself (a readable string, see `clip_pitch_key`)
            // so "why no hit" becomes a string comparison; at most three lines per process.
            static F0_KEY_READOUTS: std::sync::atomic::AtomicUsize =
                std::sync::atomic::AtomicUsize::new(0);
            if F0_KEY_READOUTS.fetch_add(1, std::sync::atomic::Ordering::AcqRel) < 3 {
                let token = clip
                    .resolved_content_identity()
                    .map(|identity| identity.token().to_owned())
                    .unwrap_or_else(|| "<none>".to_string());
                let key = crate::pitch_analysis::cache::clip_pitch_cache_key(clip, fp)
                    .unwrap_or_else(|| "<no-key>".to_string());
                let cached = crate::pitch_analysis::cache::clip_pitch_cache_contains(&key);
                crate::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "ara.render.f0-key",
                    format_args!(
                        "[pitch:f0-key] clip={} token={} key={} cached={} fp={}",
                        clip.id, token, key, cached, fp
                    ),
                );
            }
            crate::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.render.f0-unavailable",
                format_args!(
                    "[ara] clip {} has a pitch edit but no usable source F0 \
                     (f0={}, orig={}, edit={}); skipping synthesis this round and passing \
                     the host PCM through",
                    clip.id,
                    clip_midi.len(),
                    entry.pitch_orig.len(),
                    entry.pitch_edit.len(),
                ),
            );
            return Ok(false);
        }
        // Effect-only paths (breath / tension / formant) do not need F0: keep the empty curve so
        // the vocoder skips excitation and effects still apply (`chain` branches on
        // `pitch_curve_is_renderable`; an empty curve means "no excitation").
    }
    let mut pitch_edit = entry.pitch_edit.clone();
    // Reuses the sub-track pitch-offset algorithm; `offsets[k]` is the offset of frame k of this
    // clip. It counts from the clip's frame 0 while `pitch_edit` counts from the curve's frame 0,
    // so offsets are shifted by `clip.start_sec` onto curve frame numbers (ARA: start 0, equal;
    // App/export: absolute). Without the shift App offsets lead by `clip.start_sec`; with it on
    // ARA they would lag by one split point.
    // Deliberately not reading `ExportPitchOffsetFrames::voiced` nor calling
    // `compute_clip_take_pitch_offsets`: the renderer treats "no F0 in this frame" as no
    // transform (the `value > 0.0` filter below); the export-side fill exists to keep host
    // control signals continuous, and moving it here would change what the plugin itself hears.
    if let Some(offsets) = crate::pitch_editing::compute_clip_export_pitch_offsets(timeline, clip) {
        // Must use the same start formula as `compute_clip_export_pitch_offsets` (project frame
        // `round(start) + local`); two separate roundings (this was `floor`) pair one frame's
        // baseline with another frame's offset, giving a value that is nobody's target.
        let origin = crate::frame_grid::frame_at_time(clip.start_sec, fp);
        for (local, offset) in offsets.offsets.iter().enumerate() {
            let frame = origin + local;
            // Skip out-of-range frames: falling back to 0.0 when `pitch_orig` is out of range
            // would make the target a bare offset (+2 semitones = MIDI 2, ~2.9 Hz), still positive
            // and renderable, so the vocoder would emit ultra-low-frequency noise. Frames the curve
            // does not cover have no offset basis; keep the original pitch_edit value.
            let Some(orig) = entry.pitch_orig.get(frame) else {
                continue;
            };
            if let Some(target) = pitch_edit.get_mut(frame).filter(|value| **value > 0.0) {
                *target = *orig + offset;
            }
        }
    }
    let segment_end_sec = seg_start_sec + pcm_stereo.len() as f64 / (2.0 * sample_rate as f64);
    let extra_params = clip.extra_params.as_ref().unwrap_or(&entry.extra_params);
    let mut extra_curves = clip
        .extra_curves
        .as_ref()
        .unwrap_or(&entry.extra_curves)
        .clone();
    if let Some(curve) = crate::pitch_editing::build_clip_effective_formant_shift_curve(
        timeline,
        clip,
        entry,
        entry.pitch_edit.len().max(1),
    ) {
        extra_curves.insert("formant_shift_cents".into(), curve);
    }
    let extra_curves = crate::pitch_editing::gate_hifigan_effect_curves(
        &extra_curves,
        extra_params,
        track.compose_enabled,
    );
    let pitch_changed = (0..pcm_stereo.len() / 2)
        .step_by((sample_rate as usize / 1000).max(1))
        .any(|i| {
            // Absolute seconds are right here: the curve zero is `values[0]` on both paths
            // (App/export: absolute project domain; ARA: clip-local array, `clip.start_sec` = 0),
            // and `seg_start_sec` is already in that domain, so "segment start + in-segment
            // seconds" is the sampling time.
            let time = seg_start_sec + i as f64 / sample_rate as f64;
            let edit = sample_automation_curve_at_sec(Some(&pitch_edit), time, fp, 0.0);
            let orig = sample_automation_curve_at_sec(Some(&entry.pitch_orig), time, fp, 0.0);
            edit > 0.0 && (edit - orig).abs() > 1e-3
        });
    let effects_active = extra_curves.iter().any(|(name, curve)| {
        matches!(
            name.as_str(),
            "formant_shift_cents" | "hifigan_tension" | "hifigan_growl"
        ) && curve.iter().any(|v| v.abs() > 1e-3)
    }) || crate::pitch_editing::clip_breath_active(timeline, clip);
    let handles_stretch = crate::pitch_editing::processor_should_handle_stretch(timeline, clip);
    let rate = if handles_stretch {
        clip.playback_rate as f64
    } else {
        1.0
    };
    if !pitch_changed && !effects_active && (rate - 1.0).abs() <= 1e-6 {
        return Ok(false);
    }
    let kind = crate::state::SynthPipelineKind::from_track_algo(&track.pitch_analysis_algo);
    let processor = crate::renderer::get_processor(kind);
    if !crate::renderer::get_renderer(kind).is_available() || !processor.is_available() {
        return Err("host pitch processor unavailable".into());
    }

    // Internal caches have branches indexed by clip_id without the source waveform, so the key
    // mixes in both "which source" (`host_pcm_hash`, independent of the window) and the actual
    // DSP input (`pcm_stereo`, the window the processor really sees), hashed here sample by sample.
    let mut hasher = blake3::Hasher::new();
    hasher.update(source_hash.as_bytes());
    hash_f32_slice(&mut hasher, pcm_stereo);
    let hash = hasher.finalize();
    let flight = host_processor_flight(hash);
    let _flight = lock_host_processor_flight(&flight, cancel)?;
    // The actual mono/stereo DSP content already includes trim/source version; identical input
    // from different host regions should share the processor cache.
    let processor_id = format!("host-pcm:{}", hash.to_hex());
    let fingerprint = u64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap());
    let fanout =
        crate::channel_mode::effective_channels(channels, clip.take_channel_mode()) as usize;
    let frames = pcm_stereo.len() / 2;
    let out_frames = (frames as f64 / rate).round().max(2.0) as usize;
    let mut outputs = Vec::with_capacity(fanout);
    for channel in 0..fanout {
        let mono: Vec<f32> = pcm_stereo
            .iter()
            .skip(channel)
            .step_by(2)
            .copied()
            .collect();
        let ctx = crate::renderer::ClipProcessContext {
            mono_pcm: &mono,
            channel_index: channel as u16,
            sample_rate,
            source_fingerprint: Some(fingerprint),
            // Pass `clip.start_sec`: the vocoder's two f0 callbacks (`clip_midi_at_time`,
            // `edit_midi_at_time_or_none`) assume different domains, so `clip_start_sec` must be
            // the zero of this curve, which it is on both the ARA and the App path.
            clip_start_sec: clip.start_sec,
            seg_start_sec,
            seg_end_sec: if handles_stretch {
                seg_start_sec + out_frames as f64 / sample_rate as f64
            } else {
                segment_end_sec
            },
            frame_period_ms: fp,
            pitch_edit: &pitch_edit,
            clip_midi: &clip_midi,
            playback_rate: rate,
            out_frames,
            clip_id: &processor_id,
            extra_curves: &extra_curves,
            extra_params,
        };
        let persistent = if kind == crate::state::SynthPipelineKind::NsfHifiganOnnx {
            let vocoder = crate::nsf_hifigan_onnx::cache_identity()?;
            let separator =
                if crate::param_defaults::extra_param_enabled(extra_params, "breath_enabled") {
                    Some(crate::hnsep_onnx::cache_identity()?)
                } else {
                    None
                };
            Some(crate::host_pcm_cache::key(
                &ctx,
                &vocoder,
                separator.as_deref(),
            ))
        } else {
            None
        };
        let cached =
            persistent.and_then(|key| crate::host_pcm_cache::load(key, sample_rate, out_frames));
        let hit = cached.is_some();
        let output = if let Some(cached) = cached {
            cached
        } else {
            processor.process(&ctx)?
        };
        if output.len() != out_frames || output.iter().any(|v| !v.is_finite()) {
            return Err("invalid host pitch processor output".into());
        }
        if !hit && !cancel.is_some_and(|cancel| cancel.load(Ordering::Acquire)) {
            if let Some(key) = persistent.filter(|_| crate::host_inference::complete()) {
                crate::host_pcm_cache::store(key, sample_rate, &output);
            }
        }
        outputs.push(output);
    }
    *pcm_stereo = (0..out_frames)
        .flat_map(|i| [outputs[0][i], outputs[fanout.saturating_sub(1)][i]])
        .collect();
    Ok(true)
}
