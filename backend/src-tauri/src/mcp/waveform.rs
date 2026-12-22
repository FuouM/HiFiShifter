//! Compact, content-addressed waveform artifacts for `hfs_query(kind=clips)`.
//!
//! Instead of sending thousands of inline peaks, callers can expose a local SVG
//! preview and its JSON data file. Filenames include a hash of the preview, so a
//! changed waveform gets a new path without a separate cache invalidation step.

use serde_json::{json, Value};
use std::{
    fmt::Write as _,
    fs::{self, OpenOptions},
    io::Write as _,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const WAVEFORM_SCHEMA: &str = "hfs-waveform-v1";
const MAX_SVG_BUCKETS: usize = 512;
const MAX_SAFE_ID_LEN: usize = 64;
const SVG_WIDTH: usize = 640;
const SVG_HEIGHT: usize = 96;
const WAVEFORM_MID_Y: f64 = 48.0;
const WAVEFORM_AMPLITUDE: f64 = 44.0;
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub(super) struct WaveformArtifact {
    pub inline: Value,
}

/// Write `<clip>_<hash8>.svg` and `<clip>_<hash8>.json` into `dir` and return
/// the ready-to-insert JSON object describing both files.
pub(super) fn write_waveform_artifact(
    dir: &Path,
    clip_id: &str,
    preview: &[f32],
) -> Result<Value, String> {
    fs::create_dir_all(dir)
        .map_err(|error| format!("create waveform directory {}: {error}", dir.display()))?;

    let safe_clip_id = sanitize_clip_id(clip_id);
    let hash8 = short_hash(preview);
    let svg_path = dir.join(format!("{safe_clip_id}_{hash8}.svg"));
    let json_path = dir.join(format!("{safe_clip_id}_{hash8}.json"));

    let values: Vec<f32> = preview
        .iter()
        .map(|&value| canonical_value(value))
        .collect();
    let summary = summarize(preview);
    let (svg, svg_points) = render_svg(clip_id, &values);

    let json_artifact = json!({
        "schema": WAVEFORM_SCHEMA,
        "clip_id": clip_id,
        "points": preview.len(),
        "summary": &summary,
        "values": &values,
    });
    let json_bytes = serde_json::to_vec(&json_artifact)
        .map_err(|error| format!("serialize waveform json for {clip_id}: {error}"))?;

    write_atomic(&svg_path, svg.as_bytes())
        .map_err(|error| format!("write waveform svg for {clip_id}: {error}"))?;
    if let Err(error) = write_atomic(&json_path, &json_bytes) {
        // Avoid leaving a newly-created SVG without the JSON data promised by the result.
        let _ = fs::remove_file(&svg_path);
        return Err(format!("write waveform json for {clip_id}: {error}"));
    }

    let svg_abs_path = svg_path.to_string_lossy().into_owned();
    let json_abs_path = json_path.to_string_lossy().into_owned();
    let inline = json!({
        "format": "svg",
        "path": &svg_abs_path,
        "url": file_url(&svg_path),
        "json_path": &json_abs_path,
        "json_url": file_url(&json_path),
        "points": preview.len(),
        "svg_points": svg_points,
        "summary": summary,
    });
    let artifact = WaveformArtifact { inline };
    Ok(artifact.inline)
}

/// Peak/RMS statistics. Non-finite samples contribute zero and are still
/// included in `points` (the denominator), matching the JSON `values` array.
pub(super) fn summarize(preview: &[f32]) -> Value {
    let points = preview.len();
    if points == 0 {
        return json!({
            "points": 0,
            "max_abs": 0.0,
            "mean_abs": 0.0,
            "rms": 0.0,
        });
    }

    let mut max_abs = 0.0_f64;
    let mut sum_abs = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    for &value in preview {
        let amplitude = f64::from(finite_abs(value));
        if amplitude > max_abs {
            max_abs = amplitude;
        }
        sum_abs += amplitude;
        sum_sq += amplitude * amplitude;
    }

    let denominator = points as f64;
    json!({
        "points": points,
        "max_abs": finite_or_zero(max_abs),
        "mean_abs": finite_or_zero(sum_abs / denominator),
        "rms": finite_or_zero((sum_sq / denominator).sqrt()),
    })
}

fn canonical_value(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

fn finite_abs(value: f32) -> f32 {
    if value.is_finite() {
        value.abs()
    } else {
        0.0
    }
}

fn finite_or_zero(value: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

fn sanitize_clip_id(clip_id: &str) -> String {
    let mut safe = String::new();
    for ch in clip_id.chars() {
        if safe.len() >= MAX_SAFE_ID_LEN {
            break;
        }
        let mapped = if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            ch
        } else {
            '_'
        };
        safe.push(mapped);
    }
    if safe.is_empty() {
        "clip".to_string()
    } else {
        safe
    }
}

/// Deterministic 32-bit content tag rendered as 8 lowercase hex digits.
fn short_hash(preview: &[f32]) -> String {
    let mut hash = FNV_OFFSET_BASIS;
    for byte in (preview.len() as u64).to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    for &value in preview {
        for byte in canonical_value(value).to_bits().to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    }
    let folded = (hash ^ (hash >> 32)) as u32;
    format!("{folded:08x}")
}

fn xml_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            // XML 1.0 forbids most C0 controls even as character references.
            c if (c as u32) < 0x20 && c != '\t' && c != '\n' && c != '\r' => {
                escaped.push('\u{FFFD}');
            }
            c => escaped.push(c),
        }
    }
    escaped
}

fn render_svg(clip_id: &str, values: &[f32]) -> (String, usize) {
    let buckets = downsample(values);
    let label = xml_escape(clip_id);
    let mut svg = String::with_capacity(512 + buckets.len() * 20);
    let _ = write!(
        &mut svg,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{SVG_WIDTH}\" height=\"{SVG_HEIGHT}\" viewBox=\"0 0 {SVG_WIDTH} {SVG_HEIGHT}\" role=\"img\" aria-label=\"Waveform for {label}\"><title>{label}</title><rect width=\"{SVG_WIDTH}\" height=\"{SVG_HEIGHT}\" fill=\"#0b1020\"/><path d=\""
    );
    svg.push_str(&waveform_path(&buckets));
    svg.push_str("\" fill=\"none\" stroke=\"#7dd3fc\" stroke-width=\"1\"/></svg>");
    (svg, buckets.len())
}

/// Reduce to at most `MAX_SVG_BUCKETS` buckets, taking the largest absolute peak
/// in each bucket. Non-finite samples count as zero.
fn downsample(values: &[f32]) -> Vec<f32> {
    if values.is_empty() {
        return Vec::new();
    }
    if values.len() <= MAX_SVG_BUCKETS {
        return values.iter().map(|&value| finite_abs(value)).collect();
    }

    let len = values.len();
    let mut buckets = Vec::with_capacity(MAX_SVG_BUCKETS);
    for bucket_index in 0..MAX_SVG_BUCKETS {
        let start = ((bucket_index as u128 * len as u128) / MAX_SVG_BUCKETS as u128) as usize;
        let end = (((bucket_index + 1) as u128 * len as u128) / MAX_SVG_BUCKETS as u128) as usize;
        let mut peak = 0.0_f32;
        if let Some(slice) = values.get(start..end) {
            for &value in slice {
                let amplitude = finite_abs(value);
                if amplitude > peak {
                    peak = amplitude;
                }
            }
        }
        buckets.push(peak);
    }
    buckets
}

fn waveform_x(index: usize, count: usize) -> usize {
    if count <= 1 {
        SVG_WIDTH / 2
    } else {
        (index * SVG_WIDTH) / (count - 1)
    }
}

fn waveform_path(buckets: &[f32]) -> String {
    let count = buckets.len();
    if count == 0 {
        return String::new();
    }
    if count == 1 {
        let amplitude = f64::from(finite_abs(buckets[0]).min(1.0));
        let dy = amplitude * WAVEFORM_AMPLITUDE;
        let x = waveform_x(0, count);
        let y_top = (WAVEFORM_MID_Y - dy).round() as i32;
        let y_bottom = (WAVEFORM_MID_Y + dy).round() as i32;
        return format!("M{x} {y_top}L{x} {y_bottom}");
    }

    // Upper trace left-to-right, then the mirrored lower trace right-to-left.
    let mut path = String::with_capacity(count * 16);
    for (index, &raw) in buckets.iter().enumerate() {
        let x = waveform_x(index, count);
        let amplitude = f64::from(finite_abs(raw).min(1.0));
        let dy = amplitude * WAVEFORM_AMPLITUDE;
        let y = (WAVEFORM_MID_Y - dy).round() as i32;
        let command = if index == 0 { 'M' } else { 'L' };
        let _ = write!(&mut path, "{command}{x} {y}");
    }
    for (index, &raw) in buckets.iter().enumerate().rev() {
        let x = waveform_x(index, count);
        let amplitude = f64::from(finite_abs(raw).min(1.0));
        let dy = amplitude * WAVEFORM_AMPLITUDE;
        let y = (WAVEFORM_MID_Y + dy).round() as i32;
        let command = if index == count - 1 { 'M' } else { 'L' };
        let _ = write!(&mut path, "{command}{x} {y}");
    }
    path
}

/// Write to a unique sibling temp file, then rename into place. On Windows,
/// where rename does not replace an existing destination, remove the old
/// content-addressed artifact and retry once.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("waveform path has no parent: {}", path.display()))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("invalid waveform filename: {}", path.display()))?;
    let pid = std::process::id();

    let mut temp_path: Option<PathBuf> = None;
    let mut last_collision: Option<std::io::Error> = None;
    for _ in 0..32 {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.{pid}.{sequence}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                let write_result = file.write_all(bytes).and_then(|_| file.sync_all());
                drop(file);
                if let Err(error) = write_result {
                    let _ = fs::remove_file(&candidate);
                    return Err(format!("write temp file {}: {error}", candidate.display()));
                }
                temp_path = Some(candidate);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                last_collision = Some(error);
            }
            Err(error) => {
                return Err(format!("create temp file {}: {error}", candidate.display()));
            }
        }
    }

    let temp_path = temp_path.ok_or_else(|| {
        let detail = last_collision
            .as_ref()
            .map(|error| error.to_string())
            .unwrap_or_else(|| "no unused temporary name".to_string());
        format!("create unique temp file in {}: {detail}", parent.display())
    })?;

    match fs::rename(&temp_path, path) {
        Ok(()) => Ok(()),
        Err(first_error) => {
            if path.exists() {
                if let Err(remove_error) = fs::remove_file(path) {
                    let _ = fs::remove_file(&temp_path);
                    return Err(format!(
                        "replace existing file {}: {remove_error}",
                        path.display()
                    ));
                }
                match fs::rename(&temp_path, path) {
                    Ok(()) => Ok(()),
                    Err(error) => {
                        let _ = fs::remove_file(&temp_path);
                        Err(format!("rename temp file to {}: {error}", path.display()))
                    }
                }
            } else {
                let _ = fs::remove_file(&temp_path);
                Err(format!(
                    "rename temp file to {}: {first_error}",
                    path.display()
                ))
            }
        }
    }
}

fn file_url(path: &Path) -> String {
    let mut normalized = path.to_string_lossy().replace('\\', "/");
    // Rust's canonical Windows paths may carry a verbatim prefix; strip it so
    // the URL still has the usual file:///C:/... shape.
    if let Some(rest) = normalized.strip_prefix("//?/UNC/") {
        normalized = format!("//{rest}");
    } else if let Some(rest) = normalized.strip_prefix("//?/") {
        normalized = rest.to_string();
    } else if let Some(rest) = normalized.strip_prefix("//./") {
        normalized = rest.to_string();
    }

    let encoded = percent_encode_file_path(&normalized);
    if let Some(rest) = encoded.strip_prefix("//") {
        format!("file://{rest}")
    } else if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

fn percent_encode_file_path(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for &byte in path.as_bytes() {
        let keep =
            byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b':' | b'-' | b'.' | b'_' | b'~');
        if keep {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(&mut encoded, "%{byte:02X}");
        }
    }
    encoded
}

#[cfg(test)]
mod tests;
