//! Silence detection: finds silent sections in a Clip's active Take consumption window.
//!
//! Design notes: docs/backend/hifishifter-kernel/silence_detect.md

use crate::error_code::ErrorCode;
use std::collections::HashSet;
use std::path::Path;

/// Silence detection options (one-to-one with `models::SilenceDetectOptionsPayload`).
#[derive(Debug, Clone)]
pub struct SilenceDetectOptions {
    /// true = judge by the per-frame peak absolute value; false = by RMS (recommended).
    pub use_peak: bool,
    /// true = use the same note-block source as GAME / parameter blocks; no audio decode.
    pub use_note_blocks: bool,
    /// Threshold in dBFS (-96..-6).
    pub threshold_db: f64,
    /// Adaptive threshold: ignores `threshold_db`; noise floor + 6 dB from the level distribution.
    pub adaptive: bool,
    /// Minimum silence length (ms): shorter quiet sections are not cut.
    pub min_silence_ms: f64,
    /// Minimum sound length (ms): sound shorter than this between silences is noise and merges
    /// into the silence (0 = off).
    pub min_sound_ms: f64,
    /// Padding (ms): kept on the silence side of each cut.
    pub padding_ms: f64,
}

impl Default for SilenceDetectOptions {
    fn default() -> Self {
        Self {
            use_peak: false,
            use_note_blocks: false,
            threshold_db: -50.0,
            adaptive: false,
            min_silence_ms: 120.0,
            min_sound_ms: 0.0,
            padding_ms: 10.0,
        }
    }
}

const HOP_SEC: f64 = 0.005;
const WINDOW_SEC: f64 = 0.02;
const REFINE_WINDOW_SEC: f64 = 0.025;
const REFINE_STEP_SEC: f64 = 0.00025;

/// Maximum hops per analysis (5 ms hop is about 5.5 h). Defensive cap: an absurd
/// `clip_length_sec` from corrupt project data would otherwise abort on allocation failure.
const MAX_ANALYSIS_HOPS: usize = 4_000_000;

/// Analyses silence in one Take's consumption window.
///
/// Returns silent intervals anchored in **absolute timeline seconds** (ascending, merged,
/// padding applied). `source_start_sec` / `source_end_sec` are the Take's raw window fields
/// (may be negative or past the media length, as in the engine); `playback_rate` = clip_rate x
/// take_rate.
pub fn analyze_take_silence(
    source_path: &str,
    source_start_sec: f64,
    source_end_sec: f64,
    playback_rate: f64,
    reversed: bool,
    loop_enabled: bool,
    clip_start_sec: f64,
    clip_length_sec: f64,
    options: &SilenceDetectOptions,
) -> Result<Vec<(f64, f64)>, String> {
    if !clip_length_sec.is_finite() || clip_length_sec <= 1e-6 {
        return Ok(Vec::new());
    }
    let rate = if playback_rate.is_finite() && playback_rate > 1e-6 {
        playback_rate
    } else {
        1.0
    };

    let (sample_rate, channels, pcm) =
        crate::audio_utils::decode_audio_f32_interleaved(Path::new(source_path))?;
    let channels = channels.max(1) as usize;
    let frames = pcm.len() / channels;
    if frames == 0 || sample_rate == 0 {
        return Ok(Vec::new());
    }
    let media_dur_sec = frames as f64 / sample_rate as f64;
    let sr = sample_rate as f64;

    let ss = if source_start_sec.is_finite() {
        source_start_sec
    } else {
        0.0
    };
    let se = if source_end_sec.is_finite() {
        source_end_sec
    } else {
        media_dur_sec
    };

    // -- timeline-local seconds to source frame index (None = silent at that position) --
    // Same fetch semantics as sample_clip_pcm (Loop wraps the whole file / non-loop out of
    // range is silent / directional leading silence).
    let (win_start, win_end, leading) = if loop_enabled {
        (ss, se, 0.0f64)
    } else if reversed {
        let se_c = se.min(media_dur_sec).max(0.0);
        let ss_c = ss.max(0.0);
        let leading = ((se - media_dur_sec).max(0.0)) / rate;
        (ss_c, se_c, leading)
    } else {
        let ss_c = ss.max(0.0);
        let se_c = se.min(media_dur_sec).max(ss_c);
        let leading = (-ss).max(0.0) / rate;
        (ss_c, se_c, leading)
    };
    let range_sec = if loop_enabled {
        media_dur_sec
    } else {
        (win_end - win_start).max(0.0)
    };

    let sample_at = move |local_sec: f64| -> Option<f32> {
        if local_sec < 0.0 || local_sec > clip_length_sec {
            return None;
        }
        let consumed = (local_sec - leading) * rate;
        // Loop semantics match the engine / mixdown (frame domain):
        //   forward  idx(f) = floor_mod(round(ss*sr) + f, D_frames)
        //   backward idx(f) = floor_mod(round(se*sr) - 1 - f, D_frames)
        // The backward anchor is also clamped to the media length (as in the engine).
        let frame_f = if loop_enabled {
            let consumed_frames = consumed * sr;
            if reversed {
                let anchor = (se.min(media_dur_sec) * sr).round() - 1.0;
                (anchor - consumed_frames).rem_euclid(frames as f64)
            } else {
                (ss * sr + consumed_frames).rem_euclid(frames as f64)
            }
        } else {
            if consumed < 0.0 {
                return None;
            }
            if consumed >= range_sec {
                return None;
            }
            let src_sec = if reversed {
                win_end - consumed
            } else {
                win_start + consumed
            };
            src_sec * sr
        };
        if !(frame_f >= 0.0) {
            return None;
        }
        let frame = frame_f.floor().clamp(0.0, (frames - 1) as f64) as usize;
        let base = frame * channels;
        // Peak-select downmix: take the largest absolute sample across channels. A channel
        // average would cancel out-of-phase stereo (L=-R) to "silence", unlike export / monitoring.
        let mut best = pcm[base];
        let mut best_abs = best.abs();
        for ch in 1..channels {
            let v = pcm[base + ch];
            let a = v.abs();
            if a > best_abs {
                best_abs = a;
                best = v;
            }
        }
        Some(best)
    };

    // -- per-hop level (RMS / Peak) --
    let total_hops = ((clip_length_sec / HOP_SEC).ceil() as usize).max(1);
    if total_hops > MAX_ANALYSIS_HOPS {
        return Err(format!(
            "clip too long for silence analysis ({clip_length_sec:.0}s)"
        ));
    }
    let refine_step = REFINE_STEP_SEC;
    let mut levels_db: Vec<f64> = Vec::with_capacity(total_hops);
    for hop in 0..total_hops {
        let center = (hop as f64 + 0.5) * HOP_SEC;
        let win_start_t = (center - WINDOW_SEC / 2.0).max(0.0);
        let win_end_t = (center + WINDOW_SEC / 2.0).min(clip_length_sec);
        let mut sum_sq = 0.0f64;
        let mut peak = 0.0f64;
        let mut n = 0usize;
        let mut t = win_start_t;
        while t <= win_end_t {
            if let Some(v) = sample_at(t) {
                let a = v.abs() as f64;
                sum_sq += a * a;
                peak = peak.max(a);
                n += 1;
            }
            t += refine_step;
        }
        if n == 0 {
            // Hop entirely outside the consumption domain (out of range / leading silence): -inf.
            levels_db.push(f64::NEG_INFINITY);
            continue;
        }
        let level = if options.use_peak {
            peak
        } else {
            (sum_sq / n as f64).sqrt()
        };
        levels_db.push(20.0 * level.max(1e-10).log10());
    }

    // -- threshold (fixed / adaptive noise floor) --
    let threshold_db = if options.adaptive {
        let mut finite: Vec<f64> = levels_db
            .iter()
            .copied()
            .filter(|v| v.is_finite())
            .collect();
        if finite.is_empty() {
            // No content at all: all silent; the segmentation below emits the whole interval.
            f64::NEG_INFINITY
        } else {
            finite.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let idx = ((finite.len() as f64) * 0.10).ceil() as usize;
            let floor_db = finite[idx.saturating_sub(1).min(finite.len() - 1)];
            (floor_db + 6.0).clamp(-96.0, -6.0)
        }
    } else {
        options.threshold_db.clamp(-96.0, -6.0)
    };

    // -- segmentation: hop silence marks to runs (min-sound merge), then min-silence filter --
    let silent_flags: Vec<bool> = levels_db
        .iter()
        .map(|v| !v.is_finite() || *v < threshold_db)
        .collect();

    let runs = |flags: &[bool]| -> Vec<(usize, usize)> {
        let mut out: Vec<(usize, usize)> = Vec::new();
        let mut start: Option<usize> = None;
        for (i, s) in flags.iter().enumerate() {
            match (start, s) {
                (None, true) => start = Some(i),
                (Some(_), false) => {
                    out.push((start.take().unwrap(), i));
                }
                _ => {}
            }
        }
        if let Some(s) = start {
            out.push((s, flags.len()));
        }
        out
    };

    let mut silent_runs = runs(&silent_flags);
    // Minimum sound length: sound shorter than the threshold between silences merges (0 = off).
    if options.min_sound_ms > 0.0 && silent_runs.len() >= 2 {
        let min_sound_hops = (options.min_sound_ms / 1000.0 / HOP_SEC).ceil() as usize;
        let mut merged_flags = silent_flags.clone();
        for w in silent_runs.windows(2) {
            let gap_start = w[0].1;
            let gap_end = w[1].0;
            if gap_end - gap_start < min_sound_hops && gap_end > gap_start {
                for f in merged_flags.iter_mut().take(gap_end).skip(gap_start) {
                    *f = true;
                }
            }
        }
        silent_runs = runs(&merged_flags);
    }
    // Minimum silence length: shorter quiet sections are not cut.
    let min_silence_hops = (options.min_silence_ms / 1000.0 / HOP_SEC).ceil() as usize;
    silent_runs.retain(|(s, e)| e - s >= min_silence_hops.max(1));

    if silent_runs.is_empty() {
        return Ok(Vec::new());
    }

    // -- hop runs to second intervals, boundary refinement, padding inset --
    let thr_lin = 10f64.powf(threshold_db / 20.0);
    let mut regions: Vec<(f64, f64)> = Vec::with_capacity(silent_runs.len());
    for (hs, he) in silent_runs {
        let mut start_t = hs as f64 * HOP_SEC;
        let mut end_t = (he as f64 * HOP_SEC).min(clip_length_sec);

        // Refine the start: last threshold crossing within +-window; the interval starts after it.
        let scan_start = (start_t - REFINE_WINDOW_SEC).max(0.0);
        let scan_end = (start_t + REFINE_WINDOW_SEC).min(clip_length_sec);
        let mut last_sound: Option<f64> = None;
        let mut t = scan_start;
        while t <= scan_end {
            if let Some(v) = sample_at(t) {
                if (v.abs() as f64) > thr_lin {
                    last_sound = Some(t);
                }
            }
            t += refine_step;
        }
        if let Some(p) = last_sound {
            start_t = (p + refine_step).min(clip_length_sec);
        }

        // Refine the end: next threshold crossing within +-window; the interval ends before it.
        let scan_start = (end_t - REFINE_WINDOW_SEC).max(0.0);
        let scan_end = (end_t + REFINE_WINDOW_SEC).min(clip_length_sec);
        let mut next_sound: Option<f64> = None;
        let mut t = scan_end;
        while t >= scan_start {
            if let Some(v) = sample_at(t) {
                if (v.abs() as f64) > thr_lin {
                    next_sound = Some(t);
                }
            }
            t -= refine_step;
        }
        if let Some(p) = next_sound {
            end_t = p.max(0.0);
        }

        // Padding inset (the margin stays on the silence side).
        let pad = (options.padding_ms / 1000.0).max(0.0);
        start_t += pad;
        end_t -= pad;
        if end_t - start_t <= 1e-4 {
            continue;
        }
        regions.push(((clip_start_sec + start_t).max(0.0), clip_start_sec + end_t));
    }

    // Merge neighbours (overlap or near-touching runs after refinement / padding).
    regions.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(regions.len());
    for (s, e) in regions {
        match merged.last_mut() {
            Some(last) if s <= last.1 + 1e-4 => last.1 = last.1.max(e),
            _ => merged.push((s, e)),
        }
    }
    Ok(merged)
}

/// Note-block mode: silence = Clip visible range minus the projected sound blocks.
///
/// Only consumes the Take's existing syllable_analysis / game_block_baseline / midi_note_data;
/// when missing it returns an actionable error, never treating the whole range as silent and
/// never triggering GAME inference here.
pub fn analyze_note_block_silence(
    clip: &crate::state::Clip,
    take: &crate::state::ClipTake,
    options: &SilenceDetectOptions,
) -> Result<Vec<(f64, f64)>, String> {
    if crate::note_blocks::source_note_spans(take).is_none() {
        return Err(ErrorCode::NoteBlocksNotReady.code().to_string());
    }
    let clip_start = clip.start_sec.max(0.0);
    let clip_end = clip_start + clip.length_sec.max(0.0);
    if clip_end - clip_start <= 1e-6 {
        return Ok(Vec::new());
    }
    let mut sound: Vec<(f64, f64)> =
        crate::note_blocks::projected_note_spans(clip, take, HOP_SEC * 1000.0)
            .into_iter()
            .map(|(start, end)| (start.max(clip_start), end.min(clip_end)))
            .filter(|(start, end)| end > start)
            .collect();
    sound.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut merged_sound: Vec<(f64, f64)> = Vec::new();
    for (start, end) in sound {
        match merged_sound.last_mut() {
            Some(last) if start <= last.1 + 1e-4 => last.1 = last.1.max(end),
            _ => merged_sound.push((start, end)),
        }
    }
    let min_sound = (options.min_sound_ms / 1000.0).max(0.0);
    if min_sound > 0.0 {
        merged_sound.retain(|(start, end)| end - start >= min_sound);
    }
    let mut silence = Vec::new();
    let mut cursor = clip_start;
    for (start, end) in merged_sound {
        if start > cursor + 1e-4 {
            silence.push((cursor, start));
        }
        cursor = cursor.max(end);
    }
    if cursor < clip_end - 1e-4 {
        silence.push((cursor, clip_end));
    }
    let min_silence = (options.min_silence_ms / 1000.0).max(0.0);
    let pad = (options.padding_ms / 1000.0).max(0.0);
    Ok(silence
        .into_iter()
        .filter_map(|(start, end)| {
            let start = start + pad;
            let end = end - pad;
            (end - start > 1e-4 && end - start >= min_silence).then_some((start, end))
        })
        .collect())
}

/// 检测选项载荷 → 分析选项。
fn detect_options_from_payload(
    p: &crate::models::SilenceDetectOptionsPayload,
) -> SilenceDetectOptions {
    SilenceDetectOptions {
        use_peak: p.method == "peak",
        use_note_blocks: p.method == "note_blocks",
        threshold_db: p.threshold_db,
        adaptive: p.adaptive,
        min_silence_ms: p.min_silence_ms.max(0.0),
        min_sound_ms: p.min_sound_ms.max(0.0),
        padding_ms: p.padding_ms.max(0.0),
    }
}

struct ClipMeta {
    clip_id: String,
    clip: crate::state::Clip,
    clip_start_sec: f64,
    clip_length_sec: f64,
    takes: Vec<(String, f64, f64, f64, bool, bool)>,
    note_takes: Vec<crate::state::ClipTake>,
}

fn snapshot_clips(
    tl: &crate::state::TimelineState,
    clip_ids: &[String],
    all_takes: bool,
) -> Vec<ClipMeta> {
    let mut metas = Vec::with_capacity(clip_ids.len());
    for clip_id in clip_ids {
        let Some(clip) = tl.clips.iter().find(|c| c.id == *clip_id) else {
            continue;
        };
        let clip_rate = if clip.clip_playback_rate.is_finite() && clip.clip_playback_rate > 1e-6 {
            clip.clip_playback_rate as f64
        } else {
            1.0
        };
        let note_takes: Vec<crate::state::ClipTake> = if all_takes {
            clip.takes.clone()
        } else {
            vec![clip.active_take().clone()]
        };
        let takes: Vec<&crate::state::ClipTake> = if all_takes {
            clip.takes.iter().collect()
        } else {
            vec![clip.active_take()]
        };
        let mut take_rows = Vec::new();
        for take in takes {
            let Some(path) = take.source_path.as_deref() else {
                continue;
            };
            if path.trim().is_empty() {
                continue;
            }
            let take_rate = if take.playback_rate.is_finite() && take.playback_rate > 1e-6 {
                take.playback_rate as f64
            } else {
                1.0
            };
            take_rows.push((
                path.to_string(),
                take.source_start_sec,
                take.source_end_sec,
                clip_rate * take_rate,
                take.reversed,
                take.loop_enabled,
            ));
        }
        metas.push(ClipMeta {
            clip_id: clip.id.clone(),
            clip: clip.clone(),
            clip_start_sec: clip.start_sec,
            clip_length_sec: clip.length_sec,
            takes: take_rows,
            note_takes,
        });
    }
    metas
}

/// 合并两个升序区间列表（并集，交叠/贴合区间合并）。
fn merge_region_lists(a: Vec<(f64, f64)>, b: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    let mut all: Vec<(f64, f64)> = a.into_iter().chain(b).collect();
    all.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(all.len());
    for (s, e) in all {
        match merged.last_mut() {
            Some(last) if s <= last.1 + 1e-4 => last.1 = last.1.max(e),
            _ => merged.push((s, e)),
        }
    }
    merged
}

/// 对给定时间线快照做静音分析（不持锁、不修改状态）。MCP 草稿与 GUI 共用此实现。
pub fn analyze_clips_for_timeline(
    timeline: &crate::state::TimelineState,
    clip_ids: &[String],
    options: &crate::models::SilenceDetectOptionsPayload,
) -> Vec<crate::models::ClipSilenceReportPayload> {
    let opts = detect_options_from_payload(options);
    let metas = snapshot_clips(timeline, clip_ids, options.sync_all_takes);
    let mut reports = Vec::with_capacity(clip_ids.len());
    let mut reported = HashSet::new();
    for meta in &metas {
        reported.insert(meta.clip_id.clone());
        if meta.takes.is_empty() {
            reports.push(crate::models::ClipSilenceReportPayload {
                clip_id: meta.clip_id.clone(),
                ok: false,
                message: Some("no_audio_source".to_string()),
                fully_silent: false,
                total_silent_sec: 0.0,
                regions: Vec::new(),
            });
            continue;
        }
        let mut union: Vec<(f64, f64)> = Vec::new();
        let mut error: Option<String> = None;
        if opts.use_note_blocks {
            if meta.note_takes.is_empty() {
                error = Some("note_blocks_empty".to_string());
            } else {
                for take in &meta.note_takes {
                    match analyze_note_block_silence(&meta.clip, take, &opts) {
                        Ok(regions) => union = merge_region_lists(union, regions),
                        Err(msg) => {
                            error = Some(msg);
                            break;
                        }
                    }
                }
            }
        } else {
            for (path, ss, se, rate, reversed, loop_enabled) in &meta.takes {
                match analyze_take_silence(
                    path,
                    *ss,
                    *se,
                    *rate,
                    *reversed,
                    *loop_enabled,
                    meta.clip_start_sec,
                    meta.clip_length_sec,
                    &opts,
                ) {
                    Ok(regions) => union = merge_region_lists(union, regions),
                    Err(msg) => {
                        error = Some(msg);
                        break;
                    }
                }
            }
        }
        if let Some(msg) = error {
            reports.push(crate::models::ClipSilenceReportPayload {
                clip_id: meta.clip_id.clone(),
                ok: false,
                message: Some(msg),
                fully_silent: false,
                total_silent_sec: 0.0,
                regions: Vec::new(),
            });
            continue;
        }
        let total = union.iter().map(|(s, e)| (e - s).max(0.0)).sum();
        let pad = (opts.padding_ms / 1000.0).max(0.0);
        reports.push(crate::models::ClipSilenceReportPayload {
            clip_id: meta.clip_id.clone(),
            ok: true,
            message: None,
            fully_silent: union
                .first()
                .is_some_and(|(s, _)| *s <= meta.clip_start_sec + pad + 1e-4)
                && union.last().is_some_and(|(_, e)| {
                    *e >= meta.clip_start_sec + meta.clip_length_sec - pad - 1e-4
                }),
            total_silent_sec: total,
            regions: union
                .into_iter()
                .map(|(s, e)| crate::models::SilenceRegionPayload {
                    start_sec: s,
                    end_sec: e,
                })
                .collect(),
        });
    }
    for clip_id in clip_ids {
        if reported.insert(clip_id.clone()) {
            reports.push(crate::models::ClipSilenceReportPayload {
                clip_id: clip_id.clone(),
                ok: false,
                message: Some("source_missing".to_string()),
                fully_silent: false,
                total_silent_sec: 0.0,
                regions: Vec::new(),
            });
        }
    }
    reports
}

#[cfg(test)]
mod tests;
