//! Bounded offline phrase preview mixdown and deterministic acoustic QA metrics (`hfs_render_preview`).
//!
//! Enables multimodal and verification Agents to render a <= 30s time window (optionally
//! isolating specific tracks without mutating the live project), inspect objective audio
//! metrics (peak/RMS dBFS, clipping, dropouts, clip-boundary clicks), and listen to the
//! result from local `.wav` files. Preview output is always written atomically to local
//! WAV files with a manifest; no base64/inline audio is ever returned.

use super::{
    draft::{self, Failure},
    workspace::{self, PreviewJob},
    McpControl,
};
use crate::state::AppState;
use hifishifter_kernel::state::TimelineState;
use hifishifter_kernel::sync::MutexExt;
use hifishifter_mcp::{ComparePreviewRequest, RenderPreviewRequest};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    io::BufWriter,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

pub(super) const MAX_PREVIEW_DURATION_SEC: f64 = 30.0;
pub(super) const REEL_GAP_MS: u64 = 250;
pub(super) const PREVIEW_MANIFEST_SCHEMA: &str = "hfs-preview-manifest-v1";

pub(super) fn execute_render_preview(
    state: &AppState,
    control: &McpControl,
    revision: &str,
    request: RenderPreviewRequest,
) -> Result<Value, Failure> {
    let started = Instant::now();
    check_expected_revision(request.expected_revision.as_deref(), revision)?;
    draft::finite(request.start_sec, 0.0, 86400.0, "start_sec")?;
    draft::finite(request.end_sec, 0.0, 86400.0, "end_sec")?;
    let span = request.end_sec - request.start_sec;
    if span <= 0.0 || span > MAX_PREVIEW_DURATION_SEC {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            format!(
                "preview window (end_sec - start_sec) must be in (0, {MAX_PREVIEW_DURATION_SEC}] seconds"
            ),
        ));
    }
    let sample_rate = request.sample_rate.unwrap_or(44_100);
    if !(8_000..=96_000).contains(&sample_rate) {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            "sample_rate must be in 8000..=96000",
        ));
    }
    if request.workspace.is_some() && request.output_wav_path.is_some() {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            "workspace and output_wav_path are mutually exclusive",
        ));
    }
    let mut warnings: Vec<&'static str> = Vec::new();
    if request.include_audio == Some(true) {
        warnings.push("include_audio_ignored_local_files_only");
    }
    let explicit_output = request
        .output_wav_path
        .as_deref()
        .map(validate_output_wav_path)
        .transpose()?;
    if let Some(path) = &explicit_output {
        ensure_output_available(path, request.overwrite)?;
    }
    let apply_pitch_edit = request.apply_pitch_edit.unwrap_or(true);

    let mut preview_tl = state.timeline.lock_or_recover().clone();

    if let Some(filter_ids) = &request.track_ids {
        if filter_ids.is_empty() {
            return Err(Failure::new(
                "INVALID_ARGUMENT",
                "track_ids must be non-empty when provided (omit to mix all active tracks)",
            ));
        }
        let mut keep = HashSet::new();
        for id in filter_ids {
            if !preview_tl.tracks.iter().any(|t| t.id == *id) {
                return Err(Failure::new("TRACK_NOT_FOUND", id.clone()));
            }
            keep.insert(id.clone());
            // Include child tracks when a root/parent track is requested.
            for t in &preview_tl.tracks {
                if preview_tl.resolve_root_track_id(&t.id).as_deref() == Some(id.as_str()) {
                    keep.insert(t.id.clone());
                }
            }
            // Keep ancestor chain unmuted so root-track mix routing remains intact.
            let mut cur = preview_tl
                .tracks
                .iter()
                .find(|t| t.id == *id)
                .and_then(|t| t.parent_id.clone());
            while let Some(pid) = cur {
                keep.insert(pid.clone());
                cur = preview_tl
                    .tracks
                    .iter()
                    .find(|t| t.id == pid)
                    .and_then(|t| t.parent_id.clone());
            }
        }
        for track in &mut preview_tl.tracks {
            track.solo = false;
            track.muted = !keep.contains(&track.id);
        }
        // If only a specific child track was requested, mute sibling clips outside `filter_ids`
        // unless its root track itself was explicitly requested.
        let requested_exact: HashSet<&str> = filter_ids.iter().map(String::as_str).collect();
        let any_root_requested = filter_ids.iter().any(|id| {
            preview_tl
                .tracks
                .iter()
                .any(|t| t.id == *id && t.parent_id.is_none())
        });
        if !any_root_requested {
            for clip in &mut preview_tl.clips {
                if !requested_exact.contains(clip.track_id.as_str()) {
                    clip.muted = true;
                }
            }
        }
    }

    let boundary_times = collect_window_boundaries(&preview_tl, request.start_sec, request.end_sec);
    let cache_stats = Arc::new(hifishifter_kernel::mixdown::MixdownCacheStats::default());
    let opts = hifishifter_kernel::mixdown::MixdownOptions {
        sample_rate,
        start_sec: request.start_sec,
        end_sec: Some(request.end_sec),
        stretch: hifishifter_kernel::time_stretch::resolved_external_stretch_algorithm(),
        apply_pitch_edit,
        output: hifishifter_kernel::encode::OutputSpec::wav_32f(),
        quality_preset: hifishifter_kernel::mixdown::QualityPreset::Realtime,
        cancel_flag: None,
        progress: None,
        gain_scope: hifishifter_kernel::gain::GainScope::AppOwned,
        cache_stats: Some(cache_stats.clone()),
    };

    let (out_rate, out_channels, duration_sec, interleaved) =
        hifishifter_kernel::mixdown::render_mixdown_interleaved(&preview_tl, opts)
            .map_err(|e| Failure::new("PREVIEW_RENDER_FAILED", e))?;

    let metrics = compute_acoustic_metrics(
        &interleaved,
        out_rate,
        out_channels,
        request.start_sec,
        &boundary_times,
    );

    let (reused, stored) = cache_stats.snapshot();
    let mut job: Option<PreviewJob> = if explicit_output.is_none() {
        Some(workspace::prepare_job(control, request.workspace.as_ref())?)
    } else {
        None
    };
    let target_path = match (&explicit_output, job.as_ref()) {
        (Some(path), _) => path.clone(),
        (None, Some(job)) => job.job_dir.join("preview.wav"),
        (None, None) => {
            return Err(Failure::new(
                "SAVE_FAILED",
                "preview output location is unavailable",
            ));
        }
    };
    let overwrite = explicit_output.is_some() && request.overwrite == Some(true);
    let written = write_wav_atomic(
        &target_path,
        &interleaved,
        out_rate,
        out_channels,
        overwrite,
    )?;

    let mut workspace_value = Value::Null;
    let mut manifest_path_value: Option<String> = None;
    if let Some(job) = job.as_mut() {
        let manifest = json!({
            "schema": PREVIEW_MANIFEST_SCHEMA,
            "version": 1,
            "kind": "render_preview",
            "revision": revision,
            "instance_id": control.instance_id,
            "request_id": job.request_id.clone(),
            "created_at_unix_ms": now_unix_ms(),
            "window": {
                "start_sec": request.start_sec,
                "end_sec": request.end_sec,
                "duration_sec": duration_sec,
                "sample_rate": out_rate,
                "channels": out_channels,
            },
            "start_sec": request.start_sec,
            "end_sec": request.end_sec,
            "sample_rate": out_rate,
            "channels": out_channels,
            "apply_pitch_edit": apply_pitch_edit,
            "local_file": true,
            "files": [{
                "path": workspace::path_string(&written.path),
                "bytes": written.bytes,
                "sha256": written.sha256.as_str(),
                "frames": written.frames,
                "sample_rate": out_rate,
                "channels": out_channels,
                "group_id": Value::Null,
            }],
        });
        workspace::write_json_atomic(&job.job_dir, &job.manifest_path, &manifest)?;
        job.commit();
        workspace_value = json!({
            "directory": job.directory.clone(),
            "job_dir": workspace::path_string(&job.job_dir),
            "manifest_path": workspace::path_string(&job.manifest_path),
            "request_id": job.request_id.clone(),
        });
        manifest_path_value = Some(workspace::path_string(&job.manifest_path));
    }

    Ok(json!({
        "ok": true,
        "revision": revision,
        "start_sec": request.start_sec,
        "end_sec": request.end_sec,
        "duration_sec": duration_sec,
        "render_elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
        "sample_rate": out_rate,
        "channels": out_channels,
        "apply_pitch_edit": apply_pitch_edit,
        "output_wav_path": workspace::path_string(&written.path),
        "bytes_written": written.bytes,
        "sha256": written.sha256,
        "frames": written.frames,
        "sample_format": "wav_float32",
        "local_file": true,
        "manifest_path": manifest_path_value,
        "workspace": workspace_value,
        "warnings": warnings,
        "cache_stats": { "reused_clips": reused, "stored_clips": stored },
        "metrics": metrics,
    }))
}

pub(super) fn write_preview_wav(
    temp: &tempfile::NamedTempFile,
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
) -> Result<(), Failure> {
    let spec = hound::WavSpec {
        channels,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::new(BufWriter::new(temp.as_file()), spec)
        .map_err(|e| Failure::new("SAVE_FAILED", e.to_string()))?;
    for &sample in samples {
        writer
            .write_sample(if sample.is_finite() { sample } else { 0.0 })
            .map_err(|e| Failure::new("SAVE_FAILED", e.to_string()))?;
    }
    writer
        .finalize()
        .map_err(|e| Failure::new("SAVE_FAILED", e.to_string()))
}

fn check_expected_revision(expected: Option<&str>, revision: &str) -> Result<(), Failure> {
    if let Some(expected) = expected {
        if expected != revision {
            return Err(Failure::new(
                "REVISION_CONFLICT",
                format!(
                    "expected_revision '{expected}' does not match current revision '{revision}'"
                ),
            )
            .with_details(json!({
                "expected_revision": expected,
                "current_revision": revision,
            })));
        }
    }
    Ok(())
}

fn validate_output_wav_path(raw: &str) -> Result<PathBuf, Failure> {
    let path = Path::new(raw);
    let is_wav = path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"));
    if raw.trim().is_empty() || !path.is_absolute() || !is_wav || path.file_name().is_none() {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            "output_wav_path must be an absolute .wav path",
        ));
    }
    Ok(path.to_path_buf())
}

fn ensure_output_available(path: &Path, overwrite: Option<bool>) -> Result<(), Failure> {
    if path.exists() && overwrite != Some(true) {
        return Err(Failure::new(
            "SAVE_FAILED",
            "output_wav_path already exists; pass overwrite=true or choose a new path",
        ));
    }
    Ok(())
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

struct WrittenWav {
    path: PathBuf,
    bytes: u64,
    sha256: String,
    frames: u64,
}

/// Write one float32 WAV through a same-directory temp file, fsync, then publish.
fn write_wav_atomic(
    target: &Path,
    samples: &[f32],
    sample_rate: u32,
    channels: u16,
    overwrite: bool,
) -> Result<WrittenWav, Failure> {
    let parent = target
        .parent()
        .ok_or_else(|| Failure::new("SAVE_FAILED", "missing parent directory"))?;
    fs::create_dir_all(parent).map_err(|e| Failure::new("SAVE_FAILED", e.to_string()))?;
    let temp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| Failure::new("SAVE_FAILED", e.to_string()))?;
    write_preview_wav(&temp, samples, sample_rate, channels)?;
    temp.as_file()
        .sync_all()
        .map_err(|e| Failure::new("SAVE_FAILED", e.to_string()))?;
    if overwrite {
        temp.persist(target)
            .map_err(|e| Failure::new("SAVE_FAILED", e.to_string()))?;
    } else {
        temp.persist_noclobber(target)
            .map_err(|e| Failure::new("SAVE_FAILED", e.to_string()))?;
    }
    let bytes = fs::metadata(target)
        .map_err(|e| Failure::new("SAVE_FAILED", e.to_string()))?
        .len();
    let sha256 = hifishifter_mcp::voicebank::sha256_file(target)
        .map_err(|e| Failure::new("SAVE_FAILED", e.to_string()))?;
    let channel_count = usize::from(channels.max(1));
    let frames = (samples.len() / channel_count) as u64;
    Ok(WrittenWav {
        path: target.to_path_buf(),
        bytes,
        sha256,
        frames,
    })
}

/// Remove only files created by a failed request (never rewritten user files).
struct CreatedFilesGuard {
    paths: Vec<PathBuf>,
    keep: bool,
}

impl CreatedFilesGuard {
    fn new() -> Self {
        Self {
            paths: Vec::new(),
            keep: false,
        }
    }

    fn commit(&mut self) {
        self.keep = true;
    }
}

impl Drop for CreatedFilesGuard {
    fn drop(&mut self) {
        if !self.keep {
            for path in &self.paths {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// Concatenated compare reel: groups in request order, 250 ms of silence between them.
pub(super) struct ReelAssembly {
    pub samples: Vec<f32>,
    pub start_frames: Vec<u64>,
    pub gap_frames: u64,
    pub total_frames: u64,
    pub sample_rate: u32,
    pub channels: u16,
}

fn reel_gap_frames(sample_rate: u32) -> u64 {
    (f64::from(sample_rate) * REEL_GAP_MS as f64 / 1000.0)
        .round()
        .max(0.0) as u64
}

pub(super) fn assemble_reel(groups: &[&[f32]], sample_rate: u32, channels: u16) -> ReelAssembly {
    let channels = channels.max(1);
    let gap_frames = reel_gap_frames(sample_rate);
    let gap_samples = (gap_frames as usize).saturating_mul(usize::from(channels));
    let mut samples = Vec::new();
    let mut start_frames = Vec::with_capacity(groups.len());
    let mut cursor = 0u64;
    for (index, group) in groups.iter().enumerate() {
        start_frames.push(cursor);
        samples.extend_from_slice(group);
        let group_frames = (group.len() / usize::from(channels)) as u64;
        cursor += group_frames;
        if index + 1 < groups.len() {
            samples.resize(samples.len() + gap_samples, 0.0f32);
            cursor += gap_frames;
        }
    }
    ReelAssembly {
        samples,
        start_frames,
        gap_frames,
        total_frames: cursor,
        sample_rate,
        channels,
    }
}

struct PreparedCompareGroup {
    group_id: String,
    label: Option<String>,
    plan_id: Option<String>,
    participating: Vec<String>,
    window: RenderedPreviewWindow,
    raw_metrics: Value,
    match_gain: f64,
    match_gain_db: f64,
    matched_peak: f64,
    matched_clipped: usize,
}

pub(super) fn collect_window_boundaries(
    tl: &TimelineState,
    start_sec: f64,
    end_sec: f64,
) -> Vec<(String, &'static str, f64)> {
    let mut out = Vec::new();
    for clip in &tl.clips {
        if clip.muted {
            continue;
        }
        if clip.start_sec > start_sec + 0.005 && clip.start_sec < end_sec - 0.005 {
            out.push((clip.id.clone(), "clip_start", clip.start_sec));
        }
        let clip_end = clip.start_sec + clip.length_sec;
        if clip_end > start_sec + 0.005 && clip_end < end_sec - 0.005 {
            out.push((clip.id.clone(), "clip_end", clip_end));
        }
    }
    out
}

fn linear_to_dbfs(v: f64) -> f64 {
    if v <= 1e-9 {
        -180.0
    } else {
        20.0 * v.log10()
    }
}

pub(super) fn compute_acoustic_metrics(
    interleaved: &[f32],
    sample_rate: u32,
    channels: u16,
    window_start_sec: f64,
    boundaries: &[(String, &'static str, f64)],
) -> Value {
    let ch = (channels.max(1)) as usize;
    let total_frames = interleaved.len() / ch;
    let mut peak = 0.0f64;
    let mut sum_sq = 0.0f64;
    let mut clipped_samples = 0usize;
    let mut non_finite_samples = 0usize;

    let mut mono = Vec::with_capacity(total_frames);
    for frame in interleaved.chunks_exact(ch) {
        let mut mono_acc = 0.0f64;
        for &s in frame {
            if !s.is_finite() {
                non_finite_samples += 1;
                continue;
            }
            let a = (s as f64).abs();
            if a > peak {
                peak = a;
            }
            if a > 1.0 {
                clipped_samples += 1;
            }
            sum_sq += (s as f64) * (s as f64);
            mono_acc += s as f64;
        }
        mono.push((mono_acc / ch as f64) as f32);
    }

    let rms = if !interleaved.is_empty() {
        (sum_sq / interleaved.len() as f64).sqrt()
    } else {
        0.0
    };

    // 20ms window activity & internal dropout detection (>= 40ms silent hole between active regions).
    let win_frames = ((sample_rate as usize) / 50).max(1);
    let active_thresh = 10f64.powf(-55.0 / 20.0); // -55 dBFS
    let mut win_active = Vec::new();
    for chunk in mono.chunks(win_frames) {
        let w_rms = (chunk.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>()
            / chunk.len().max(1) as f64)
            .sqrt();
        win_active.push(w_rms >= active_thresh);
    }
    let active_count = win_active.iter().filter(|&&a| a).count();
    let active_ratio = if win_active.is_empty() {
        0.0
    } else {
        active_count as f64 / win_active.len() as f64
    };

    let mut silent_dropouts = 0usize;
    if let (Some(first_act), Some(last_act)) = (
        win_active.iter().position(|&a| a),
        win_active.iter().rposition(|&a| a),
    ) {
        let mut run = 0usize;
        for &is_act in &win_active[first_act..=last_act] {
            if !is_act {
                run += 1;
            } else {
                if run >= 2 {
                    silent_dropouts += 1;
                }
                run = 0;
            }
        }
    }

    let radius = ((sample_rate as f64) * 0.005).round() as usize; // +-5ms click window
    let boundary_checks: Vec<Value> = boundaries
        .iter()
        .map(|(clip_id, kind, sec)| {
            let center = ((*sec - window_start_sec) * sample_rate as f64).round() as isize;
            let lo = (center - radius as isize).max(1) as usize;
            let hi = ((center + radius as isize) as usize).min(mono.len());
            let mut max_step = 0.0f64;
            if hi > lo {
                for idx in lo..hi {
                    let step = (mono[idx] as f64 - mono[idx - 1] as f64).abs();
                    if step > max_step {
                        max_step = step;
                    }
                }
            }
            json!({
                "clip_id": clip_id,
                "kind": kind,
                "position_sec": sec,
                "max_sample_step": max_step,
                "click_suspect": max_step > 0.35,
            })
        })
        .collect();

    json!({
        "peak_linear": peak,
        "peak_dbfs": linear_to_dbfs(peak),
        "rms_dbfs": linear_to_dbfs(rms),
        "clipped_samples": clipped_samples,
        "non_finite_samples": non_finite_samples,
        "active_window_ratio": active_ratio,
        "internal_silent_dropout_count": silent_dropouts,
        "boundary_checks": boundary_checks,
    })
}

/// Render one bounded preview window from a caller-owned timeline snapshot.
/// Used by `hfs_compare_preview` for each reference/existing/candidate group
/// without mutating the live project or transport.
pub(super) struct RenderedPreviewWindow {
    pub interleaved: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_sec: f64,
    pub metrics: Value,
}

pub(super) fn render_preview_window(
    timeline: &TimelineState,
    start_sec: f64,
    end_sec: f64,
    sample_rate: u32,
    apply_pitch_edit: bool,
) -> Result<RenderedPreviewWindow, Failure> {
    let boundary_times = collect_window_boundaries(timeline, start_sec, end_sec);
    let cache_stats = Arc::new(hifishifter_kernel::mixdown::MixdownCacheStats::default());
    let opts = hifishifter_kernel::mixdown::MixdownOptions {
        sample_rate,
        start_sec,
        end_sec: Some(end_sec),
        stretch: hifishifter_kernel::time_stretch::resolved_external_stretch_algorithm(),
        apply_pitch_edit,
        output: hifishifter_kernel::encode::OutputSpec::wav_32f(),
        quality_preset: hifishifter_kernel::mixdown::QualityPreset::Realtime,
        cancel_flag: None,
        progress: None,
        gain_scope: hifishifter_kernel::gain::GainScope::AppOwned,
        cache_stats: Some(cache_stats),
    };
    let (out_rate, out_channels, duration_sec, interleaved) =
        hifishifter_kernel::mixdown::render_mixdown_interleaved(timeline, opts)
            .map_err(|e| Failure::new("PREVIEW_RENDER_FAILED", e))?;
    let metrics = compute_acoustic_metrics(
        &interleaved,
        out_rate,
        out_channels,
        start_sec,
        &boundary_times,
    );
    Ok(RenderedPreviewWindow {
        interleaved,
        sample_rate: out_rate,
        channels: out_channels,
        duration_sec,
        metrics,
    })
}

/// Keep only the requested track set (including children of a requested root)
/// in an offscreen preview timeline. The live project is never modified.
pub(super) fn isolate_preview_tracks(
    timeline: &mut TimelineState,
    filter_ids: &[String],
) -> Result<Vec<String>, Failure> {
    if filter_ids.is_empty() {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            "track_ids must be non-empty when provided",
        ));
    }
    let mut keep = HashSet::new();
    for id in filter_ids {
        if !timeline.tracks.iter().any(|t| t.id == *id) {
            return Err(Failure::new("TRACK_NOT_FOUND", id.clone()));
        }
        keep.insert(id.clone());
        for t in &timeline.tracks {
            if timeline.resolve_root_track_id(&t.id).as_deref() == Some(id.as_str()) {
                keep.insert(t.id.clone());
            }
        }
        let mut cur = timeline
            .tracks
            .iter()
            .find(|t| t.id == *id)
            .and_then(|t| t.parent_id.clone());
        while let Some(pid) = cur {
            keep.insert(pid.clone());
            cur = timeline
                .tracks
                .iter()
                .find(|t| t.id == pid)
                .and_then(|t| t.parent_id.clone());
        }
    }
    for track in &mut timeline.tracks {
        track.solo = false;
        track.muted = !keep.contains(&track.id);
    }
    let requested_exact: HashSet<&str> = filter_ids.iter().map(String::as_str).collect();
    let any_root_requested = filter_ids.iter().any(|id| {
        timeline
            .tracks
            .iter()
            .any(|t| t.id == *id && t.parent_id.is_none())
    });
    if !any_root_requested {
        for clip in &mut timeline.clips {
            if !requested_exact.contains(clip.track_id.as_str()) {
                clip.muted = true;
            }
        }
    }
    let mut out: Vec<String> = timeline
        .tracks
        .iter()
        .filter(|t| !t.muted)
        .map(|t| t.id.clone())
        .collect();
    out.sort();
    Ok(out)
}

/// Render reference/existing/candidate groups against one frozen project
/// snapshot. `apply_plan` lets the caller project a stored syllable plan onto
/// a cloned timeline without touching the live project.
pub(super) fn execute_compare_preview_with_plan<F>(
    state: &AppState,
    control: &McpControl,
    revision: &str,
    request: ComparePreviewRequest,
    mut apply_plan: F,
) -> Result<Value, Failure>
where
    F: FnMut(&str) -> Result<TimelineState, Failure>,
{
    check_expected_revision(request.expected_revision.as_deref(), revision)?;
    draft::finite(request.start_sec, 0.0, 86400.0, "start_sec")?;
    draft::finite(request.end_sec, 0.0, 86400.0, "end_sec")?;
    let padding_before = request.padding_before_sec.unwrap_or(0.0);
    let padding_after = request.padding_after_sec.unwrap_or(0.0);
    for (value, name) in [
        (padding_before, "padding_before_sec"),
        (padding_after, "padding_after_sec"),
    ] {
        if !value.is_finite() || !(0.0..=30.0).contains(&value) {
            return Err(Failure::new(
                "INVALID_ARGUMENT",
                format!("{name} must be finite and in [0, 30]"),
            ));
        }
    }
    let start_sec = (request.start_sec - padding_before).max(0.0);
    let end_sec = request.end_sec + padding_after;
    let span = end_sec - start_sec;
    if !(span > 0.0 && span <= MAX_PREVIEW_DURATION_SEC) {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            format!(
                "compare window (including padding) must be in (0, {MAX_PREVIEW_DURATION_SEC}] seconds"
            ),
        ));
    }
    let sample_rate = request.sample_rate.unwrap_or(44_100);
    if !(8_000..=96_000).contains(&sample_rate) {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            "sample_rate must be in 8000..=96000",
        ));
    }
    if request.workspace.is_some() && request.output_wav_path.is_some() {
        return Err(Failure::new(
            "INVALID_ARGUMENT",
            "workspace and output_wav_path are mutually exclusive",
        ));
    }
    let mut warnings: Vec<&'static str> = Vec::new();
    if request.include_audio == Some(true) {
        warnings.push("include_audio_ignored_local_files_only");
    }

    let base_tl = state.timeline.lock_or_recover().clone();
    let mut specs: Vec<(String, Option<String>, Option<Vec<String>>, Option<String>)> = Vec::new();
    for group in &request.groups {
        specs.push((
            group.group_id.clone(),
            group.label.clone(),
            group.track_ids.clone(),
            group.plan_id.clone(),
        ));
    }
    if specs.is_empty() {
        if let Some(ids) = &request.reference_track_ids {
            specs.push((
                "reference".into(),
                Some("reference".into()),
                Some(ids.clone()),
                None,
            ));
        }
        if let Some(ids) = &request.existing_track_ids {
            specs.push((
                "existing".into(),
                Some("existing".into()),
                Some(ids.clone()),
                None,
            ));
        }
        if let Some(plan_id) = &request.plan_id {
            specs.push((
                "candidate".into(),
                Some("candidate".into()),
                None,
                Some(plan_id.clone()),
            ));
        }
        if specs.is_empty() {
            return Err(Failure::new(
                "INVALID_ARGUMENT",
                "provide groups, reference/existing track IDs, or plan_id",
            ));
        }
    }

    let mut seen_group_ids = HashSet::new();
    for (group_id, ..) in &specs {
        if group_id.trim().is_empty() {
            return Err(Failure::new(
                "INVALID_ARGUMENT",
                "group_id must be non-empty",
            ));
        }
        if !seen_group_ids.insert(group_id.clone()) {
            return Err(Failure::new(
                "INVALID_ARGUMENT",
                format!("duplicate group_id '{group_id}'"),
            ));
        }
    }

    let overwrite = request.overwrite == Some(true);
    let explicit_output = request
        .output_wav_path
        .as_deref()
        .map(validate_output_wav_path)
        .transpose()?;
    let mut explicit_targets: Option<Vec<PathBuf>> = None;
    if let Some(base_path) = &explicit_output {
        let targets = if specs.len() == 1 {
            vec![base_path.clone()]
        } else {
            let parent = base_path
                .parent()
                .ok_or_else(|| Failure::new("SAVE_FAILED", "missing parent directory"))?;
            let stem = base_path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or_else(|| {
                    Failure::new(
                        "INVALID_ARGUMENT",
                        "output_wav_path must have a .wav file name",
                    )
                })?;
            let mut targets = Vec::with_capacity(specs.len());
            for (group_id, ..) in &specs {
                let safe = workspace::sanitize_component(
                    group_id,
                    "group",
                    workspace::MAX_COMPONENT_CHARS,
                );
                targets.push(parent.join(format!("{stem}__{safe}.wav")));
            }
            targets
        };
        let mut seen_targets = HashSet::new();
        for target in &targets {
            let key = workspace::path_string(target).to_lowercase();
            if !seen_targets.insert(key) {
                return Err(Failure::new(
                    "INVALID_ARGUMENT",
                    format!(
                        "group IDs map to the same output file '{}'",
                        target.display()
                    ),
                ));
            }
            ensure_output_available(target, request.overwrite)?;
        }
        explicit_targets = Some(targets);
    }

    let mut rendered = Vec::new();
    for (group_id, label, track_ids, plan_id) in specs {
        let mut group_tl = match &plan_id {
            Some(plan_id) => apply_plan(plan_id)?,
            None => base_tl.clone(),
        };
        let participating = match &track_ids {
            Some(ids) => isolate_preview_tracks(&mut group_tl, ids)?,
            None => {
                let mut ids: Vec<String> = group_tl
                    .tracks
                    .iter()
                    .filter(|t| !t.muted)
                    .map(|t| t.id.clone())
                    .collect();
                ids.sort();
                ids
            }
        };
        let window = render_preview_window(&group_tl, start_sec, end_sec, sample_rate, true)?;
        rendered.push((group_id, label, plan_id, participating, window));
    }

    // Loudness matching targets the first reference group's RMS; without an
    // explicit reference, the first non-silent group sets the target.
    let target_rms = rendered
        .iter()
        .find(|(group_id, ..)| group_id == "reference")
        .or_else(|| rendered.first())
        .map(|(_, _, _, _, window)| {
            let m = &window.metrics;
            m.get("rms_dbfs")
                .and_then(Value::as_f64)
                .map(|db| 10f64.powf(db / 20.0))
                .unwrap_or(0.0)
        })
        .unwrap_or(0.0);
    let loudness_match = request.loudness_match.unwrap_or(false);
    let mut prepared: Vec<PreparedCompareGroup> = Vec::with_capacity(rendered.len());
    for (group_id, label, plan_id, participating, mut window) in rendered {
        let raw_metrics = window.metrics.clone();
        let raw_rms = raw_metrics
            .get("rms_dbfs")
            .and_then(Value::as_f64)
            .map(|db| 10f64.powf(db / 20.0))
            .unwrap_or(0.0);
        let match_gain = if loudness_match && raw_rms > 1e-9 && target_rms > 1e-9 {
            (target_rms / raw_rms).clamp(0.05, 20.0)
        } else {
            1.0
        };
        let mut match_gain_db = 0.0;
        if (match_gain - 1.0).abs() > 1e-12 {
            match_gain_db = 20.0 * match_gain.log10();
            for sample in &mut window.interleaved {
                *sample = (*sample as f64 * match_gain) as f32;
            }
        }
        let mut matched_peak = 0.0f64;
        let mut matched_clipped = 0usize;
        for &sample in &window.interleaved {
            let abs = (sample as f64).abs();
            if abs > matched_peak {
                matched_peak = abs;
            }
            if abs > 1.0 {
                matched_clipped += 1;
            }
        }
        prepared.push(PreparedCompareGroup {
            group_id,
            label,
            plan_id,
            participating,
            window,
            raw_metrics,
            match_gain,
            match_gain_db,
            matched_peak,
            matched_clipped,
        });
    }

    let mut job: Option<PreviewJob> = if explicit_targets.is_none() {
        Some(workspace::prepare_job(control, request.workspace.as_ref())?)
    } else {
        None
    };
    let targets: Vec<PathBuf> = match (&explicit_targets, job.as_ref()) {
        (Some(targets), _) => targets.clone(),
        (None, Some(job)) => (0..prepared.len())
            .map(|index| job.job_dir.join(format!("{:02}.wav", index + 1)))
            .collect(),
        (None, None) => {
            return Err(Failure::new(
                "SAVE_FAILED",
                "preview output location is unavailable",
            ));
        }
    };
    let channels = prepared
        .first()
        .map(|group| group.window.channels)
        .unwrap_or(2);
    let actual_sample_rate = prepared
        .first()
        .map(|group| group.window.sample_rate)
        .unwrap_or(sample_rate);
    if job.as_ref().is_some_and(|job| job.reel)
        && prepared.iter().any(|group| {
            group.window.sample_rate != actual_sample_rate || group.window.channels != channels
        })
    {
        return Err(Failure::new(
            "PREVIEW_RENDER_FAILED",
            "compare groups rendered with different sample rates or channels; cannot build reel",
        ));
    }
    let reel = if job.as_ref().is_some_and(|job| job.reel) {
        let slices: Vec<&[f32]> = prepared
            .iter()
            .map(|group| group.window.interleaved.as_slice())
            .collect();
        Some(assemble_reel(&slices, actual_sample_rate, channels))
    } else {
        None
    };

    let mut explicit_cleanup = CreatedFilesGuard::new();
    let mut groups = Vec::with_capacity(prepared.len());
    let mut manifest_files = Vec::with_capacity(prepared.len());
    for (index, group) in prepared.iter().enumerate() {
        let target = &targets[index];
        let existed_before = target.exists();
        let written = write_wav_atomic(
            target,
            &group.window.interleaved,
            group.window.sample_rate,
            group.window.channels,
            overwrite && explicit_targets.is_some(),
        )?;
        if explicit_targets.is_some() && !existed_before {
            explicit_cleanup.paths.push(target.clone());
        }
        let reel_start_frame = reel
            .as_ref()
            .and_then(|assembly| assembly.start_frames.get(index).copied());
        let loudness_match_value = json!({
            "target_rms": target_rms,
            "match_gain_linear": group.match_gain,
            "match_gain_db": group.match_gain_db,
            "matched_peak_linear": group.matched_peak,
            "matched_clipped_samples": group.matched_clipped,
        });
        let group_value = json!({
            "group_id": &group.group_id,
            "label": &group.label,
            "plan_id": &group.plan_id,
            "track_ids": &group.participating,
            "duration_sec": group.window.duration_sec,
            "sample_rate": group.window.sample_rate,
            "channels": group.window.channels,
            "frames": written.frames,
            "raw_metrics": &group.raw_metrics,
            "loudness_match": loudness_match_value,
            "path": workspace::path_string(&written.path),
            "bytes": written.bytes,
            "sha256": written.sha256,
            "reel_start_frame": reel_start_frame,
        });
        manifest_files.push(group_value.clone());
        groups.push(group_value);
    }

    let mut reel_written: Option<WrittenWav> = None;
    if let (Some(job), Some(assembly)) = (job.as_ref(), reel.as_ref()) {
        reel_written = Some(write_wav_atomic(
            &job.job_dir.join("reel.wav"),
            &assembly.samples,
            assembly.sample_rate,
            assembly.channels,
            false,
        )?);
    }

    let mut job_dir_value: Option<String> = None;
    let mut manifest_path_value: Option<String> = None;
    let mut request_id_value: Option<String> = None;
    if let Some(job) = job.as_mut() {
        let reel_value = match (&reel, &reel_written) {
            (Some(assembly), Some(written)) => json!({
                "path": workspace::path_string(&written.path),
                "bytes": written.bytes,
                "sha256": written.sha256.as_str(),
                "frames": assembly.total_frames,
                "sample_rate": assembly.sample_rate,
                "channels": assembly.channels,
                "gap_ms": REEL_GAP_MS,
                "gap_frames": assembly.gap_frames,
            }),
            _ => Value::Null,
        };
        let manifest = json!({
            "schema": PREVIEW_MANIFEST_SCHEMA,
            "version": 1,
            "kind": "compare_preview",
            "revision": revision,
            "instance_id": control.instance_id,
            "request_id": job.request_id.clone(),
            "created_at_unix_ms": now_unix_ms(),
            "window": {
                "start_sec": start_sec,
                "end_sec": end_sec,
                "requested_start_sec": request.start_sec,
                "requested_end_sec": request.end_sec,
                "padding_before_sec": padding_before,
                "padding_after_sec": padding_after,
                "duration_sec": end_sec - start_sec,
            },
            "start_sec": request.start_sec,
            "end_sec": request.end_sec,
            "padded_start_sec": start_sec,
            "padded_end_sec": end_sec,
            "sample_rate": actual_sample_rate,
            "channels": channels,
            "apply_pitch_edit": true,
            "loudness_match": loudness_match,
            "local_file": true,
            "reel_gap_ms": REEL_GAP_MS,
            "reel": reel_value,
            "files": &manifest_files,
        });
        workspace::write_json_atomic(&job.job_dir, &job.manifest_path, &manifest)?;
        job.commit();
        request_id_value = job.request_id.clone();
        job_dir_value = Some(workspace::path_string(&job.job_dir));
        manifest_path_value = Some(workspace::path_string(&job.manifest_path));
    }
    explicit_cleanup.commit();

    let reel_path = reel_written
        .as_ref()
        .map(|written| workspace::path_string(&written.path));
    let reel_frames = reel.as_ref().map(|assembly| assembly.total_frames);
    Ok(json!({
        "ok": true,
        "revision": revision,
        "request_id": request_id_value,
        "manifest_path": manifest_path_value,
        "job_dir": job_dir_value,
        "start_sec": request.start_sec,
        "end_sec": request.end_sec,
        "padded_start_sec": start_sec,
        "padded_end_sec": end_sec,
        "sample_rate": sample_rate,
        "loudness_match": loudness_match,
        "local_file": true,
        "reel_path": reel_path,
        "reel_frames": reel_frames,
        "reel_gap_ms": REEL_GAP_MS,
        "warnings": warnings,
        "groups": groups,
    }))
}

#[cfg(test)]
mod tests;
