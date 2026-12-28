//! Content-addressed disk cache of host mono synthesized PCM (material handed over by the
//! host via ARA). Not used by the file-app cache, never called on the realtime thread. Full
//! content/model key and full payload digest checks, fixed quota, atomic replace; a cache
//! failure just falls back to the original inference.
//!
//! Design notes: docs/backend/hifishifter-kernel/host_pcm_cache.md

use crate::renderer::ClipProcessContext;
use crate::sync::MutexExt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: &[u8; 8] = b"HFSPCM01";
const HEADER: usize = 96;
const ENTRY_LIMIT: usize = 64 * 1024 * 1024;
const DISK_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
static HITS: AtomicU64 = AtomicU64::new(0);
static STORES: AtomicU64 = AtomicU64::new(0);
static MAINTENANCE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The wasm module has no disk, and asking WASI for a cache dir panics.
const HAS_DISK: bool = !cfg!(target_family = "wasm");

/// Separate namespace; tests can point it at a worktree without changing the app's disk
/// settings / cache generation.
fn root() -> PathBuf {
    if let Some(path) = crate::env_config::plugin_cache_dir() {
        return path;
    }
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|p| PathBuf::from(p).join("Library/Caches"))
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".cache")))
    };
    base.unwrap_or_else(std::env::temp_dir)
        .join("HiFiShifter")
        .join("plugin-content-v1")
}

/// Excludes clip name / channel index (the actual mono content distinguishes planes); shared
/// mix parameters are not synthesis input.
pub(crate) fn key(
    ctx: &ClipProcessContext<'_>,
    vocoder: &str,
    separator: Option<&str>,
) -> blake3::Hash {
    let mut hash = blake3::Hasher::new();
    hash.update(b"plugin-host-processor-pcm-v1");
    hash.update(&crate::synth_clip_cache::RENDER_PIPELINE_VERSION.to_le_bytes());
    hash.update(&(vocoder.len() as u64).to_le_bytes());
    hash.update(vocoder.as_bytes());
    if let Some(separator) = separator {
        hash.update(&(separator.len() as u64).to_le_bytes());
        hash.update(separator.as_bytes());
    } else {
        hash.update(&0_u64.to_le_bytes());
    }
    hash.update(&ctx.sample_rate.to_le_bytes());
    hash.update(&(ctx.out_frames as u64).to_le_bytes());
    for value in [
        ctx.clip_start_sec,
        ctx.seg_start_sec,
        ctx.seg_end_sec,
        ctx.frame_period_ms,
        ctx.playback_rate,
    ] {
        hash.update(&value.to_bits().to_le_bytes());
    }
    for values in [ctx.mono_pcm, ctx.pitch_edit, ctx.clip_midi] {
        hash.update(&(values.len() as u64).to_le_bytes());
        for value in values {
            hash.update(&value.to_bits().to_le_bytes());
        }
    }
    let mut curves = ctx
        .extra_curves
        .iter()
        .filter(|(name, _)| !matches!(name.as_str(), "volume" | "pan" | "dyn" | "hifigan_volume"))
        .collect::<Vec<_>>();
    curves.sort_by_key(|(name, _)| *name);
    hash.update(&(curves.len() as u64).to_le_bytes());
    for (name, values) in curves {
        hash.update(&(name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update(&(values.len() as u64).to_le_bytes());
        for value in values {
            hash.update(&value.to_bits().to_le_bytes());
        }
    }
    let mut params = ctx.extra_params.iter().collect::<Vec<_>>();
    params.sort_by_key(|(name, _)| *name);
    hash.update(&(params.len() as u64).to_le_bytes());
    for (name, value) in params {
        hash.update(&(name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update(&value.to_bits().to_le_bytes());
    }
    hash.finalize()
}

fn path_for(root: &Path, key: blake3::Hash) -> PathBuf {
    root.join(format!("{}.hfsara", key.to_hex()))
}
fn invalid() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid ARA PCM cache")
}

/// Validates the untrusted header, exact file size and full payload; chunked decoding avoids
/// a second whole-clip byte buffer.
fn read(path: &Path, key: blake3::Hash, rate: u32, frames: usize) -> std::io::Result<Vec<f32>> {
    let bytes = frames
        .checked_mul(4)
        .filter(|n| *n <= ENTRY_LIMIT)
        .ok_or_else(invalid)?;
    let mut file = File::open(path)?;
    if file.metadata()?.len() != HEADER as u64 + bytes as u64 {
        return Err(invalid());
    }
    let mut header = [0_u8; HEADER];
    file.read_exact(&mut header)?;
    if &header[..8] != MAGIC
        || u32::from_le_bytes(header[8..12].try_into().unwrap())
            != crate::synth_clip_cache::RENDER_PIPELINE_VERSION
        || u32::from_le_bytes(header[12..16].try_into().unwrap()) != rate
        || u64::from_le_bytes(header[16..24].try_into().unwrap()) != frames as u64
        || &header[24..56] != key.as_bytes()
        || header[88..].iter().any(|v| *v != 0)
    {
        return Err(invalid());
    }
    let mut out = Vec::with_capacity(frames);
    let mut hash = blake3::Hasher::new();
    let mut buffer = [0_u8; 32 * 1024];
    while out.len() < frames {
        let bytes = ((frames - out.len()) * 4).min(buffer.len());
        file.read_exact(&mut buffer[..bytes])?;
        hash.update(&buffer[..bytes]);
        for bits in buffer[..bytes].chunks_exact(4) {
            let value = f32::from_le_bytes(bits.try_into().unwrap());
            if !value.is_finite() {
                return Err(invalid());
            }
            out.push(value);
        }
    }
    if hash.finalize().as_bytes() != &header[56..88] || file.read(&mut buffer[..1])? != 0 {
        return Err(invalid());
    }
    Ok(out)
}

/// Deletes only corrupt files with the exact content key in this namespace; a missing cache
/// or a permission failure is not a product error.
pub(crate) fn load(key: blake3::Hash, rate: u32, frames: usize) -> Option<Vec<f32>> {
    if !HAS_DISK {
        return None;
    }
    let path = path_for(&root(), key);
    match read(&path, key, rate, frames) {
        Ok(out) => {
            HITS.fetch_add(1, Ordering::Relaxed);
            Some(out)
        }
        Err(error) => {
            if error.kind() == std::io::ErrorKind::InvalidData
                || error.kind() == std::io::ErrorKind::UnexpectedEof
            {
                let _ = fs::remove_file(&path);
                log::warn!("[ara-cache] corrupt entry rejected: {error}");
            }
            None
        }
    }
}

fn cache_entry_name(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "hfsara")
        && path
            .file_stem()
            .and_then(|p| p.to_str())
            .is_some_and(|stem| stem.len() == 64 && stem.bytes().all(|b| b.is_ascii_hexdigit()))
}
fn temporary_entry_name(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "tmp")
        && path
            .file_stem()
            .and_then(|p| p.to_str())
            .is_some_and(|stem| {
                stem.len() == 101
                    && stem.as_bytes()[64] == b'.'
                    && stem.as_bytes()[..64].iter().all(|b| b.is_ascii_hexdigit())
                    && uuid::Uuid::parse_str(&stem[65..]).is_ok()
            })
}
/// Evicts a single-level set of exact cache files by bytes; never deletes directories
/// recursively or touches other names / links / user assets.
fn prune(root: &Path, limit: u64) -> std::io::Result<()> {
    let mut entries = Vec::new();
    let mut total = 0_u64;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        if temporary_entry_name(&entry.path()) {
            if entry
                .metadata()?
                .modified()?
                .elapsed()
                .is_ok_and(|age| age.as_secs() > 3600)
            {
                let _ = fs::remove_file(entry.path());
            }
            continue;
        }
        if !cache_entry_name(&entry.path()) {
            continue;
        }
        let metadata = entry.metadata()?;
        total = total.saturating_add(metadata.len());
        entries.push((metadata.modified().ok(), metadata.len(), entry.path()));
    }
    entries.sort_by_key(|(time, _, _)| *time);
    for (_, bytes, path) in entries {
        if total <= limit {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(bytes);
        }
    }
    if total > limit {
        return Err(std::io::Error::other("ARA cache quota cannot be reclaimed"));
    }
    Ok(())
}

/// Bounded atomic write finishes on the worker without queueing a whole-clip clone; callers
/// reject cancelled / stale tasks before this entry.
fn write(root: &Path, key: blake3::Hash, rate: u32, pcm: &[f32]) -> std::io::Result<()> {
    if pcm
        .len()
        .checked_mul(4)
        .is_none_or(|bytes| bytes > ENTRY_LIMIT)
        || pcm.iter().any(|v| !v.is_finite())
    {
        return Err(invalid());
    }
    fs::create_dir_all(root)?;
    let mut digest = blake3::Hasher::new();
    for value in pcm {
        digest.update(&value.to_bits().to_le_bytes());
    }
    let mut header = [0_u8; HEADER];
    header[..8].copy_from_slice(MAGIC);
    header[8..12].copy_from_slice(&crate::synth_clip_cache::RENDER_PIPELINE_VERSION.to_le_bytes());
    header[12..16].copy_from_slice(&rate.to_le_bytes());
    header[16..24].copy_from_slice(&(pcm.len() as u64).to_le_bytes());
    header[24..56].copy_from_slice(key.as_bytes());
    header[56..88].copy_from_slice(digest.finalize().as_bytes());
    let path = path_for(root, key);
    let temporary = root.join(format!("{}.{}.tmp", key.to_hex(), uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(&header)?;
        let mut buffer = [0_u8; 32 * 1024];
        for values in pcm.chunks(buffer.len() / 4) {
            for (bytes, value) in buffer.chunks_exact_mut(4).zip(values) {
                bytes.copy_from_slice(&value.to_bits().to_le_bytes());
            }
            file.write_all(&buffer[..values.len() * 4])?;
        }
        file.flush()?;
        drop(file);
        fs::rename(&temporary, &path)?;
        prune(root, DISK_LIMIT)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Whether a synthesized output is not worth caching: all-zero output is almost always
/// "silence rendered because F0 was unavailable", and caching it would pin a bad result.
fn is_unworthy_output(pcm: &[f32]) -> bool {
    !pcm.is_empty() && pcm.iter().all(|value| *value == 0.0)
}

pub(crate) fn store(key: blake3::Hash, rate: u32, pcm: &[f32]) {
    if !HAS_DISK {
        return;
    }
    if is_unworthy_output(pcm) {
        crate::log_limiter::emit_limited_key(
            log::Level::Warn,
            "ara.cache.silent-output",
            format_args!(
                "[ara-cache] refusing to store an all-zero synthesis output ({} frames); \
                 a silent render is almost always a missing-F0 artifact, not real silence",
                pcm.len()
            ),
        );
        return;
    }
    let _maintenance = MAINTENANCE.lock_or_recover();
    match write(&root(), key, rate, pcm) {
        Ok(()) => {
            STORES.fetch_add(1, Ordering::Relaxed);
        }
        Err(error) => log::warn!("[ara-cache] write skipped: {error}"),
    }
}
/// Non-realtime diagnostic stats; no model session smoke test, not a native host acceptance.
pub fn stats() -> (u64, u64) {
    (HITS.load(Ordering::Relaxed), STORES.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests;
