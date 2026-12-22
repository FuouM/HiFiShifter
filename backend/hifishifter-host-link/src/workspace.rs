//! Reading and writing the workspace directory: one handoff is a set of files, the two sides write
//! different files (never the same one), audio is content-addressed WAV and the digest covers
//! samples.
//!
//! Design notes: docs/backend/hifishifter-host-link/workspace.md

use crate::{
    EditManifest, LinkManifest, LinkStatus, SourceEntry, AUDIO_DIR, MANIFEST_FILE, OPEN_MARK,
    TMP_DIR,
};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// In-process atomic sequence number of temporary file names: a millisecond timestamp alone
/// collides, and two threads creating the same temp file would truncate each other (`Relaxed`
/// suffices, only uniqueness is needed).
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Age threshold of the `.tmp` sweep; the margin avoids deleting a file another process is writing.
const TEMP_SWEEP_AGE: std::time::Duration = std::time::Duration::from_secs(60 * 60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioRef {
    pub file: String,
    pub blake3: String,
    pub bytes: u64,
}

#[derive(Clone, Debug)]
pub struct LoadedAudio {
    pub sample_rate: u32,
    pub planes: Vec<Vec<f32>>,
}

/// One workspace directory. It is **only a path**: no handle, no cached content, no assumption that
/// the other side is alive; it stays valid after the producer process exits.
#[derive(Clone, Debug)]
pub struct Workspace {
    root: PathBuf,
}

impl Workspace {
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn manifest_path(&self) -> PathBuf {
        self.root.join(MANIFEST_FILE)
    }

    pub fn edit_path(&self) -> PathBuf {
        self.root.join(crate::EDIT_FILE)
    }

    pub fn status_path(&self) -> PathBuf {
        self.root.join(crate::STATUS_FILE)
    }

    pub fn audio_dir(&self) -> PathBuf {
        self.root.join(AUDIO_DIR)
    }

    fn temp_dir(&self) -> PathBuf {
        self.root.join(TMP_DIR)
    }

    /// Whether this directory **looks like** a workspace. Only the manifest is checked: it is the
    /// completion marker of the outbound leg.
    pub fn looks_like_workspace(&self) -> bool {
        self.manifest_path().is_file()
    }

    /// Reads the manifest and runs the structure self-check.
    pub fn read_manifest(&self) -> Result<LinkManifest, String> {
        let path = self.manifest_path();
        let bytes = std::fs::read(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let manifest: LinkManifest = serde_json::from_slice(&bytes)
            .map_err(|error| format!("{} is not a link manifest: {error}", path.display()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Writes the manifest. **Must be written last**: its appearance signals the outbound leg is
    /// complete.
    pub fn write_manifest(&self, manifest: &LinkManifest) -> Result<(), String> {
        manifest.validate()?;
        self.prepare()?;
        self.write_json_atomic(&self.manifest_path(), manifest)
    }

    pub fn read_edit(&self) -> Result<EditManifest, String> {
        let path = self.edit_path();
        let bytes = std::fs::read(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let edit: EditManifest = serde_json::from_slice(&bytes)
            .map_err(|error| format!("{} is not an edit manifest: {error}", path.display()))?;
        edit.validate()?;
        Ok(edit)
    }

    /// Writes the edit payload (consumer side). Visible after an atomic rename, so the producer
    /// never reads half a file.
    pub fn write_edit(&self, edit: &EditManifest) -> Result<(), String> {
        edit.validate()?;
        self.prepare()?;
        self.write_json_atomic(&self.edit_path(), edit)
    }

    /// Last-modified time of the edit payload (milliseconds); the producer uses it to decide "is
    /// there a new edit" (one `metadata` call on a known path is the cheapest criterion).
    pub fn edit_stamp_ms(&self) -> Option<u64> {
        self.stamp_ms(&self.edit_path())
    }

    pub fn manifest_stamp_ms(&self) -> Option<u64> {
        self.stamp_ms(&self.manifest_path())
    }

    fn stamp_ms(&self, path: &Path) -> Option<u64> {
        let modified = std::fs::metadata(path).ok()?.modified().ok()?;
        let since = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some(since.as_millis() as u64)
    }

    pub fn read_status(&self) -> Option<LinkStatus> {
        let bytes = std::fs::read(self.status_path()).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Writes the status (producer side). Success and refusal are equally visible.
    pub fn write_status(&self, status: &LinkStatus) -> Result<(), String> {
        self.prepare()?;
        self.write_json_atomic(&self.status_path(), status)
    }

    /// Writes one source audio into the workspace and returns the relative path and the content
    /// digest. Named by content, so unchanged sources are skipped on re-export. The file name
    /// `source-{digest}.wav` is **byte-identical** with the kernel's `host_pcm::materialize`, so
    /// import copies no audio; the byte order of the digest is part of the contract, see
    /// [`audio_digest`].
    pub fn write_audio(
        &self,
        key: &str,
        sample_rate: u32,
        planes: &[Vec<f32>],
    ) -> Result<AudioRef, String> {
        if planes.is_empty() || sample_rate == 0 {
            return Err("audio needs a sample rate and at least one channel".into());
        }
        let frames = planes[0].len();
        if planes.iter().any(|plane| plane.len() != frames) {
            return Err("audio planes are ragged".into());
        }
        let digest = audio_digest(key, sample_rate, planes);
        let name = format!("source-{digest}.wav");
        let relative = format!("{AUDIO_DIR}/{name}");
        let target = self.root.join(&relative);
        self.prepare()?;
        std::fs::create_dir_all(self.audio_dir()).map_err(|error| error.to_string())?;
        // A hit on an existing file skips the write: the whole point of content addressing.
        let bytes = if target.is_file() {
            std::fs::metadata(&target).map_err(|e| e.to_string())?.len()
        } else {
            let encoded = encode_wav(sample_rate, planes)?;
            let length = encoded.len() as u64;
            self.write_bytes_atomic(&target, &encoded)?;
            length
        };
        Ok(AudioRef {
            file: relative,
            blake3: digest,
            bytes,
        })
    }

    /// Reads and **verifies** one source audio. The digest check is required because the path is
    /// mutable: otherwise "reading some other audio" is silent and gets stored in the project.
    pub fn read_audio(&self, entry: &SourceEntry) -> Result<LoadedAudio, String> {
        self.read_audio_bounded(entry, u64::MAX)
    }

    /// A read with a size limit: an oversized file brings **not one byte into memory**. The
    /// manifest is untrusted input, so the stat-ed size (and the declared `bytes`) is compared
    /// before anything is read.
    pub fn read_audio_bounded(
        &self,
        entry: &SourceEntry,
        max_bytes: u64,
    ) -> Result<LoadedAudio, String> {
        let file = entry
            .file
            .as_deref()
            .ok_or_else(|| format!("source {} names no file", entry.key))?;
        let Some(path) = self.resolve_source(file) else {
            return Err(format!(
                "source {} points outside the workspace: {file}",
                entry.key
            ));
        };
        let file_len = std::fs::metadata(&path)
            .map_err(|error| format!("cannot stat {}: {error}", path.display()))?
            .len();
        if let Some(expected) = entry.bytes {
            if file_len != expected {
                return Err(format!(
                    "audio at {} is {file_len} bytes but its manifest entry declares {expected}; refusing to read it",
                    path.display()
                ));
            }
        }
        if file_len > max_bytes {
            return Err(format!(
                "audio at {} is {file_len} bytes, over the {max_bytes} byte limit; refusing to read it",
                path.display()
            ));
        }
        let bytes = std::fs::read(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let loaded = decode_wav(&bytes)
            .map_err(|error| format!("{} is not readable float WAV: {error}", path.display()))?;
        if let Some(expected) = entry.blake3.as_deref() {
            let actual = audio_digest(&entry.key, loaded.sample_rate, &loaded.planes);
            if actual != expected {
                return Err(format!(
                    "audio at {} does not match its digest; refusing to import it",
                    path.display()
                ));
            }
        }
        Ok(loaded)
    }

    /// Resolves a relative path of the manifest to an absolute one; an absolute path is returned
    /// unchanged (used by `extern`).
    pub fn resolve(&self, file: &str) -> PathBuf {
        let as_path = Path::new(file);
        if as_path.is_absolute() {
            as_path.to_path_buf()
        } else {
            self.root.join(as_path)
        }
    }

    /// Resolution used when reading sources: absolute paths stay (`extern` is part of the design),
    /// but **relative paths** must not contain `..`, since the manifest `file` is written by the
    /// producer and the workspace may come from a downloaded zip. Absolute paths are deliberate and
    /// not blocked here.
    fn resolve_source(&self, file: &str) -> Option<PathBuf> {
        let as_path = Path::new(file);
        if as_path.is_absolute() {
            return Some(as_path.to_path_buf());
        }
        if as_path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            return None;
        }
        Some(self.root.join(as_path))
    }

    fn prepare(&self) -> Result<(), String> {
        std::fs::create_dir_all(&self.root).map_err(|error| error.to_string())?;
        std::fs::create_dir_all(self.temp_dir()).map_err(|error| error.to_string())?;
        self.sweep_temp_dir();
        Ok(())
    }

    /// Sweeps orphan temporary files left in `.tmp` by mtime: a process killed between the write
    /// and the rename in [`Self::write_bytes_atomic`] leaves an orphan (possibly a full-size WAV).
    fn sweep_temp_dir(&self) {
        let Ok(entries) = std::fs::read_dir(self.temp_dir()) else {
            return;
        };
        let cutoff = std::time::SystemTime::now()
            .checked_sub(TEMP_SWEEP_AGE)
            .unwrap_or(std::time::UNIX_EPOCH);
        for entry in entries.flatten() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            if metadata
                .modified()
                .ok()
                .is_some_and(|modified| modified < cutoff)
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    fn write_json_atomic<T: serde::Serialize>(&self, path: &Path, value: &T) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?;
        self.write_bytes_atomic(path, &bytes)
    }

    /// Writes a temporary file first, then renames: the other side may be reading the target, and a
    /// rename inside one directory is atomic, so a reader sees either the old or the new one.
    fn write_bytes_atomic(&self, path: &Path, bytes: &[u8]) -> Result<(), String> {
        let temp = self.temp_dir().join(format!(
            "{}.{}.{}.{}",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("link"),
            std::process::id(),
            crate::now_ms(),
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        {
            let mut file = std::fs::File::create(&temp).map_err(|error| error.to_string())?;
            file.write_all(bytes).map_err(|error| error.to_string())?;
            // Flush to disk before renaming: a rename is a metadata operation, and without flushing
            // the data a power loss may leave an empty new file.
            file.sync_all().map_err(|error| error.to_string())?;
        }
        std::fs::rename(&temp, path).map_err(|error| {
            let _ = std::fs::remove_file(&temp);
            error.to_string()
        })
    }
}

// ─── Workspace discovery ──────────────────────────────────────────────────────

/// Scans the first-level subdirectories of a root directory and returns the workspaces among them.
/// Scanning, not a heartbeat: a workspace is a fact on disk and needs no heartbeat.
pub fn workspaces_under(root: &Path) -> Vec<Workspace> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found: Vec<Workspace> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| Workspace::at(entry.path()))
        .filter(Workspace::looks_like_workspace)
        .collect();
    found.sort_by_key(|workspace| std::cmp::Reverse(workspace.manifest_stamp_ms().unwrap_or(0)));
    found
}

/// The default workspace root (user visible, backup-able, copyable). Not `%TEMP%`: a workspace is a
/// user asset that must outlive the host.
pub fn default_root() -> Option<PathBuf> {
    if let Some(root) = std::env::var_os("HIFISHIFTER_LINK_DIR") {
        return Some(PathBuf::from(root));
    }
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
    }?;
    Some(base.join("HiFiShifter/links"))
}

// ─── Open mark (one workspace never opens two editor windows) ─────────────────

/// Content of the open mark, used only to tell the user **who** already has it open.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct OpenMark {
    pub pid: u32,
    pub since_unix_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// The mark held while a workspace is open; on `Drop` it deletes **the copy it wrote itself**.
/// The content is compared before release because the mark may have been taken over.
#[derive(Debug)]
pub struct WorkspaceLock {
    path: PathBuf,
    written: Vec<u8>,
}

impl WorkspaceLock {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for WorkspaceLock {
    fn drop(&mut self) {
        if std::fs::read(&self.path).is_ok_and(|current| current == self.written) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl Workspace {
    /// The mark that is already open (if present and not expired).
    pub fn open_mark(&self, stale_after_ms: u64) -> Option<OpenMark> {
        let mark: OpenMark =
            serde_json::from_slice(&std::fs::read(self.open_mark_path()).ok()?).ok()?;
        let age = crate::now_ms().saturating_sub(mark.since_unix_ms);
        if age > stale_after_ms {
            None
        } else {
            Some(mark)
        }
    }

    pub fn open_mark_path(&self) -> PathBuf {
        self.root.join(OPEN_MARK)
    }

    /// Takes the open mark: exclusive create (`create_new`), with expiry judged by age and not by
    /// pid liveness (platform-specific and unreliable under sandboxes); 12 hours by default.
    pub fn acquire_open_mark(
        &self,
        label: Option<&str>,
        stale_after_ms: u64,
    ) -> Result<WorkspaceLock, String> {
        self.prepare()?;
        let path = self.open_mark_path();
        for attempt in 0..2 {
            let mark = OpenMark {
                pid: std::process::id(),
                since_unix_ms: crate::now_ms(),
                label: label.map(str::to_string),
            };
            let bytes = serde_json::to_vec(&mark).map_err(|error| error.to_string())?;
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    file.write_all(&bytes).map_err(|error| error.to_string())?;
                    return Ok(WorkspaceLock {
                        path,
                        written: bytes,
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    if attempt > 0 {
                        return Err(format!("open mark at {} is held", path.display()));
                    }
                    // Expired: take over; not expired: refuse honestly and tell the caller the
                    // holder. The bytes read are kept as the credential for "verify then delete".
                    let Some(observed) = std::fs::read(&path).ok() else {
                        return Err(format!("open mark at {} is held", path.display()));
                    };
                    let mark: Option<OpenMark> = serde_json::from_slice(&observed).ok();
                    let stale = mark.as_ref().is_none_or(|mark| {
                        crate::now_ms().saturating_sub(mark.since_unix_ms) > stale_after_ms
                    });
                    if !stale {
                        let holder = mark
                            .map(|mark| format!("pid {}", mark.pid))
                            .unwrap_or_else(|| "another window".into());
                        return Err(format!("already open by {holder}"));
                    }
                    // Verify before deleting, never unconditionally (race: two processes read the
                    // same expired mark): re-read, and the content must still be the same expired
                    // mark we observed; if it changed, go back to the loop, where `create_new`
                    // fails with `AlreadyExists` and honestly reports "someone got there first".
                    match std::fs::read(&path) {
                        Ok(current) if current == observed => {
                            let _ = std::fs::remove_file(&path);
                        }
                        _ => return Err(format!("open mark at {} is held", path.display())),
                    }
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        Err(format!("cannot take the open mark at {}", path.display()))
    }
}

// ─── WAV encoding and decoding ────────────────────────────────────────────────

/// Audio content digest: covers the source key, sample rate, channel count and **the bit pattern
/// of every sample**.
///
/// The byte order is a contract: the output is the file name and must be **byte-identical** with
/// the fingerprint in `host_pcm::materialize_with_byte_limit`: `persistent_id`, `sample_rate` (u32
/// LE), `planes.len()` (**u64** LE), then every sample in plane order (f32 LE). Changing any of
/// them makes every import copy one more audio file.
fn audio_digest(key: &str, sample_rate: u32, planes: &[Vec<f32>]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(key.as_bytes());
    hasher.update(&sample_rate.to_le_bytes());
    hasher.update(&(planes.len() as u64).to_le_bytes());
    for plane in planes {
        for sample in plane {
            hasher.update(&sample.to_le_bytes());
        }
    }
    hasher.finalize().to_hex().to_string()
}

fn encode_wav(sample_rate: u32, planes: &[Vec<f32>]) -> Result<Vec<u8>, String> {
    // Compare before converting: `as u16` silently truncates (65536 channels would fold to 0);
    // pinning the upper bound first keeps the conversion meaningful.
    if planes.len() > u16::MAX as usize {
        return Err("too many channels".into());
    }
    let channels = planes.len() as u16;
    let spec = hound::WavSpec {
        channels,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut buffer = std::io::Cursor::new(Vec::new());
    {
        let mut writer = hound::WavWriter::new(&mut buffer, spec).map_err(|e| e.to_string())?;
        let frames = planes[0].len();
        for frame in 0..frames {
            for plane in planes {
                writer
                    .write_sample(plane[frame])
                    .map_err(|e| e.to_string())?;
            }
        }
        writer.finalize().map_err(|e| e.to_string())?;
    }
    Ok(buffer.into_inner())
}

fn decode_wav(bytes: &[u8]) -> Result<LoadedAudio, String> {
    let mut reader =
        hound::WavReader::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    if spec.sample_format != hound::SampleFormat::Float || spec.bits_per_sample != 32 {
        return Err(format!(
            "expected 32-bit float, found {}-bit {:?}",
            spec.bits_per_sample, spec.sample_format
        ));
    }
    let channels = spec.channels as usize;
    if channels == 0 {
        return Err("WAV declares no channels".into());
    }
    let samples: Vec<f32> = reader
        .samples::<f32>()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    if !samples.len().is_multiple_of(channels) {
        return Err("WAV sample count is not a whole number of frames".into());
    }
    let frames = samples.len() / channels;
    let mut planes = vec![Vec::with_capacity(frames); channels];
    for frame in 0..frames {
        for (channel, plane) in planes.iter_mut().enumerate() {
            plane.push(samples[frame * channels + channel]);
        }
    }
    Ok(LoadedAudio {
        // Trust the header, not the declared value (same discipline as `host_pcm::load_pcm_file`):
        // the header is a fact, the manifest's `sample_rate` a declaration that may be stale.
        sample_rate: spec.sample_rate,
        planes,
    })
}

#[cfg(test)]
mod tests;
