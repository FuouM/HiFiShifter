use hifishifter_kernel::error_code::ErrorCode;
use hifishifter_kernel::search::{
    match_translit, translit, MatchInfo, MatchOptions, Query, SearchMode, SearchOptions,
    TranslitOptions, MAX_DIR_RESULTS,
};
use std::cmp::Ordering;
use std::path::Path;

#[derive(serde::Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub extension: Option<String>,
    pub modified_time: Option<f64>,
    /// Search match explanation (search path only; `None` for directory listings). Tells the
    /// user why a transliteration match appeared (e.g. typing `zge` matching a pinyin name).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_info: Option<MatchInfo>,
}

#[derive(serde::Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct AudioFileInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_sec: f64,
    pub total_frames: u64,
}

#[derive(serde::Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct AudioPreviewData {
    pub sample_rate: u32,
    pub channels: u16,
    pub pcm_base64: String,
}

/// "Computer" virtual path: the frontend's level above drive roots (Windows "This PC").
///
/// Must match `FILE_BROWSER_COMPUTER_PATH` in the frontend `fileBrowserSlice.ts` exactly: it
/// is a cross-process sentinel, not a real path on disk.
pub(crate) const COMPUTER_VIRTUAL_PATH: &str =
    hifishifter_kernel::folder_scan::VIRTUAL_COMPUTER_PATH;

/// Directory-scan options and output types reuse the kernel's (the ARA plugin shares the
/// command; two definitions would let one response shape drift between processes).
pub(crate) use hifishifter_kernel::folder_scan::{
    collect_folder_media, is_hidden_entry, CollectFolderMediaOptions, FolderMediaScan,
};

#[derive(serde::Deserialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ListDirectoryOptions {
    /// Whether to list hidden entries. Default off (like the system file manager).
    #[serde(default)]
    pub include_hidden: bool,
}

#[derive(serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PathStat {
    pub path: String,
    pub exists: bool,
    pub is_dir: bool,
}

/// List the files and subdirectories of a directory.
pub(crate) fn list_directory(
    dir_path: String,
    options: Option<ListDirectoryOptions>,
) -> Result<Vec<FileEntry>, String> {
    if dir_path == COMPUTER_VIRTUAL_PATH {
        return list_logical_drives();
    }
    let include_hidden = options.unwrap_or_default().include_hidden;
    let path = Path::new(&dir_path);
    if !path.is_dir() {
        return Err(format!("Not a directory: {}", dir_path));
    }

    let mut entries = Vec::new();
    let read_dir = std::fs::read_dir(path).map_err(|e| e.to_string())?;

    for entry in read_dir {
        let entry = entry.map_err(|e| e.to_string())?;
        let metadata = entry.metadata().map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();

        if !include_hidden && is_hidden_entry(&metadata, &name) {
            continue;
        }

        let is_dir = metadata.is_dir();
        let size = if is_dir { None } else { Some(metadata.len()) };
        let extension = if is_dir {
            None
        } else {
            entry
                .path()
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_lowercase())
        };
        let modified_time = metadata.modified().ok().and_then(|t| {
            t.duration_since(std::time::UNIX_EPOCH)
                .ok()
                .map(|d| d.as_secs_f64())
        });

        entries.push(FileEntry {
            name,
            path: entry.path().to_string_lossy().into_owned(),
            is_dir,
            size,
            extension,
            modified_time,
            match_info: None,
        });
    }

    entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });

    Ok(entries)
}

// ===================== write operations (create / rename / delete) =====================

/// Validate a user-entered file/directory name. Checked explicitly (not left to the
/// filesystem) so errors are readable and path separators cannot turn a rename into a move.
fn validate_entry_name(name: &str) -> Result<&str, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(ErrorCode::EmptyName.code().to_string());
    }
    if trimmed == "." || trimmed == ".." {
        return Err(ErrorCode::InvalidName.code().to_string());
    }
    // Path separators and Windows-illegal characters; `/` and `\` must be blocked or a rename
    // becomes a move.
    if trimmed.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) || trimmed.contains('\0') {
        return Err(ErrorCode::InvalidName.code().to_string());
    }
    let stem = trimmed.split('.').next().unwrap_or(trimmed);
    let upper = stem.to_ascii_uppercase();
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&upper.as_str()) {
        return Err(ErrorCode::InvalidName.code().to_string());
    }
    // Trailing dots/spaces are silently dropped on Windows, giving a wrong final name.
    if trimmed.ends_with('.') || trimmed.ends_with(' ') {
        return Err(ErrorCode::InvalidName.code().to_string());
    }
    Ok(trimmed)
}

/// Directories owned by the app (config / logs / render cache / temp). Meaningless to the
/// user and deleting them breaks the app, yet they often sit next to browsed paths
/// (portable build, beside the exe).
fn app_owned_dirs(config_dir: Option<&Path>) -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Some(dir) = config_dir {
        dirs.push(dir.to_path_buf());
    }
    if let Some(dir) = crate::logging::log_dir() {
        dirs.push(dir.to_path_buf());
    }
    dirs.push(hifishifter_kernel::render_cache::current_dir());
    dirs.push(std::env::temp_dir().join("hifishifter"));
    dirs
}

pub(crate) fn is_inside_app_dirs(path: &Path, config_dir: Option<&Path>) -> bool {
    let target = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    for candidate in app_owned_dirs(config_dir) {
        let dir = candidate.canonicalize().unwrap_or(candidate);
        if target.starts_with(&dir) {
            return true;
        }
    }
    false
}

pub(crate) fn create_directory(
    parent_dir: String,
    name: String,
    config_dir: Option<&Path>,
) -> Result<String, String> {
    if parent_dir == COMPUTER_VIRTUAL_PATH {
        return Err(ErrorCode::VirtualPath.code().to_string());
    }
    let name = validate_entry_name(&name)?;
    let parent = Path::new(&parent_dir);
    if !parent.is_dir() {
        return Err(format!("Not a directory: {}", parent_dir));
    }
    if is_inside_app_dirs(parent, config_dir) {
        return Err(ErrorCode::ProtectedPath.code().to_string());
    }
    let target = parent.join(name);
    if target.exists() {
        return Err(ErrorCode::NameExists.code().to_string());
    }
    std::fs::create_dir(&target).map_err(|e| e.to_string())?;
    Ok(target.to_string_lossy().into_owned())
}

pub(crate) fn rename_path(
    path: String,
    new_name: String,
    config_dir: Option<&Path>,
) -> Result<String, String> {
    let source = Path::new(&path);
    if !source.exists() {
        return Err(ErrorCode::NotFound.code().to_string());
    }
    if is_inside_app_dirs(source, config_dir) {
        return Err(ErrorCode::ProtectedPath.code().to_string());
    }
    let new_name = validate_entry_name(&new_name)?;
    let parent = source
        .parent()
        .ok_or_else(|| "cannot rename a root path".to_string())?;
    let target = parent.join(new_name);
    if target == source {
        // Name unchanged: treat as success (a case-only change is the same name on Windows).
        return Ok(path);
    }
    if target.exists() {
        return Err(ErrorCode::NameExists.code().to_string());
    }
    std::fs::rename(source, &target).map_err(|e| e.to_string())?;
    Ok(target.to_string_lossy().into_owned())
}

/// Move paths to the system recycle bin / trash. Recycling is the default because deleted
/// **user material** is outside the app's undo stack; permanent deletion needs an explicit
/// `permanent: true` (frontend Shift+Delete). The `trash` crate hides the platform differences.
pub(crate) fn delete_paths(
    paths: Vec<String>,
    permanent: bool,
    config_dir: Option<&Path>,
) -> serde_json::Value {
    let mut deleted = 0usize;
    let mut errors: Vec<String> = Vec::new();

    for raw in paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == COMPUTER_VIRTUAL_PATH {
            continue;
        }
        let path = Path::new(trimmed);
        if !path.exists() {
            errors.push(format!("not found: {trimmed}"));
            continue;
        }
        if is_inside_app_dirs(path, config_dir) {
            errors.push(format!("protected path: {trimmed}"));
            continue;
        }
        // Goes through the convergence layer: `trash` only covers the three desktop platforms and
        // mobile has no programmable recycle bin, so the layer degrades to permanent deletion
        // with a warn. UI wording comes from `platform::trash::is_recoverable()`.
        let result = if permanent {
            if path.is_dir() {
                std::fs::remove_dir_all(path)
            } else {
                std::fs::remove_file(path)
            }
        } else {
            crate::platform::trash::delete(path)
        };
        match result {
            Ok(()) => deleted += 1,
            Err(e) => errors.push(format!("{trimmed}: {e}")),
        }
    }

    if errors.is_empty() {
        serde_json::json!({ "ok": true, "deleted": deleted })
    } else {
        serde_json::json!({ "ok": false, "deleted": deleted, "error": errors.join("; ") })
    }
}

/// List all logical drives (the content of the "Computer" virtual level).
///
/// Windows uses `GetLogicalDriveStringsW`, which **only reads system volume info and never
/// touches the disks** (disconnected network drives are listed too, like Explorer; probing each
/// would hang on dead network paths). Elsewhere there is no such level and the list is empty.
#[cfg(windows)]
fn list_logical_drives() -> Result<Vec<FileEntry>, String> {
    use windows::Win32::Storage::FileSystem::GetLogicalDriveStringsW;

    // Each drive root is a 4-u16 string plus a NUL separator; 26 letters plus the trailing
    // double NUL fit.
    let mut buffer = [0u16; 26 * 4 + 1];
    // SAFETY: the buffer is passed as a writable slice; the function only fills it, keeps no
    // pointer and returns the written length.
    let len = unsafe { GetLogicalDriveStringsW(Some(&mut buffer)) } as usize;
    if len == 0 {
        return Err("Failed to enumerate logical drives".to_string());
    }
    let len = len.min(buffer.len());

    let mut entries = Vec::new();
    let mut start = 0;
    while start < len && buffer[start] != 0 {
        let end = buffer[start..len]
            .iter()
            .position(|&c| c == 0)
            .map(|p| start + p)
            .unwrap_or(len);
        let root: String = String::from_utf16_lossy(&buffer[start..end]);
        // `name` drops the trailing backslash (shown like Explorer's "This PC" list); `path` must
        // keep it: `Path::is_dir()` on a bare drive letter depends on the process's current
        // directory and would not resolve to the drive root.
        let path = root;
        entries.push(FileEntry {
            name: path.trim_end_matches('\\').to_string(),
            path,
            is_dir: true,
            size: None,
            extension: None,
            modified_time: None,
            match_info: None,
        });
        start = end + 1;
    }

    Ok(entries)
}

#[cfg(not(windows))]
fn list_logical_drives() -> Result<Vec<FileEntry>, String> {
    Ok(Vec::new())
}

struct Scored {
    score: u8,
    name_lower: String,
    entry: FileEntry,
}

impl PartialEq for Scored {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Scored {}
impl PartialOrd for Scored {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// "Greater" sorts first: higher score, then name (case-insensitive), then path. Paths are
/// unique within a tree, so the order is total and reproducible.
impl Ord for Scored {
    fn cmp(&self, other: &Self) -> Ordering {
        self.score
            .cmp(&other.score)
            .then_with(|| other.name_lower.cmp(&self.name_lower))
            .then_with(|| other.entry.path.cmp(&self.entry.path))
    }
}

/// Matcher of a file name against the query. Three states instead of one function: "off" must
/// run the legacy code path itself (`to_lowercase().contains()`), not whatever the
/// transliteration implementation degrades to, which could drift silently.
enum NameMatcher {
    /// Empty query: no filtering.
    All,
    /// `mode = off`: lowercase substring matching, byte-identical to before transliteration.
    Legacy { query_lower: String },
    Translit {
        query: Query,
        mode: SearchMode,
        opts: TranslitOptions,
    },
}

impl NameMatcher {
    fn new(raw_query: &str, options: &MatchOptions) -> Self {
        let trimmed = raw_query.trim();
        if trimmed.is_empty() {
            return Self::All;
        }
        if options.mode == SearchMode::Off {
            return Self::Legacy {
                query_lower: raw_query.to_lowercase(),
            };
        }
        Self::Translit {
            query: Query::new(trimmed, options),
            mode: options.mode,
            opts: options.translit,
        }
    }

    /// Returns `(tier score, match explanation)` on a hit.
    fn score(&self, stem: &str) -> Option<(u8, Option<MatchInfo>)> {
        match self {
            Self::All => Some((0, None)),
            Self::Legacy { query_lower } => stem
                .to_lowercase()
                .contains(query_lower.as_str())
                .then_some((hifishifter_kernel::search::SCORE_LITERAL, None)),
            Self::Translit { query, mode, opts } => {
                let forms = translit(stem, opts);
                match_translit(&forms, query, *mode).map(|info| (info.score, Some(info)))
            }
        }
    }
}

/// Oversampling factor of hits: see the comment in `search_files_recursive`.
const SEARCH_OVERSCAN: usize = 4;

/// Recursively search files (optionally directories) under a directory.
///
/// Matches the file-name stem (extension ignored); without `options` or with `mode = off` it
/// behaves as before transliteration (lowercase substring, name order). Directory and file
/// results use **separate channels**: directories do not take part in file oversampling or the
/// `max_results` cut (see [`MAX_DIR_RESULTS`]), or a tree with hundreds of subdirectories would
/// crowd out the files the user is searching for.
pub(crate) fn search_files_recursive(
    dir_path: String,
    query: String,
    options: Option<SearchOptions>,
) -> Result<Vec<FileEntry>, String> {
    let path = Path::new(&dir_path);
    if !path.is_dir() {
        return Err(format!("Not a directory: {}", dir_path));
    }

    let options = options.unwrap_or_default();
    let match_options = options.match_options();
    let max = options.max_results();
    let matcher = NameMatcher::new(&query, &match_options);

    // Collect several times more, then truncate: stopping at the 500th hit would make the result
    // depend on traversal order. The stop threshold is 4x the cap (cost stays bounded), then the
    // top N by relevance are kept.
    let mut collector = SearchCollector {
        matcher: &matcher,
        files: Vec::new(),
        dirs: Vec::new(),
        file_stop_at: max.saturating_mul(SEARCH_OVERSCAN),
        dir_stop_at: MAX_DIR_RESULTS,
        // Traversal budget = 4x the file stop threshold (default cap 500 gives 8000 entries).
        //
        // The budget is required: once the file channel is full the walk continues for the
        // directory channel (so a directory-name search is not cut short by file hits); without a
        // cap, searching a nearly nonexistent directory name in a huge tree degrades into a
        // **whole-tree walk**. The budget scales with the result size.
        visit_budget: max
            .saturating_mul(SEARCH_OVERSCAN)
            .saturating_mul(SEARCH_OVERSCAN),
        visits: 0,
        include_dirs: options.include_dirs(),
        include_hidden: options.include_hidden(),
    };
    let mut visited = std::collections::HashSet::new();
    collect_matching_files(path, &mut collector, &mut visited, 0);

    collector.files.sort_by(|a, b| b.cmp(a));
    collector.files.truncate(max);
    collector.dirs.sort_by(|a, b| b.cmp(a));
    collector.dirs.truncate(MAX_DIR_RESULTS);

    // Directories before files: matches the file browser's `foldersFirst` default and keeps
    // "jump to a subdirectory" at the top.
    let mut out: Vec<FileEntry> = Vec::with_capacity(collector.dirs.len() + collector.files.len());
    out.extend(collector.dirs.into_iter().map(|scored| scored.entry));
    out.extend(collector.files.into_iter().map(|scored| scored.entry));
    Ok(out)
}

const MAX_SEARCH_DEPTH: usize = 32;

/// Collector of the search walk: one channel for files, one for directories. The two share one
/// structure because the **walk must be a single pass**; two passes would each keep their own
/// `visited` set for junction-loop protection and walk the same physical tree twice.
struct SearchCollector<'a> {
    matcher: &'a NameMatcher,
    files: Vec<Scored>,
    dirs: Vec<Scored>,
    file_stop_at: usize,
    dir_stop_at: usize,
    /// Cap on directory entries inspected (see the comment in `search_files_recursive`).
    visit_budget: usize,
    visits: usize,
    include_dirs: bool,
    include_hidden: bool,
}

impl SearchCollector<'_> {
    /// The budget is an upper bound only: with `include_dirs` false (quick search etc.) the walk
    /// stops as soon as the file channel is full.
    fn saturated(&self) -> bool {
        if self.visits >= self.visit_budget {
            return true;
        }
        self.files.len() >= self.file_stop_at
            && (!self.include_dirs || self.dirs.len() >= self.dir_stop_at)
    }
}

fn collect_matching_files(
    dir: &Path,
    collector: &mut SearchCollector<'_>,
    visited: &mut std::collections::HashSet<std::path::PathBuf>,
    depth: usize,
) {
    if collector.saturated() || depth >= MAX_SEARCH_DEPTH {
        return;
    }
    // Loop guard: junction/symlink loops would overflow the stack; canonicalize normalizes
    // different spellings/links of one physical directory.
    let Ok(dir_key) = dir.canonicalize() else {
        return;
    };
    if !visited.insert(dir_key) {
        return;
    }
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };
    // Copy the reference (`&NameMatcher` is Copy) so `collector.dirs.push` below can take
    // `&mut collector` without conflict.
    let matcher = collector.matcher;
    for entry in read_dir.flatten() {
        if collector.saturated() {
            break;
        }
        collector.visits += 1;
        // file_type() does not follow symlinks/junctions, so link directories are not entered.
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        // Fetch metadata once: hidden check (Windows file attributes), size and mtime need it.
        let metadata = entry.metadata().ok();
        if !collector.include_hidden {
            let hidden = match metadata.as_ref() {
                Some(meta) => is_hidden_entry(meta, &name),
                // Without metadata fall back to the leading-dot rule (as non-Windows
                // is_hidden_entry does).
                None => name.starts_with('.'),
            };
            if hidden {
                continue;
            }
        }
        let modified_time = metadata.as_ref().and_then(|m| {
            m.modified().ok().and_then(|t| {
                t.duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .map(|d| d.as_secs_f64())
            })
        });
        let path = entry.path();
        if file_type.is_dir() {
            // Directories match the **full name**, not the stem: a directory has no extension
            // (the part after the dot in `a.b` belongs to the name). Files keep using the stem so
            // `vocal` hits `vocal.wav`. The inconsistency is intentional.
            if collector.include_dirs && collector.dirs.len() < collector.dir_stop_at {
                if let Some((score, match_info)) = matcher.score(&name) {
                    collector.dirs.push(Scored {
                        score,
                        name_lower: name.to_lowercase(),
                        entry: FileEntry {
                            name,
                            path: path.to_string_lossy().into_owned(),
                            is_dir: true,
                            size: None,
                            extension: None,
                            modified_time,
                            match_info,
                        },
                    });
                }
            }
            collect_matching_files(&path, collector, visited, depth + 1);
        } else {
            // Match the file-name stem (no extension), as the old implementation did.
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let Some((score, match_info)) = matcher.score(&stem) else {
                continue;
            };
            let extension = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_lowercase());
            collector.files.push(Scored {
                score,
                name_lower: name.to_lowercase(),
                entry: FileEntry {
                    name,
                    path: path.to_string_lossy().into_owned(),
                    is_dir: false,
                    size: metadata.as_ref().map(|m| m.len()),
                    extension,
                    modified_time,
                    match_info,
                },
            });
        }
    }
}

// ===================== directory import: enumeration and probing =====================

/// Batch-query existence and kind of paths. On drag and drop the frontend only has path strings
/// (native drop events carry no type), so the filesystem is asked once for all paths instead of
/// one IPC round trip each. Symlinks are not followed, matching `list_directory`
/// (`DirEntry::metadata()`), so a path gets the same answer in the list and in drop handling.
pub(crate) fn stat_paths(paths: Vec<String>) -> Vec<PathStat> {
    paths
        .into_iter()
        .map(|raw| {
            let trimmed = raw.trim().to_string();
            match std::fs::symlink_metadata(&trimmed) {
                Ok(metadata) => PathStat {
                    path: trimmed,
                    exists: true,
                    is_dir: metadata.is_dir(),
                },
                Err(_) => PathStat {
                    path: trimmed,
                    exists: false,
                    is_dir: false,
                },
            }
        })
        .collect()
}

pub(crate) fn get_audio_file_info(file_path: String) -> Result<AudioFileInfo, String> {
    let path = Path::new(&file_path);
    if !path.is_file() {
        return Err(format!("Not a file: {}", file_path));
    }

    if let Some(info) = hifishifter_kernel::audio_utils::try_read_wav_info(path, 0) {
        // try_read_wav_info does not return the channel count; the quick path reads the header
        // directly with hound.
        let channels = read_channel_count(path).unwrap_or(2);
        return Ok(AudioFileInfo {
            sample_rate: info.sample_rate,
            channels,
            duration_sec: info.duration_sec,
            total_frames: info.total_frames,
        });
    }

    Err(format!("Failed to read audio info: {}", file_path))
}

fn read_channel_count(path: &Path) -> Option<u16> {
    let is_wav = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("wav"))
        .unwrap_or(false);

    if is_wav {
        if let Ok(reader) = hound::WavReader::open(path) {
            return Some(reader.spec().channels);
        }
    }

    hifishifter_kernel::media::probe_media(path, 0, None)
        .map(|info| info.channels)
        .or(Some(2))
}

/// Read audio preview PCM data (f32 LE interleaved, base64). `max_frames` caps the frame count,
/// default 480000 (about 10 s at 48 kHz).
pub(crate) fn read_audio_preview(
    file_path: String,
    max_frames: Option<u32>,
) -> Result<AudioPreviewData, String> {
    let path = Path::new(&file_path);
    if !path.is_file() {
        return Err(format!("Not a file: {}", file_path));
    }

    let max = max_frames.unwrap_or(480_000) as usize;

    // Audition needs only the first `max` frames: always use **bounded prefix decoding** (a
    // whole-file decode would read 1.27 GB of PCM for a 1-hour track to get 10 s).
    let (sample_rate, channels, samples) =
        hifishifter_kernel::media::decode_media_audio_prefix_f32(path, None, max)?;

    let total_frames = samples.len() / channels.max(1) as usize;
    let frames_to_use = total_frames.min(max);
    let samples_to_use = frames_to_use * channels.max(1) as usize;

    let bytes: Vec<u8> = samples[..samples_to_use]
        .iter()
        .flat_map(|&f| f.to_le_bytes())
        .collect();

    use base64::Engine as _;
    let pcm_base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);

    Ok(AudioPreviewData {
        sample_rate,
        channels,
        pcm_base64,
    })
}

pub(crate) fn list_media_audio_streams(
    file_path: String,
) -> Result<Vec<hifishifter_kernel::media::MediaAudioStream>, String> {
    let path = Path::new(&file_path);
    if !path.is_file() {
        return Err(format!("Not a file: {}", file_path));
    }
    hifishifter_kernel::media::list_audio_streams(path)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod ts_port;
