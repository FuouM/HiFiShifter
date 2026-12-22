//! Capture audio persistence: sidecar files. PCM goes to a sidecar file; the component state
//! carries only the manifest.
//!
//! Design notes (file format, versions): docs/backend/hifishifter-capture/sidecar.md

use crate::recorder::{ClosedReason, Segment, SegmentLoss};
use std::io::Write;
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"HFSXFERC";
/// Payload version: v3 adds the loop region end.
const VERSION: u32 = 3;
/// v1 is the first post-reset version (no content hash); read-only compatibility for files
/// left by early builds.
const LEGACY_VERSION: u32 = 1;
const DIGEST_LEN: usize = 32;
/// Max frames accepted per read (a corrupted length field must not exhaust memory): 2 hours
/// at 384 kHz.
const MAX_FRAMES: u64 = 384_000 * 3600 * 2;
/// Temporary file extension (atomically renamed to the target after writing).
const TEMP_EXT: &str = "hfscap.part";
const FILE_EXT: &str = "hfscap";

/// Sidecar directory: `capture/` under the local data directory (not the roaming config
/// directory, since it can hold hundreds of MB of cache).
pub fn default_dir() -> Option<PathBuf> {
    hifishifter_kernel::config_location::default_local_data_dir().map(|dir| dir.join("capture"))
}

/// Sidecar path of one take. The file name carries a nonce because `take_id` is per plugin
/// instance and would collide across projects. The manifest stores the absolute path, so
/// recovery does not depend on this naming rule.
fn take_path(dir: &Path, take_id: u64, nonce: &str) -> PathBuf {
    dir.join(format!("capture-{take_id}-{nonce}.{FILE_EXT}"))
}

/// Generates a one-off file-name suffix for a take (16 hex digits). Process id + counter +
/// wall-clock nanoseconds, no uuid/rand dependency (same trade-off as `link_id` in
/// `hifishifter-host-link`).
fn take_nonce(take_id: u64) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"hfs-capture-take-v1");
    hasher.update(&std::process::id().to_le_bytes());
    hasher.update(&nanos.to_le_bytes());
    hasher.update(&seq.to_le_bytes());
    hasher.update(&take_id.to_le_bytes());
    hasher.finalize().to_hex()[..16].to_string()
}

/// Derives the content identity from the samples. It must depend only on sample content,
/// sample rate, channel count and frame count, never on `take_id` (instance-level counter,
/// reused across projects and sessions).
pub fn content_hash(segments: &[Segment]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"hfs-capture-content-v2");
    for segment in segments {
        hasher.update(&segment.sample_rate.to_le_bytes());
        hasher.update(&(segment.planes.len() as u32).to_le_bytes());
        hasher.update(&(segment.filled as u64).to_le_bytes());
        for plane in &segment.planes {
            // Feed samples one by one to avoid copying the whole PCM during promote.
            for sample in plane.iter().take(segment.filled) {
                hasher.update(&sample.to_le_bytes());
            }
        }
    }
    *hasher.finalize().as_bytes()
}

/// Writes the segments as a sidecar. Returns the path actually written.
#[cfg(test)]
pub fn write(dir: &Path, take_id: u64, segments: &[Segment]) -> Result<PathBuf, String> {
    let hash = content_hash(segments);
    write_with_hash(dir, take_id, &hash, segments)
}

/// Writes a sidecar with a content hash the caller already computed (promote path; avoids a
/// second PCM scan).
pub fn write_with_hash(
    dir: &Path,
    take_id: u64,
    hash: &[u8; 32],
    segments: &[Segment],
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let path = take_path(dir, take_id, &take_nonce(take_id));
    let mut payload = Vec::new();
    payload.extend_from_slice(MAGIC);
    payload.extend_from_slice(&VERSION.to_le_bytes());
    payload.extend_from_slice(hash);
    payload.extend_from_slice(&(segments.len() as u32).to_le_bytes());
    for segment in segments {
        let channels = segment.planes.len() as u32;
        payload.extend_from_slice(&segment.origin.to_le_bytes());
        payload.extend_from_slice(&segment.sample_rate.to_le_bytes());
        payload.extend_from_slice(&channels.to_le_bytes());
        payload.extend_from_slice(&(segment.filled as u64).to_le_bytes());
        payload.extend_from_slice(&segment.loop_start.unwrap_or(i64::MIN).to_le_bytes());
        payload.extend_from_slice(&segment.loop_end.unwrap_or(i64::MIN).to_le_bytes());
        // Coverage ranges. When the slots overflow, write 0 ranges: it reads back as "the
        // whole segment counts as captured". See `Segment::coverage`: those zeros mean "we
        // did not get samples", not "recorded silence".
        let ranges = if segment.coverage_overrun {
            &segment.coverage[..0]
        } else {
            &segment.coverage[..segment.coverage_len.min(segment.coverage.len())]
        };
        payload.extend_from_slice(&(ranges.len() as u32).to_le_bytes());
        for range in ranges {
            payload.extend_from_slice(&(range.start as u32).to_le_bytes());
            payload.extend_from_slice(&(range.end as u32).to_le_bytes());
        }
        for plane in &segment.planes {
            for sample in plane {
                payload.extend_from_slice(&sample.to_le_bytes());
            }
        }
    }
    let digest = blake3::hash(&payload);
    payload.extend_from_slice(digest.as_bytes());
    // Write a temp file, then rename: rename is atomic, so disk holds either the old version
    // or the complete new one, never a half file under the final name.
    let temp = path.with_extension(TEMP_EXT);
    {
        let mut file =
            std::fs::File::create(&temp).map_err(|e| format!("create {}: {e}", temp.display()))?;
        file.write_all(&payload)
            .map_err(|e| format!("write {}: {e}", temp.display()))?;
        file.sync_all()
            .map_err(|e| format!("sync {}: {e}", temp.display()))?;
    }
    std::fs::rename(&temp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        format!("rename {}: {e}", path.display())
    })?;
    Ok(path)
}

/// Reads a sidecar back. Error messages are actionable (stale pre-reset file: delete it or
/// re-capture).
#[cfg(test)]
pub fn read(path: &Path) -> Result<Vec<Segment>, String> {
    read_with_hash(path).map(|(segments, _)| segments)
}

/// Reads a sidecar and returns its content hash too.
pub fn read_with_hash(path: &Path) -> Result<(Vec<Segment>, [u8; 32]), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    if bytes.len() < MAGIC.len() + 4 + 4 + DIGEST_LEN {
        return Err(format!("{}: truncated capture sidecar", path.display()));
    }
    // Verify the digest before any parsing, or corrupted fields would take part in parsing.
    let split = bytes.len() - DIGEST_LEN;
    let (payload, digest) = bytes.split_at(split);
    if blake3::hash(payload).as_bytes() != digest {
        return Err(format!(
            "{}: capture sidecar digest mismatch (truncated or corrupted)",
            path.display()
        ));
    }
    let mut cursor = Cursor::new(payload);
    if cursor.take(MAGIC.len())? != MAGIC {
        return Err(format!(
            "{}: not a HiFiShifter capture sidecar (stale file from a pre-reset build?); \
             delete it or re-capture",
            path.display()
        ));
    }
    let version = cursor.u32()?;
    if !(LEGACY_VERSION..=VERSION).contains(&version) {
        return Err(format!(
            "{}: capture sidecar version {version}, this build reads {LEGACY_VERSION}..={VERSION} \
             (stale file from a pre-reset build?); delete it or re-capture",
            path.display()
        ));
    }
    let stored_hash: Option<[u8; 32]> = if version >= 2 {
        Some(
            cursor
                .take(32)?
                .try_into()
                .map_err(|_| format!("{}: truncated content hash", path.display()))?,
        )
    } else {
        None
    };
    let count = cursor.u32()? as usize;
    let mut segments = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let origin = cursor.i64()?;
        let sample_rate = cursor.u32()?;
        let channels = cursor.u32()?;
        let frames = cursor.u64()?;
        let raw_loop = cursor.i64()?;
        let loop_start = (raw_loop != i64::MIN).then_some(raw_loop);
        // v3 writes the loop end; v2 and earlier read as `None` (the projection groups by
        // start and uses the largest segment end in the group as the region end).
        let loop_end = if version >= 3 {
            let raw_loop_end = cursor.i64()?;
            (raw_loop_end != i64::MIN).then_some(raw_loop_end)
        } else {
            None
        };
        // Coverage ranges: read by declared length; out of range means a corrupt file. Slots
        // exhausted => the whole segment counts as captured (filter less rather than allocate).
        let mut coverage = std::array::from_fn(|_| 0_usize..0_usize);
        let mut coverage_len = 0_usize;
        let range_count = cursor.u32()?;
        let range_count = usize::try_from(range_count).unwrap_or(usize::MAX);
        if range_count > frames as usize {
            return Err(format!(
                "{}: implausible coverage range count ({range_count} > {frames})",
                path.display()
            ));
        }
        for _ in 0..range_count {
            let start = cursor.u32()? as usize;
            let end = cursor.u32()? as usize;
            if start >= end || end > frames as usize {
                return Err(format!(
                    "{}: invalid coverage range {start}..{end} (frames={frames})",
                    path.display()
                ));
            }
            if coverage_len >= crate::recorder::COVERAGE_SLOTS {
                // Beyond the slots this version allows: the whole segment counts as captured.
                coverage_len = 0;
                break;
            }
            coverage[coverage_len] = start..end;
            coverage_len += 1;
        }
        if !(1..=2).contains(&channels) || frames == 0 || frames > MAX_FRAMES {
            return Err(format!(
                "{}: implausible segment shape (channels={channels}, frames={frames})",
                path.display()
            ));
        }
        let mut planes = Vec::with_capacity(channels as usize);
        for _ in 0..channels {
            let mut plane = Vec::new();
            plane
                .try_reserve_exact(frames as usize)
                .map_err(|_| format!("{}: PCM allocation failed", path.display()))?;
            for _ in 0..frames {
                plane.push(cursor.f32()?);
            }
            planes.push(plane);
        }
        segments.push(Segment {
            origin,
            sample_rate,
            planes,
            filled: frames as usize,
            // `loss` is always `First`: it describes the relation to the previous segment of
            // this capture, not a property of the audio. Reporting `None` ("continuous") on
            // load would claim continuity that does not exist.
            loss: SegmentLoss::First,
            loop_start,
            loop_end,
            pass_id: 0,
            source_key: None,
            peak: [0.0; 2],
            closed: ClosedReason::Stopped,
            coverage,
            coverage_len,
            coverage_overrun: false,
            _reservation: None,
        });
    }
    let hash = stored_hash.unwrap_or_else(|| content_hash(&segments));
    Ok((segments, hash))
}

/// Permanently deletes a sidecar (no recycle bin: it is a discardable cache). A missing file
/// is not a failure: the target state is already reached.
pub fn remove(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => log::warn!("[capture] could not delete {}: {error}", path.display()),
    }
}

/// Minimal little-endian read cursor; out of range is an explicit error, never a panic.
struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], String> {
        let end = self
            .at
            .checked_add(count)
            .filter(|end| *end <= self.bytes.len())
            .ok_or("capture sidecar ends mid-field")?;
        let slice = &self.bytes[self.at..end];
        self.at = end;
        Ok(slice)
    }

    fn u32(&mut self) -> Result<u32, String> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn i64(&mut self) -> Result<i64, String> {
        let bytes = self.take(8)?;
        Ok(i64::from_le_bytes(bytes.try_into().expect("8 bytes")))
    }

    fn u64(&mut self) -> Result<u64, String> {
        let bytes = self.take(8)?;
        Ok(u64::from_le_bytes(bytes.try_into().expect("8 bytes")))
    }

    fn f32(&mut self) -> Result<f32, String> {
        let bytes = self.take(4)?;
        Ok(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }
}

#[cfg(test)]
mod tests;
