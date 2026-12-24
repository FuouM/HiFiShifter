//! Frozen synthesis input: only Rust values and `Arc`s of authorized PCM; it borrows no document
//! lock and calls no host ARA interface.
//!
//! Design notes: docs/backend/hifishifter-plugin/render/input.md

use super::snapshot::{mix_plain_regions, PlaybackSnapshot};
use super::source::{source_content_stamp, SourcePcm};
use hifishifter_ara::mapping::AraPlaybackRegion;
use hifishifter_kernel::mixdown::{
    clip_source_read, render_mixdown_with_pcm, MixdownOptions, MixdownPcm, SourceIdentity,
    SourceRead,
};
use hifishifter_kernel::state::TimelineState;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// The **conclusion** of one render. "Nothing renderable this round" and "render failed" are
/// different: an empty snapshot would overwrite the last good one, and an `Err` would flash the
/// status bar (an empty round is normal while dragging a clip). Publish nothing in that case.
pub(crate) enum RenderOutcome {
    Snapshots(Vec<Arc<PlaybackSnapshot>>),
    /// Audio content exists but no clip is renderable yet this round (dragging / not authorized /
    /// host has not added regions). **Not a failure**: nothing new to publish.
    Nothing,
    /// **Only MIDI / no audio content at all** on the timeline: silence is expected. A third state
    /// so the watchdog does not report "No audio reached the renderer for 10 s" for a MIDI-only
    /// project (see the design notes).
    Silence,
}

impl RenderOutcome {
    #[cfg(test)]
    pub(crate) fn into_snapshots(self) -> Vec<Arc<PlaybackSnapshot>> {
        match self {
            Self::Snapshots(snapshots) => snapshots,
            Self::Nothing | Self::Silence => Vec::new(),
        }
    }
}

fn without_unpublished_sources(
    timeline: &TimelineState,
    sources: &HashMap<String, Arc<SourcePcm>>,
) -> (Option<TimelineState>, Option<String>) {
    let missing_source = timeline
        .clips
        .iter()
        .filter_map(|clip| clip.source_path().as_ref())
        .find(|id| !sources.contains_key(*id))
        .cloned();
    if missing_source.is_none() {
        return (None, None);
    }
    let mut view = timeline.clone();
    let before = view.clips.len();
    view.clips.retain(|clip| match clip.source_path().as_ref() {
        Some(id) => sources.contains_key(id),
        None => true,
    });
    hifishifter_kernel::log_limiter::emit_limited_key(
        log::Level::Warn,
        "ara.render.missing-source",
        format_args!(
            "[ara] render skipped {} clip(s) whose host PCM is not published yet; \
             the rest of the timeline still renders",
            before - view.clips.len()
        ),
    );
    (Some(view), missing_source)
}

pub(crate) struct RenderInput {
    pub timeline: Option<TimelineState>,
    pub regions: Vec<AraPlaybackRegion>,
    pub sources: HashMap<String, Arc<SourcePcm>>,
    /// Project sample rate (Hz) reported by the host; `None` = not given, the pass-through path
    /// reads host units as is. Needed because `mix_plain_regions` locates source samples from the
    /// host's modification time when there is no kernel render (`timeline == None`).
    pub project_sample_rate: Option<f64>,
    pub clip_parameters: BTreeMap<String, hifishifter_kernel::state::TrackParamsState>,
    /// Render only this project time window (seconds); `None` = whole span. Whole-span memory is
    /// proportional to the span, so long projects render only near the playhead; frames outside the
    /// window declare no coverage and fall back to the host original (see
    /// `PlaybackSnapshot::covered`).
    pub window: Option<(f64, f64)>,
    /// Gain ownership: ARA item/take/track gains are all applied by the host (HostOwned); the
    /// Capture timeline belongs to the plugin (AppOwned).
    pub gain_scope: hifishifter_kernel::gain::GainScope,
}

impl RenderInput {
    pub(crate) fn has_unpublished_sources(&self) -> bool {
        self.regions.iter().any(|region| {
            !self
                .sources
                .contains_key(&region.audio_source_persistent_id)
        })
    }
}
/// Coverage ranges in the output frame domain: "these frames really belong to us" (ascending,
/// disjoint, clamped into the snapshot window). Capture has several shapes of "we did not get the
/// samples" (start-up bridge, dropped blocks, loop tailoring) that are digital zeros in the
/// material but **absent** in `Segment::coverage`; this reports the facts and fixes nothing, so
/// the playback side's existing fallback and fades take over. Empty = the whole span counts
/// (sources without coverage info, or a window fully covered). See the design notes.
fn snapshot_covered(
    timeline: &TimelineState,
    sources: &HashMap<String, Arc<SourcePcm>>,
    start_sec: f64,
    end_sec: f64,
    sample_rate: u32,
) -> Vec<std::ops::Range<i64>> {
    let rate = sample_rate as f64;
    let origin = (start_sec * rate).round() as i64;
    let limit = (end_sec * rate).round() as i64;
    let mut covered: Vec<std::ops::Range<i64>> = Vec::new();
    for clip in &timeline.clips {
        let Some(id) = clip.source_path().as_ref() else {
            continue;
        };
        let Some(pcm) = sources.get(id) else {
            continue;
        };
        let clip_start = clip.start_sec;
        let clip_end = clip.start_sec + clip.length_sec;
        if !(clip_start.is_finite() && clip_end.is_finite()) || clip_end <= clip_start {
            continue;
        }
        let take = clip
            .takes
            .get(clip.active_take_index())
            .or_else(|| clip.takes.first());
        let rate_ratio = take
            .map(|take| f64::from(take.playback_rate))
            .unwrap_or(f64::from(clip.playback_rate()));
        if clip.reversed() || take.is_some_and(|take| take.loop_enabled) {
            push_covered(&mut covered, origin..limit);
            continue;
        }
        if !rate_ratio.is_finite() || rate_ratio <= 0.0 {
            push_covered(&mut covered, origin..limit);
            continue;
        }
        if pcm.covered.is_empty() {
            push_covered(&mut covered, origin..limit);
            continue;
        }
        let source_rate = f64::from(pcm.sample_rate.max(1));
        let source_start = clip.source_start_sec();
        let map = |frame: usize| -> i64 {
            let source_sec = frame as f64 / source_rate;
            let play_sec = clip_start + (source_sec - source_start) / rate_ratio;
            (play_sec * rate).round() as i64
        };
        for range in &pcm.covered {
            let from = map(range.start)
                .max(origin)
                .max((clip_start * rate).round() as i64);
            let to = map(range.end)
                .min(limit)
                .min((clip_end * rate).round() as i64);
            if from < to {
                push_covered(&mut covered, from..to);
            }
        }
    }
    // Sort, then merge: segments may overlap and are not time-ordered, and `is_covered` binary
    // searches, so a non-ascending table would randomly swap "has source" and "no source".
    normalize_covered(&mut covered);
    // A fully covered window returns empty ("all counts"; no extra edge for `edge_gain`).
    if covered.len() == 1 && covered[0].start <= origin && covered[0].end >= limit {
        return Vec::new();
    }
    covered
}

fn normalize_covered(covered: &mut Vec<std::ops::Range<i64>>) {
    covered.retain(|range| range.start < range.end);
    if covered.len() < 2 {
        return;
    }
    covered.sort_by_key(|range| range.start);
    let mut merged: Vec<std::ops::Range<i64>> = Vec::with_capacity(covered.len());
    for range in covered.drain(..) {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    *covered = merged;
}

fn push_covered(covered: &mut Vec<std::ops::Range<i64>>, range: std::ops::Range<i64>) {
    if range.start < range.end {
        covered.push(range);
    }
}

/// Frame range (source-domain **absolute** frames) that this render's clips read from one source.
/// Uses the union of `hifishifter_kernel::mixdown::clip_source_read` per clip, the **same
/// function** the kernel slicing uses, so the two windows cannot drift; over-reading at worst falls
/// back to the pre-windowing whole source. `None` = no clip reads this source.
fn source_frame_window(
    timeline: &TimelineState,
    id: &str,
    pcm: &SourcePcm,
    window: (f64, f64),
) -> Option<std::ops::Range<usize>> {
    let total_frames = pcm.planes.first().map_or(0, Vec::len);
    if pcm.planes.is_empty() || total_frames < 2 {
        return None;
    }
    let mut need: Option<std::ops::Range<usize>> = None;
    for clip in &timeline.clips {
        if clip.source_path().as_deref() != Some(id) {
            continue;
        }
        match clip_source_read(clip, pcm.sample_rate, total_frames, window) {
            SourceRead::None => {}
            // Loop wrap: the needed frames are not one range, so take the whole media.
            SourceRead::WholeMedia => return Some(0..total_frames),
            SourceRead::Frames(range) => {
                need = Some(match need {
                    None => range,
                    Some(acc) => acc.start.min(range.start)..acc.end.max(range.end),
                });
            }
        }
    }
    need
}

fn interleave_window(
    pcm: &SourcePcm,
    want: &std::ops::Range<usize>,
) -> Result<(Vec<f32>, usize), String> {
    let channels = pcm.planes.len();
    if channels == 0 {
        return Err("host interleaved PCM has no channels".into());
    }
    let total_frames = pcm.planes.first().map_or(0, Vec::len);
    if want.start >= want.end || want.end > total_frames {
        return Err(format!(
            "host interleaved PCM window [{}, {}) is outside the media ({total_frames} frames)",
            want.start, want.end
        ));
    }
    let samples_len = (want.end - want.start)
        .checked_mul(channels)
        .ok_or("host interleaved PCM size overflow")?;
    let bytes = samples_len
        .checked_mul(4)
        .ok_or("host interleaved PCM size overflow")?;
    let mut samples = Vec::with_capacity(samples_len);
    for frame in want.clone() {
        for plane in &pcm.planes {
            samples.push(plane[frame]);
        }
    }
    Ok((samples, bytes))
}

/// One mix request (shared by playback snapshots and export). Packed so the two paths share one
/// convention and drift becomes a compile error.
struct MixRequest<'a> {
    timeline: &'a TimelineState,
    sources: &'a HashMap<String, MixdownPcm>,
    start_sec: f64,
    end_sec: f64,
    sample_rate: u32,
    cancel: &'a Arc<AtomicBool>,
    progress: Option<hifishifter_kernel::mixdown::ProgressCallback>,
    /// MCP export/preview may request a dry arrangement (`false`). Playback and
    /// the UI export always apply pitch edits.
    apply_pitch_edit: bool,
}

pub(crate) struct ExportRequest<'a> {
    pub start_sec: f64,
    pub end_sec: f64,
    pub output_path: &'a std::path::Path,
    pub spec: &'a hifishifter_kernel::encode::OutputSpec,
    pub sample_rate: u32,
    pub cancel: Arc<AtomicBool>,
    pub progress: Option<hifishifter_kernel::mixdown::ProgressCallback>,
    pub apply_pitch_edit: bool,
}

impl RenderInput {
    pub fn render(&self, cancel: Arc<AtomicBool>) -> Result<RenderOutcome, String> {
        self.render_with_progress(cancel, None)
    }

    /// Whether the timeline has **audio content**: published regions count; otherwise a kernel
    /// clip with `source_path.is_some()` and `midi_content_kind().is_none()` counts; else none.
    /// `midi_content_kind` rather than `source_path`: a MIDI take can carry a `source_path` but
    /// produces no audio, and counting it would keep MIDI-only projects waiting.
    pub(crate) fn has_audio_content(&self) -> bool {
        if !self.regions.is_empty() {
            return true;
        }
        let Some(timeline) = &self.timeline else {
            return !self.sources.is_empty();
        };
        timeline
            .clips
            .iter()
            .any(|clip| clip.source_path().is_some() && clip.midi_content_kind().is_none())
    }

    fn project_rate(&self) -> u32 {
        let rate = self.project_sample_rate.unwrap_or(44100.0);
        if rate.is_finite() && rate > 0.0 {
            rate.round().clamp(1.0, u32::MAX as f64) as u32
        } else {
            44100
        }
    }

    fn native_sample_rate(project_rate: u32) -> u32 {
        let rate = f64::from(project_rate.max(1));
        let integral_multiple = |base: f64| {
            let ratio = rate / base;
            ratio >= 1.0 && (ratio - ratio.round()).abs() <= 1e-6
        };
        if integral_multiple(44100.0) {
            44100
        } else if integral_multiple(48000.0) {
            48000
        } else if (rate - 44100.0).abs() <= (rate - 48000.0).abs() {
            44100
        } else {
            48000
        }
    }

    pub fn render_with_progress(
        &self,
        cancel: Arc<AtomicBool>,
        progress: Option<hifishifter_kernel::mixdown::ProgressCallback>,
    ) -> Result<RenderOutcome, String> {
        self.render_with_progress_and_cache(cancel, progress, None)
    }

    pub(crate) fn render_with_progress_and_cache(
        &self,
        cancel: Arc<AtomicBool>,
        progress: Option<hifishifter_kernel::mixdown::ProgressCallback>,
        cache: Option<&super::interleaved::InterleavedCache>,
    ) -> Result<RenderOutcome, String> {
        if cancel.load(Ordering::Acquire) {
            return Err("host preparation cancelled".into());
        }
        let Some(timeline) = &self.timeline else {
            if cancel.load(Ordering::Acquire) {
                return Err("host preparation cancelled".into());
            }
            let rate = Self::native_sample_rate(self.project_rate());
            let snapshot =
                mix_plain_regions(&self.regions, &self.sources, rate, self.project_sample_rate)
                    .map_err(|e| format!("snapshot unavailable: {e:?}"))?;
            let shared = Arc::new(snapshot);
            return Ok(RenderOutcome::Snapshots(vec![Arc::clone(&shared), shared]));
        };
        /*
         * 【顺序很重要】“没有音频内容”必须排在“region 为空”之前。
         *
         * 只有 MIDI 的工程两个条件同时成立；先判 region 会把常态的静音工程
         * 归到“等待宿主补 region”，10 秒后就是一条红字。
         */
        if !self.has_audio_content() {
            return Ok(RenderOutcome::Silence);
        }
        if self.regions.is_empty() {
            return Ok(RenderOutcome::Nothing);
        }
        if timeline.clips.is_empty() {
            return Ok(RenderOutcome::Nothing);
        }
        // Only real forward time stretch handled by the kernel is allowed; the plain PCM mixer does
        // not, and content-based fades have their own contract. The host project rate (not a fixed
        // 44100) converts playback-domain seconds to output frames, or 96/192 kHz projects would
        // misplace the whole snapshot; `setupProcessing` gives the rate, 44100 if absent.
        let project_rate = self.project_rate();
        super::snapshot::validate_regions_with_fades(
            &self.regions,
            &self.sources,
            project_rate,
            true,
            true,
        )
        .map_err(|error| match error {
            super::snapshot::SnapshotError::MissingSource => format!(
                "{}: a region still points at a source the host has not published yet",
                crate::editor::errors::HOST_PCM_UNAVAILABLE
            ),
            other => format!("unsupported host region: {other:?}"),
        })?;
        let sanitized = timeline
            .clips
            .iter()
            .any(|clip| !clip.start_sec.is_finite() || !clip.length_sec.is_finite())
            .then(|| {
                let mut view = timeline.clone();
                view.clips
                    .retain(|clip| clip.start_sec.is_finite() && clip.length_sec.is_finite());
                view
            });
        let timeline = sanitized.as_ref().unwrap_or(timeline);
        let (view, missing_source) = without_unpublished_sources(timeline, &self.sources);
        let timeline = view.as_ref().unwrap_or(timeline);
        if let Some(id) = missing_source {
            return Err(format!(
                "{}: {id}",
                crate::editor::errors::HOST_PCM_UNAVAILABLE
            ));
        }
        if timeline.clips.is_empty() {
            return Ok(RenderOutcome::Nothing);
        }
        if let Some(view) = &sanitized {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "ara.render.nonfinite-clip",
                format_args!(
                    "[ara] dropped {} clip(s) with non-finite geometry from this render; \
                     the rest of the timeline is published",
                    self.timeline
                        .as_ref()
                        .map_or(0, |original| original.clips.len() - view.clips.len())
                ),
            );
        }
        let mut start = f64::INFINITY;
        let mut end = f64::NEG_INFINITY;
        for clip in &timeline.clips {
            start = start.min(clip.start_sec);
            end = end.max(clip.start_sec + clip.length_sec);
        }
        if !(start.is_finite() && end.is_finite()) || end <= start.max(0.0) {
            return Ok(RenderOutcome::Nothing);
        }
        let (mut start, mut end) = (start.max(0.0), end);
        if let Some((lo, hi)) = self.window {
            if lo.is_finite() && hi.is_finite() && hi > lo {
                start = start.max(lo.max(0.0));
                end = end.min(hi);
            }
        }
        if !(end.is_finite() && end > start) {
            return Ok(RenderOutcome::Nothing);
        }
        // Source window: take only the stretch this round actually reads. `required` counts only
        // what is newly allocated: output planes + workspace + windows **not in the document
        // cache** (the old whole-source copy blew the 4 GiB budget with 52 instances x 112 MiB).
        let mut input = HashMap::new();
        let mut source_bytes = 0_usize;
        for id in timeline
            .clips
            .iter()
            .filter_map(|clip| clip.source_path().as_ref())
            .collect::<BTreeSet<_>>()
        {
            let pcm = self
                .sources
                .get(id)
                .ok_or_else(|| format!("{}: {id}", crate::editor::errors::HOST_PCM_UNAVAILABLE))?;
            let Some(want) = source_frame_window(timeline, id, pcm, (start, end)) else {
                continue;
            };
            let identity = SourceIdentity {
                version: pcm.version,
                stamp: source_content_stamp(pcm),
            };
            let (source, bytes) = match cache {
                Some(cache) => {
                    let view = cache.view(id, pcm, want)?;
                    let source = MixdownPcm {
                        sample_rate: view.sample_rate,
                        channels: view.channels,
                        total_frames: view.total_frames,
                        origin_frame: view.origin_frame,
                        samples: Arc::clone(&view.samples),
                        identity,
                    };
                    (source, 0)
                }
                None => {
                    let (samples, bytes) = interleave_window(pcm, &want)?;
                    let source = MixdownPcm {
                        sample_rate: pcm.sample_rate,
                        channels: pcm.planes.len() as u16,
                        total_frames: pcm.planes.first().map_or(0, Vec::len),
                        origin_frame: want.start,
                        samples: Arc::new(samples),
                        identity,
                    };
                    (source, bytes)
                }
            };
            source_bytes = source_bytes
                .checked_add(bytes)
                .ok_or("host interleaved PCM size overflow")?;
            input.insert(id.clone(), source);
        }
        let sample_rate = Self::native_sample_rate(project_rate);
        let frames = ((end - start) * sample_rate as f64).round();
        if !frames.is_finite() || frames < 0. || frames >= usize::MAX as f64 / 8. {
            return Err("snapshot size overflow".to_owned());
        }
        let frames = frames as usize;
        let frame_counts = [frames];
        let outputs = frame_counts
            .iter()
            .try_fold(0_usize, |total, frames| total.checked_add(frames * 8))
            .ok_or("snapshot size overflow")?;
        let working = frame_counts
            .iter()
            .copied()
            .max()
            .unwrap_or(0)
            .checked_mul(8)
            .and_then(|bytes| {
                bytes.checked_mul(
                    if self.clip_parameters.is_empty() || timeline.clips.len() == 1 {
                        1
                    } else {
                        2
                    },
                )
            })
            .ok_or("render working size overflow")?;
        let required = source_bytes
            .checked_add(outputs)
            .and_then(|bytes| bytes.checked_add(working))
            .ok_or("render memory size overflow")?;
        let budget = hifishifter_plugin_core::budget::global_budget();
        let mut batch = budget.reserve(required).ok_or_else(|| {
            format!(
                "render PCM budget exceeded: required={required} used={} limit={}",
                budget.used(),
                budget.limit()
            )
        })?;
        let _source_working = batch
            .split_off(source_bytes)
            .ok_or("invalid render budget partition")?;
        let _working = batch
            .split_off(working)
            .ok_or("invalid render budget partition")?;
        let reservation = batch
            .split_off(frames * 8)
            .ok_or("invalid render budget partition")?;
        let samples = self.mix_interleaved(MixRequest {
            timeline,
            sources: &input,
            start_sec: start,
            end_sec: end,
            sample_rate,
            cancel: &cancel,
            progress: progress.clone(),
            apply_pitch_edit: true,
        })?;
        debug_assert_eq!(samples.len(), frames * 2);
        let mut snapshot = PlaybackSnapshot {
            sample_rate,
            origin_sample: (start * sample_rate as f64).round() as i64,
            left: samples.iter().step_by(2).copied().collect(),
            right: samples.iter().skip(1).step_by(2).copied().collect(),
            covered: snapshot_covered(timeline, &self.sources, start, end, sample_rate),
            _reservation: Some(reservation),
        };
        snapshot
            .compact_mono()
            .map_err(|error| format!("invalid prepared snapshot: {error:?}"))?;
        let snapshot = Arc::new(snapshot);
        Ok(RenderOutcome::Snapshots(vec![
            Arc::clone(&snapshot),
            snapshot,
        ]))
    }

    pub fn estimate_bytes(&self, span_sec: f64) -> usize {
        if !(span_sec.is_finite() && span_sec > 0.0) {
            return 0;
        }
        let rate = f64::from(Self::native_sample_rate(self.project_rate()));
        let per_sec = rate * 8.0 + rate * 8.0;
        let bytes = per_sec * span_sec;
        if !bytes.is_finite() || bytes >= usize::MAX as f64 {
            return usize::MAX;
        }
        bytes as usize
    }

    fn interleaved_sources(
        &self,
        timeline: &TimelineState,
        window: (f64, f64),
    ) -> Result<HashMap<String, MixdownPcm>, String> {
        let mut sources = HashMap::new();
        for id in timeline
            .clips
            .iter()
            .filter_map(|clip| clip.source_path().as_ref())
            .filter(|id| self.sources.contains_key(*id))
            .collect::<BTreeSet<_>>()
        {
            let pcm = self
                .sources
                .get(id)
                .ok_or_else(|| format!("{}: {id}", crate::editor::errors::HOST_PCM_UNAVAILABLE))?;
            let Some(want) = source_frame_window(timeline, id, pcm, window) else {
                continue;
            };
            let (samples, _bytes) = interleave_window(pcm, &want)?;
            sources.insert(
                id.clone(),
                MixdownPcm {
                    sample_rate: pcm.sample_rate,
                    channels: pcm.planes.len() as u16,
                    total_frames: pcm.planes.first().map_or(0, Vec::len),
                    origin_frame: want.start,
                    samples: Arc::new(samples),
                    identity: SourceIdentity {
                        version: pcm.version,
                        stamp: source_content_stamp(pcm),
                    },
                },
            );
        }
        Ok(sources)
    }

    /// Mixes a project range into **interleaved stereo** samples. Playback and export must share
    /// this one: per-clip rendering with source-domain parameters, accumulated by host position, is
    /// the only correct algorithm for overlapping clips, and a second copy would drift. The stretch
    /// algorithm is read from the kernel resolver (a **user setting** received through
    /// `update_project_stretch_overrides`), never hard-coded.
    fn mix_interleaved(&self, request: MixRequest<'_>) -> Result<Vec<f32>, String> {
        let MixRequest {
            timeline,
            sources,
            start_sec: start,
            end_sec: end,
            sample_rate,
            cancel,
            progress,
            apply_pitch_edit,
        } = request;
        let frames = ((end - start) * sample_rate as f64).round() as usize;
        let run = |view: &TimelineState, lo: f64, hi: f64| {
            let options = MixdownOptions {
                sample_rate,
                start_sec: lo,
                end_sec: Some(hi),
                stretch: hifishifter_kernel::time_stretch::resolved_external_stretch_algorithm(),
                apply_pitch_edit,
                output: hifishifter_kernel::encode::OutputSpec::wav_32f(),
                cancel_flag: Some(cancel.clone()),
                progress: progress.clone(),
                cache_stats: None,
                gain_scope: self.gain_scope,
            };
            render_mixdown_with_pcm(view, options, sources)
        };
        // Accumulates one clip's **local** render into the window buffer by project position. The
        // offset is `i64`: a clip may start **before the window start**, and `as usize` would
        // saturate the negative offset to 0 and shift the content right; skip the clip's first
        // `-delta` frames instead.
        let place = |mixed: &mut [f32], part: Vec<f32>, clip_start: f64| {
            let offset_frames = ((clip_start - start) * sample_rate as f64).round() as i64;
            let skip_frames = offset_frames.min(0).unsigned_abs() as usize;
            let dest = offset_frames.max(0) as usize * 2;
            let skip_samples = (skip_frames * 2).min(part.len());
            for (sum, value) in mixed
                .iter_mut()
                .skip(dest)
                .zip(part.into_iter().skip(skip_samples))
            {
                *sum += value;
            }
        };
        // The project arrays serve only the GUI; each region runs the kernel with its own source
        // parameters and accumulates by host position. All tracks keep the global solo/parents,
        // so splitting regions cannot drop another track's solo.
        let (channels, samples) = if self.clip_parameters.is_empty() {
            let (_, channels, _, samples) = run(timeline, start, end)?;
            (channels, samples)
        } else if timeline.clips.len() == 1 {
            // Single region: keep the kernel result directly, skipping the full-length mixed copy.
            // Parameters still project from the local zero; tracks keep the global solo/parents.
            let clip = &timeline.clips[0];
            let mut view = timeline.clone();
            let local_params_present = self.clip_parameters.contains_key(&clip.id);
            let (lo, hi) = if let Some(params) = self.clip_parameters.get(&clip.id) {
                let root = view
                    .resolve_root_track_id(&clip.track_id)
                    .ok_or("unknown source parameter root")?;
                view.params_by_root_track.insert(root, params.clone());
                view.clips[0].start_sec = 0.;
                view.project_sec = clip.length_sec;
                (0., clip.length_sec)
            } else {
                (start, end)
            };
            let (_, channels, _, samples) = run(&view, lo, hi)?;
            // Place by window position: this branch renders `[0, clip.length]` (local zero) while
            // the caller wants `[start, end]`; unplaced, the clip lands at the window start.
            if local_params_present {
                let mut mixed = vec![0_f32; frames * 2];
                place(&mut mixed, samples, clip.start_sec);
                (channels, mixed)
            } else {
                let mut samples = samples;
                // Keeps the old accumulation's signed-zero bit pattern (archived PCM identity).
                for sample in &mut samples {
                    *sample += 0_f32;
                }
                (channels, samples)
            }
        } else {
            let mut mixed = vec![0_f32; frames * 2];
            for clip in &timeline.clips {
                if cancel.load(Ordering::Acquire) {
                    return Err("host preparation cancelled".into());
                }
                // A zero-length clip is not an error: the host allows it; it adds silence and
                // must not fail the whole timeline.
                if clip.length_sec <= 0.0 {
                    continue;
                }
                let mut view = timeline.clone();
                view.clips = vec![clip.clone()];
                let local = self.clip_parameters.get(&clip.id);
                let (lo, hi) = if let Some(params) = local {
                    let root = view
                        .resolve_root_track_id(&clip.track_id)
                        .ok_or("unknown source parameter root")?;
                    view.params_by_root_track.insert(root, params.clone());
                    view.clips[0].start_sec = 0.;
                    view.project_sec = clip.length_sec;
                    (0., clip.length_sec)
                } else {
                    (start, end)
                };
                let part_frames = ((hi - lo) * sample_rate as f64).round() as usize;
                let (_, channels, _, mut part) = run(&view, lo, hi)?;
                if channels != 2 {
                    return Err("invalid region parameter output".into());
                }
                // When the source tail is clamped the kernel returns only the readable part; the
                // tail is silence by ARA's definition: pad instead of failing the timeline.
                if part.len() < part_frames * 2 {
                    part.resize(part_frames * 2, 0.0);
                }
                part.truncate(part_frames * 2);
                // Placement and offset share one implementation (see `place`): a negative offset
                // skips the first `-delta` frames rather than saturating to 0.
                if local.is_some() {
                    place(&mut mixed, part, clip.start_sec);
                } else {
                    for (sum, value) in mixed.iter_mut().zip(part) {
                        *sum += value;
                    }
                }
            }
            (2, mixed)
        };
        // The range may exceed the readable source: the rest is silence.
        let mut samples = samples;
        if samples.len() < frames * 2 {
            samples.resize(frames * 2, 0.0);
        }
        samples.truncate(frames * 2);
        if channels != 2 || samples.iter().any(|v| !v.is_finite()) {
            return Err("invalid kernel output".into());
        }
        Ok(samples)
    }

    /// Renders a project range and **encodes it to a file**. Feasible in the plugin because ARA
    /// has **no role restriction** on audio reads (`ARAInterface.h:1784-1789`), the authorized PCM
    /// is in `self.sources`, and the encoder is in the kernel (`encode::create_encoder`).
    pub fn export_range_to_file(
        &self,
        request: ExportRequest<'_>,
    ) -> Result<hifishifter_kernel::encode::EncodeSummary, String> {
        let ExportRequest {
            start_sec,
            end_sec,
            output_path,
            spec,
            sample_rate,
            cancel,
            progress,
            apply_pitch_edit,
        } = request;
        let Some(timeline) = &self.timeline else {
            return Err("export requires a mapped host timeline".into());
        };
        if !(start_sec.is_finite() && end_sec.is_finite()) || end_sec <= start_sec {
            return Err("invalid export range".into());
        }
        if !matches!(sample_rate, 44_100 | 48_000) {
            return Err("unsupported export sample rate".into());
        }
        let sources = self.interleaved_sources(timeline, (start_sec, end_sec))?;
        let samples = self.mix_interleaved(MixRequest {
            timeline,
            sources: &sources,
            start_sec,
            end_sec,
            sample_rate,
            cancel: &cancel,
            progress,
            apply_pitch_edit,
        })?;
        let mut encoder = hifishifter_kernel::encode::create_encoder(
            output_path,
            spec,
            2,
            sample_rate,
            Some(cancel),
        )
        .map_err(|error| error.to_string())?;
        // Push in chunks: the encoder checks the cancel flag per chunk; no full-length copy.
        for chunk in samples.chunks(8192) {
            encoder.push(chunk).map_err(|error| error.to_string())?;
        }
        encoder.finish().map_err(|error| error.to_string())
    }

    /// Render one bounded window to interleaved stereo samples on a worker
    /// thread (plug-in MCP preview / export). Unlike [`Self::render_with_progress`]
    /// this never returns a PlaybackSnapshot; it is the same mixdown math as
    /// `export_range_to_file` without the encoder.
    pub(crate) fn render_window_interleaved(
        &self,
        start_sec: f64,
        end_sec: f64,
        sample_rate: u32,
        apply_pitch_edit: bool,
        cancel: Arc<AtomicBool>,
    ) -> Result<(u16, Vec<f32>), String> {
        let Some(timeline) = &self.timeline else {
            return Err("render requires a mapped host timeline".into());
        };
        let sources = self.interleaved_sources(timeline, (start_sec, end_sec))?;
        let samples = self.mix_interleaved(MixRequest {
            timeline,
            sources: &sources,
            start_sec,
            end_sec,
            sample_rate,
            cancel: &cancel,
            progress: None,
            apply_pitch_edit,
        })?;
        Ok((2, samples))
    }
}

#[cfg(test)]
mod tests;
