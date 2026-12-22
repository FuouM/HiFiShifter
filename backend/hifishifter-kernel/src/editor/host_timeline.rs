//! Admission checks for external timelines, shared by ARA and the bridge: reject the whole
//! timeline or degrade per item, depending on the policy.
//!
//! Design notes: docs/backend/hifishifter-kernel/editor/host_timeline.md

use super::host_pcm::PcmView;
use crate::state::TimelineState;
use std::collections::HashSet;

/// Admission policy: same rules, different handling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    /// Any invalid item rejects the whole timeline (existing standalone-app ARA import rule).
    Strict,
    /// Per-item degradation: invalid sources/clips are skipped, unknown track references go to
    /// the fallback track, and the reasons are reported.
    Degrade,
}

/// One rejected or rewritten entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rejection {
    pub id: String,
    pub reason: String,
}

/// Admission result; always empty under [`Admission::Strict`] (a problem already rejected all).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SanitizeReport {
    /// Rejected sources (`persistent_id`).
    pub dropped_sources: Vec<Rejection>,
    /// Skipped clips (`Clip.id`).
    pub dropped_clips: Vec<Rejection>,
    /// Clips whose track reference was missing and were attached to the fallback track.
    pub remapped_clips: Vec<Rejection>,
}

impl SanitizeReport {
    /// No degradation happened.
    pub fn is_clean(&self) -> bool {
        self.dropped_sources.is_empty()
            && self.dropped_clips.is_empty()
            && self.remapped_clips.is_empty()
    }

    /// One-line human-readable summary for logs and "what was skipped" UI hints.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        for (label, items) in [
            ("sources", &self.dropped_sources),
            ("clips", &self.dropped_clips),
            ("remapped", &self.remapped_clips),
        ] {
            if items.is_empty() {
                continue;
            }
            let detail = items
                .iter()
                .map(|item| format!("{} ({})", item.id, item.reason))
                .collect::<Vec<_>>()
                .join(", ");
            parts.push(format!("{} {}: {detail}", items.len(), label));
        }
        parts.join("; ")
    }
}

/// Admission checks for an external timeline; rewrites `timeline` and `sources` in place and
/// returns the degradation report. `byte_limit` is the cumulative PCM byte cap (same criterion
/// as `materialize`; see the design notes for in-place rewriting).
pub fn sanitize_host_timeline(
    timeline: &mut TimelineState,
    sources: &mut Vec<PcmView<'_>>,
    byte_limit: usize,
    admission: Admission,
) -> Result<SanitizeReport, String> {
    // Same top-level criterion as `materialize`: failing here means the timeline itself is
    // untrusted, so both policies reject the whole timeline.
    if !timeline.bpm.is_finite()
        || timeline.bpm <= 0.0
        || !timeline.project_sec.is_finite()
        || timeline.project_sec < 0.0
    {
        return Err("invalid host timeline".into());
    }
    let mut report = SanitizeReport::default();
    // -- Sources: rate / channels / finiteness / uniqueness / size --
    let mut accepted = Vec::with_capacity(sources.len());
    let mut seen: HashSet<String> = HashSet::new();
    let mut bytes = 0_usize;
    for pcm in std::mem::take(sources) {
        let frames = pcm.planes.first().map(Vec::len).unwrap_or(0);
        // Size overflow is arithmetically impossible; neither policy may accept it.
        let size = frames
            .checked_mul(pcm.planes.len())
            .and_then(|n| n.checked_mul(4))
            .ok_or("host PCM size overflow")?;
        let total = bytes.checked_add(size).ok_or("host PCM size overflow")?;
        let reason = if pcm.persistent_id.is_empty() {
            Some("empty persistent_id")
        } else if !(8000..=384_000).contains(&pcm.sample_rate) {
            Some("sample rate outside 8000..=384000")
        } else if !(1..=2).contains(&pcm.planes.len()) {
            Some("channel count is not 1 or 2")
        } else if frames == 0 {
            Some("no frames")
        } else if pcm
            .planes
            .iter()
            .any(|plane| plane.len() != frames || plane.iter().any(|n| !n.is_finite()))
        {
            Some("planes are ragged or contain NaN/Inf")
        } else if seen.contains(pcm.persistent_id) {
            Some("duplicate persistent_id")
        } else if total > byte_limit {
            Some("exceeds the PCM byte budget")
        } else {
            None
        };
        match reason {
            None => {
                seen.insert(pcm.persistent_id.to_owned());
                bytes = total;
                accepted.push(pcm);
            }
            Some(reason) => match admission {
                Admission::Strict => return Err("invalid or oversized host PCM".into()),
                Admission::Degrade => report.dropped_sources.push(Rejection {
                    id: pcm.persistent_id.to_owned(),
                    reason: reason.into(),
                }),
            },
        }
    }
    *sources = accepted;

    // -- Clips: geometry / source references / track references --
    let known: HashSet<&str> = sources.iter().map(|pcm| pcm.persistent_id).collect();
    let fallback_track = timeline.tracks.first().map(|track| track.id.clone());
    if admission == Admission::Degrade && fallback_track.is_none() {
        // No fallback track to attach to; a project without tracks is unusable anyway (the
        // contract requires non-empty `tracks`).
        return Err("host timeline has no tracks".into());
    }
    let mut clips = Vec::with_capacity(timeline.clips.len());
    for mut clip in std::mem::take(&mut timeline.clips) {
        // Same step as `materialize`: make takes and the flat projection agree before judging
        // geometry and references, or criteria jitter.
        clip.normalize_takes();
        let geometry_ok = clip.start_sec.is_finite()
            && clip.length_sec.is_finite()
            && clip.length_sec > 0.0
            && clip.takes.iter().all(|take| {
                take.source_start_sec.is_finite()
                    && take.source_end_sec.is_finite()
                    && take.playback_rate.is_finite()
                    && take.playback_rate > 0.0
            });
        let references_ok = std::iter::once(&clip.source_path)
            .chain(clip.takes.iter().map(|take| &take.source_path))
            .all(|id| id.as_deref().is_some_and(|id| known.contains(id)));
        let track_ok = timeline
            .tracks
            .iter()
            .any(|track| track.id == clip.track_id);
        if !geometry_ok || !references_ok {
            match admission {
                Admission::Strict => {
                    return Err(if geometry_ok {
                        "missing host PCM".into()
                    } else {
                        "invalid or unsupported host clip geometry".into()
                    })
                }
                Admission::Degrade => {
                    report.dropped_clips.push(Rejection {
                        id: clip.id.clone(),
                        reason: if geometry_ok {
                            "references a source that was not provided"
                        } else {
                            "invalid clip geometry"
                        }
                        .into(),
                    });
                    continue;
                }
            }
        }
        if !track_ok {
            match admission {
                // Existing behavior: a dangling `track_id` stays as is (the host owns ARA
                // geometry; rewriting it would alter the local view of host facts).
                Admission::Strict => {}
                Admission::Degrade => {
                    clip.track_id = fallback_track.clone().expect("checked above");
                    report.remapped_clips.push(Rejection {
                        id: clip.id.clone(),
                        reason: "track_id is not in the timeline; attached to the first track"
                            .into(),
                    });
                }
            }
        }
        clips.push(clip);
    }
    timeline.clips = clips;
    Ok(report)
}

#[cfg(test)]
mod tests;

// -- Host geometry ownership --

/// Cap on the geometry difference list (the first eight locate what the user changed).
pub const GEOMETRY_DIFF_LIMIT: usize = 8;

/// Positive projection of the fields the host owns and local code must not change. Compared
/// by an allow-list rather than "whole state minus exceptions" (see the design notes).
pub fn host_geometry_projection(timeline: &TimelineState) -> serde_json::Value {
    let mut normalized = timeline.clone();
    // Normalize by take, not by the flat projection: `takes` is authoritative and the flat
    // fields are a projection whose fill timing varies (see the design notes).
    for clip in &mut normalized.clips {
        clip.normalize_takes();
    }
    let clips: Vec<_> = normalized
        .clips
        .iter()
        .map(|clip| {
            serde_json::json!({
                "id": clip.id,
                "track_id": clip.track_id,
                "name": clip.name,
                "start_sec": clip.start_sec,
                "length_sec": clip.length_sec,
                "source_start_sec": clip.source_start_sec,
                "source_end_sec": clip.source_end_sec,
                "playback_rate": clip.playback_rate,
                "clip_playback_rate": clip.clip_playback_rate,
                // All three gain layers are projected: bare gain is the active-take projection,
                // clip_gain the item layer, takes[].gain each take's own value.
                "gain": clip.gain,
                "clip_gain": clip.clip_gain,
                "takes": clip
                    .takes
                    .iter()
                    .map(|take| serde_json::json!({
                        "id": take.id,
                        "gain": take.gain,
                    }))
                    .collect::<Vec<_>>(),
                "muted": clip.muted,
                "snap_offset_sec": clip.snap_offset_sec,
                "fade_in_sec": clip.fade_in_sec,
                "fade_out_sec": clip.fade_out_sec,
                "fade_in_shape": clip.fade_in_shape,
                "fade_out_shape": clip.fade_out_shape,
                "fade_in_dir": clip.fade_in_dir,
                "fade_out_dir": clip.fade_out_dir,
                "auto_fade_in_sec": clip.auto_fade_in_sec,
                "auto_fade_out_sec": clip.auto_fade_out_sec,
            })
        })
        .collect();
    let tracks: Vec<_> = normalized
        .tracks
        .iter()
        .map(|track| {
            serde_json::json!({
                "id": track.id,
                "name": track.name,
                "order": track.order,
                "parent_id": track.parent_id,
            })
        })
        .collect();
    serde_json::json!({ "clips": clips, "tracks": tracks })
}

/// Collects per-path differences between two geometry projections, at most
/// [`GEOMETRY_DIFF_LIMIT`]. The path list is what the user acts on, e.g.
/// `clips[2].start_sec: 0.0 -> 0.25`.
pub fn geometry_differences(
    baseline: &serde_json::Value,
    current: &serde_json::Value,
) -> Vec<String> {
    let mut out = Vec::new();
    collect_json_differences(baseline, current, "", GEOMETRY_DIFF_LIMIT, &mut out);
    out
}

fn collect_json_differences(
    baseline: &serde_json::Value,
    current: &serde_json::Value,
    path: &str,
    limit: usize,
    out: &mut Vec<String>,
) {
    if out.len() >= limit {
        return;
    }
    match (baseline, current) {
        (serde_json::Value::Object(before), serde_json::Value::Object(after)) => {
            for (key, value) in before {
                if out.len() >= limit {
                    return;
                }
                let child = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                match after.get(key) {
                    Some(other) => collect_json_differences(value, other, &child, limit, out),
                    None => out.push(format!("{child}: removed")),
                }
            }
            for key in after.keys() {
                if out.len() >= limit {
                    return;
                }
                if !before.contains_key(key) {
                    let child = if path.is_empty() {
                        key.clone()
                    } else {
                        format!("{path}.{key}")
                    };
                    out.push(format!("{child}: added"));
                }
            }
        }
        (serde_json::Value::Array(before), serde_json::Value::Array(after)) => {
            if before.len() != after.len() {
                out.push(format!(
                    "{path}: length {} -> {}",
                    before.len(),
                    after.len()
                ));
                return;
            }
            for (index, (x, y)) in before.iter().zip(after.iter()).enumerate() {
                if out.len() >= limit {
                    return;
                }
                collect_json_differences(x, y, &format!("{path}[{index}]"), limit, out);
            }
        }
        _ => {
            if !json_values_agree(baseline, current) {
                out.push(format!(
                    "{path}: {} -> {}",
                    compact_json_value(baseline),
                    compact_json_value(current)
                ));
            }
        }
    }
}

/// Whether two scalars are equal for the criterion: floats compare with a relative tolerance
/// of 1e-9 (see the design notes).
fn json_values_agree(baseline: &serde_json::Value, current: &serde_json::Value) -> bool {
    if let (Some(a), Some(b)) = (baseline.as_f64(), current.as_f64()) {
        return (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0);
    }
    baseline == current
}

fn compact_json_value(value: &serde_json::Value) -> String {
    let text = value.to_string();
    if text.chars().count() <= 64 {
        return text;
    }
    let mut truncated: String = text.chars().take(61).collect();
    truncated.push_str("...");
    truncated
}

#[cfg(test)]
mod geometry_tests;
