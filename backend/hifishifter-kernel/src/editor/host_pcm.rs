//! Private analysis copies of host PCM: writes only into the caller's private directory and
//! never reads a host ID as a file.
//!
//! Design notes: docs/backend/hifishifter-kernel/editor/host_pcm.md
use crate::state::TimelineState;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
pub struct PcmView<'a> {
    pub persistent_id: &'a str,
    pub sample_rate: u32,
    pub planes: &'a [Vec<f32>],
}

/// What to do when a clip is reversed. The standalone app rejects it; the plugin isolates or
/// materializes it (see the design notes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReversePolicy {
    /// Fail the whole call on a reversed clip (standalone app behavior).
    Reject,
    /// Skip reversed clips: no materialization, no error, the rest proceeds.
    Isolate,
    /// Materialize reversed clips as usual; direction is left to the downstream consumer
    /// (the plugin's choice; see the design notes).
    Materialize,
}

/// Cumulative byte cap for host PCM. A sanity line, not a transport limit (see design notes).
/// 16 GiB on 64-bit targets; 2 GiB on 32-bit ones (wasm32), where 16 GiB does not fit in
/// `usize` and a wasm32 memory tops out at 4 GiB.
pub const MAX_HOST_PCM_BYTES: usize = if usize::BITS >= 64 {
    (16u64 * 1024 * 1024 * 1024) as usize
} else {
    1 << 31
};

/// After all source/geometry checks pass, writes WAVs used only for waveform and analysis and
/// returns a path -> host ID reverse map. Audio rendering still injects ARA-authorized PCM;
/// these files are never read back as host-supplied audio.
pub fn materialize(
    timeline: TimelineState,
    sources: &[PcmView<'_>],
    dir: &Path,
) -> Result<(TimelineState, HashMap<String, String>), String> {
    materialize_with_byte_limit(
        timeline,
        sources,
        dir,
        64 * 1024 * 1024,
        ReversePolicy::Reject,
    )
}

/// In-process authorized sources are already counted against the hard budget by the caller;
/// files are streamed without copying PCM, so long sources are not rejected by duration.
/// The external IPC entry still uses the 64 MiB limit of `materialize`; do not widen the old
/// transport protocol through this.
pub fn materialize_with_byte_limit(
    timeline: TimelineState,
    sources: &[PcmView<'_>],
    dir: &Path,
    byte_limit: usize,
    reverse_policy: ReversePolicy,
) -> Result<(TimelineState, HashMap<String, String>), String> {
    materialize_impl(
        timeline,
        sources,
        dir,
        byte_limit,
        reverse_policy,
        None,
        &|| false,
    )
}

pub fn materialize_cancellable(
    timeline: TimelineState,
    sources: &[PcmView<'_>],
    dir: &Path,
    byte_limit: usize,
    reverse_policy: ReversePolicy,
    cancelled: &dyn Fn() -> bool,
) -> Result<(TimelineState, HashMap<String, String>), String> {
    materialize_impl(
        timeline,
        sources,
        dir,
        byte_limit,
        reverse_policy,
        None,
        cancelled,
    )
}

// Paths must have been prepared from these exact immutable PCM buffers.
pub fn materialize_prepared(
    timeline: TimelineState,
    sources: &[PcmView<'_>],
    dir: &Path,
    byte_limit: usize,
    reverse_policy: ReversePolicy,
    paths: &HashMap<String, String>,
) -> Result<(TimelineState, HashMap<String, String>), String> {
    if sources
        .iter()
        .any(|pcm| !paths.contains_key(pcm.persistent_id))
    {
        return Err("source files are preparing".into());
    }
    materialize_impl(
        timeline,
        sources,
        dir,
        byte_limit,
        reverse_policy,
        Some(paths),
        &|| false,
    )
}

fn materialize_impl(
    mut timeline: TimelineState,
    sources: &[PcmView<'_>],
    dir: &Path,
    byte_limit: usize,
    reverse_policy: ReversePolicy,
    prepared: Option<&HashMap<String, String>>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(TimelineState, HashMap<String, String>), String> {
    if byte_limit == 0 || byte_limit > MAX_HOST_PCM_BYTES {
        return Err("invalid host PCM byte limit".into());
    }
    if !timeline.bpm.is_finite()
        || timeline.bpm <= 0.
        || !timeline.project_sec.is_finite()
        || timeline.project_sec < 0.
    {
        return Err("invalid host timeline".into());
    }
    let mut known = HashMap::new();
    let mut bytes = 0_usize;
    for pcm in sources {
        let frames = pcm.planes.first().map(Vec::len).unwrap_or(0);
        bytes = bytes
            .checked_add(
                frames
                    .checked_mul(pcm.planes.len())
                    .and_then(|n| n.checked_mul(4))
                    .ok_or("host PCM size overflow")?,
            )
            .ok_or("host PCM size overflow")?;
        if bytes > byte_limit
            || pcm.persistent_id.is_empty()
            // Same sample-rate criterion as the read gate in `render/source.rs` (8k..=384k);
            // the two must not diverge.
            || !(8000..=384_000).contains(&pcm.sample_rate)
            || !(1..=2).contains(&pcm.planes.len())
            || frames == 0
            || pcm
                .planes
                .iter()
                .any(|p| p.len() != frames || (prepared.is_none() && p.chunks(65536).any(|chunk| cancelled() || chunk.iter().any(|n| !n.is_finite()))))
            || known.insert(pcm.persistent_id, pcm).is_some()
        {
            return Err("invalid or oversized host PCM".into());
        }
    }
    // Isolated (not materialized) reversed clips; the second pass must skip them since they
    // no longer hold a source reference.
    let mut isolated: BTreeSet<String> = BTreeSet::new();
    // T-C2: clips whose PCM is missing degrade individually instead of failing the whole
    // snapshot; they lose their source only in this snapshot (shown as placeholders).
    let mut missing: BTreeSet<String> = BTreeSet::new();
    for clip in &mut timeline.clips {
        clip.normalize_takes();
        if clip.reversed || clip.takes.iter().any(|t| t.reversed) {
            match reverse_policy {
                ReversePolicy::Reject => {
                    return Err("ARA reverse playback is unsupported".into());
                }
                ReversePolicy::Isolate => {
                    // Isolate: clear the source reference rather than keep it, or downstream
                    // would render forward PCM as reversed content (wrong, and invisible).
                    clip.source_path = None;
                    clip.source_path_relative = None;
                    for take in &mut clip.takes {
                        take.source_path = None;
                        take.source_path_relative = None;
                    }
                    isolated.insert(clip.id.clone());
                    continue;
                }
                // Materialize as usual via the geometry checks and path rewrite below.
                ReversePolicy::Materialize => {}
            }
        }
        if !clip.start_sec.is_finite()
            || !clip.length_sec.is_finite()
            || clip.length_sec <= 0.
            || clip.takes.iter().any(|t| {
                !t.source_start_sec.is_finite()
                    || !t.source_end_sec.is_finite()
                    || !t.playback_rate.is_finite()
                    || t.playback_rate <= 0.
            })
        {
            return Err("invalid or unsupported host clip geometry".into());
        }
        let mut lacking = false;
        for id in
            std::iter::once(&clip.source_path).chain(clip.takes.iter().map(|t| &t.source_path))
        {
            match id.as_deref() {
                // No source at all: a placeholder clip, not missing PCM.
                None => {}
                Some(id) if !known.contains_key(id) => lacking = true,
                Some(_) => {}
            }
        }
        if lacking {
            missing.insert(clip.id.clone());
        }
    }
    if prepared.is_none() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let mut paths = HashMap::new();
    let mut reverse = HashMap::new();
    for pcm in sources {
        if cancelled() {
            return Err("source preparation cancelled".into());
        }
        if let Some(path) = prepared.and_then(|paths| paths.get(pcm.persistent_id)) {
            paths.insert(pcm.persistent_id, path.clone());
            reverse.insert(path.clone(), pcm.persistent_id.to_owned());
            continue;
        }
        let mut fingerprint = blake3::Hasher::new();
        fingerprint.update(pcm.persistent_id.as_bytes());
        fingerprint.update(&pcm.sample_rate.to_le_bytes());
        fingerprint.update(&(pcm.planes.len() as u64).to_le_bytes());
        for plane in pcm.planes {
            for (index, sample) in plane.iter().enumerate() {
                if index % 65536 == 0 && cancelled() {
                    return Err("source preparation cancelled".into());
                }
                fingerprint.update(&sample.to_le_bytes());
            }
        }
        let path = dir.join(format!("source-{}.wav", fingerprint.finalize().to_hex()));
        if !matches_authorized_pcm(&path, pcm) {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let temporary = path.with_extension(format!(
                "{}-{}.tmp",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let written = (|| {
                let mut wav = hound::WavWriter::create(
                    &temporary,
                    hound::WavSpec {
                        channels: pcm.planes.len() as u16,
                        sample_rate: pcm.sample_rate,
                        bits_per_sample: 32,
                        sample_format: hound::SampleFormat::Float,
                    },
                )
                .map_err(|e| e.to_string())?;
                for frame in 0..pcm.planes[0].len() {
                    if frame % 65536 == 0 && cancelled() {
                        return Err("source preparation cancelled".into());
                    }
                    for plane in pcm.planes {
                        wav.write_sample(plane[frame]).map_err(|e| e.to_string())?;
                    }
                }
                wav.finalize().map_err(|e| e.to_string())?;
                std::fs::rename(&temporary, &path).map_err(|e| e.to_string())
            })();
            if written.is_err() {
                let _ = std::fs::remove_file(&temporary);
            }
            written?;
        }
        let path = path.to_string_lossy().into_owned();
        paths.insert(pcm.persistent_id, path.clone());
        reverse.insert(path, pcm.persistent_id.to_owned());
    }
    for clip in &mut timeline.clips {
        // Isolated reversed clips hold no source reference; keep them source-less.
        if isolated.contains(&clip.id) {
            continue;
        }
        // T-C2: clear the source reference only in this snapshot; the clip identity stays on
        // the document side and recovers when PCM is read again.
        if missing.contains(&clip.id) {
            clip.source_path = None;
            clip.source_path_relative = None;
            for take in &mut clip.takes {
                take.source_path = None;
                take.source_path_relative = None;
            }
            continue;
        }
        clip.source_path = clip
            .source_path
            .as_deref()
            .and_then(|id| paths.get(id).cloned());
        clip.source_path_relative = None;
        for take in &mut clip.takes {
            // A take without a source is not "missing PCM": MIDI and placeholder takes have no
            // audio source (their content is in `midi_take`). Keep this consistent with the
            // first pass, which treats `None` as a placeholder.
            let Some(source_id) = take.source_path.clone() else {
                take.source_path = None;
                take.source_path_relative = None;
                continue;
            };
            let pcm = known
                .get(source_id.as_str())
                .ok_or_else(|| format!("missing host PCM for take source {source_id}"))?;
            take.source_path = Some(paths[pcm.persistent_id].clone());
            take.source_path_relative = None;
            take.source_sample_rate = Some(pcm.sample_rate);
            take.source_channels = Some(pcm.planes.len() as u16);
            take.duration_frames = Some(pcm.planes[0].len() as u64);
            take.duration_sec = Some(pcm.planes[0].len() as f64 / pcm.sample_rate as f64);
            take.source_file_fingerprint = None;
            take.source_file_mtime = None;
            take.source_file_size = None;
            take.waveform_preview = None;
            take.pitch_range = None;
        }
        clip.normalize_takes();
    }
    if !missing.is_empty() {
        // T-C2: log one line and continue; this is "not read this round", not "clips broken".
        log::warn!(
            "[host-pcm] {} clip(s) have no PCM this round and are shown as placeholders: {}",
            missing.len(),
            missing.iter().cloned().collect::<Vec<_>>().join(", ")
        );
    }
    Ok((timeline, reverse))
}

/// Validates and decodes a host-supplied PCM file, returning `(sample rate, planes)`.
/// Rejects on digest mismatch; only 32-bit float WAV is accepted (see the design notes).
pub fn load_pcm_file(path: &Path, expected_blake3: &str) -> Result<(u32, Vec<Vec<f32>>), String> {
    let mut file = std::fs::File::open(path)
        .map_err(|e| format!("open host PCM file {}: {e}", path.display()))?;
    // Streaming digest: the file may be large; avoid a second full in-memory copy.
    let mut hasher = blake3::Hasher::new();
    std::io::copy(&mut file, &mut hasher)
        .map_err(|e| format!("read host PCM file {}: {e}", path.display()))?;
    let digest = hasher.finalize().to_hex().to_string();
    if !digest.eq_ignore_ascii_case(expected_blake3.trim()) {
        return Err(format!(
            "host PCM file {} digest mismatch (expected {}, got {digest})",
            path.display(),
            expected_blake3.trim()
        ));
    }
    let mut wav = hound::WavReader::open(path)
        .map_err(|e| format!("decode host PCM file {}: {e}", path.display()))?;
    let spec = wav.spec();
    if spec.sample_format != hound::SampleFormat::Float || spec.bits_per_sample != 32 {
        return Err(format!(
            "host PCM file {} must be a 32-bit float WAV",
            path.display()
        ));
    }
    let channels = spec.channels as usize;
    if !(1..=2).contains(&channels) {
        return Err(format!(
            "host PCM file {} has {channels} channels (1 or 2 expected)",
            path.display()
        ));
    }
    let mut planes = vec![Vec::new(); channels];
    for (index, sample) in wav.samples::<f32>().enumerate() {
        let sample = sample.map_err(|e| format!("decode host PCM file {}: {e}", path.display()))?;
        planes[index % channels].push(sample);
    }
    Ok((spec.sample_rate, planes))
}

/// Whether the private analysis file for authorized PCM can be reused. The file name already
/// encodes the content, so only header, frame count and last-sample readability are checked
/// (see the design notes).
fn matches_authorized_pcm(path: &Path, pcm: &PcmView<'_>) -> bool {
    let Ok(mut wav) = hound::WavReader::open(path) else {
        return false;
    };
    let spec = wav.spec();
    let frames = pcm.planes[0].len();
    if spec.sample_rate != pcm.sample_rate
        || spec.channels as usize != pcm.planes.len()
        || spec.bits_per_sample != 32
        || spec.sample_format != hound::SampleFormat::Float
        || wav.duration() as usize != frames
    {
        return false;
    }
    // Cheap integrity check: reading the last sample proves the data was not truncated (O(1)).
    let last = (frames * pcm.planes.len()).saturating_sub(1);
    let last = u32::try_from(last).unwrap_or(u32::MAX);
    matches!(wav.seek(last), Ok(())) && matches!(wav.samples::<f32>().next(), Some(Ok(_)))
}

#[cfg(test)]
mod tests;
