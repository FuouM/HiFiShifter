//! Read-only reconstruction of REAPER track folders.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/folder.md
use super::{checked, NativeHost};
use std::collections::BTreeMap;
use std::ffi::{c_char, c_void, CStr};

/// Track-count cap; over it is rejected, never truncated (a truncated tree is silently wrong).
const MAX_TRACKS: usize = 10_000;
const MAX_FOLDER_DEPTH: usize = 256;
const TEXT_BUDGET: usize = 8192;

pub(super) type CountTracks = unsafe extern "C" fn(*mut c_void) -> i32;
pub(super) type GetTrack = unsafe extern "C" fn(*mut c_void, i32) -> *mut c_void;
pub(super) type TrackValue = unsafe extern "C" fn(*mut c_void, *const c_char) -> f64;
pub(super) type TrackText =
    unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_char, bool) -> bool;
pub(super) type Validate = unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> bool;
pub(super) type ChangeCount = unsafe extern "C" fn(*mut c_void) -> i32;

/// Read-only entry points separate from the "create track" capability set, so folder
/// mapping works even when the host forbids creating tracks.
pub(super) struct FolderApi {
    pub count: CountTracks,
    pub get: GetTrack,
    pub value: TrackValue,
    pub text: TrackText,
    pub validate: Validate,
    pub change: ChangeCount,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HostTrackNode {
    pub guid: String,
    pub name: String,
    pub order: i32,
    pub folder_depth: i32,
    /// Host track handle (raw address). Valid only on the producing thread at that moment;
    /// re-run `ValidatePtr2` before each use (same rule as `HostClipTarget`).
    pub(super) track: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct HostFolderTree {
    pub nodes: Vec<HostTrackNode>,
    parent_of: BTreeMap<String, Option<String>>,
}

impl HostFolderTree {
    /// Track GUID -> parent track GUID (`None` = root level). Unknown GUID gives `None`.
    pub(crate) fn parent_of(&self, guid: &str) -> Option<Option<String>> {
        self.parent_of.get(guid).cloned()
    }

    pub(crate) fn node(&self, guid: &str) -> Option<&HostTrackNode> {
        self.nodes.iter().find(|node| node.guid == guid)
    }

    /// Descendant nodes (with handles) in host track order, for manifest enumeration.
    pub(crate) fn descendant_nodes(&self, guid: &str) -> Vec<HostTrackNode> {
        self.nodes
            .iter()
            .filter(|node| node.guid != guid && self.is_descendant(&node.guid, guid))
            .cloned()
            .collect()
    }

    fn is_descendant(&self, candidate: &str, ancestor: &str) -> bool {
        let mut cursor = self.parent_of.get(candidate).cloned().flatten();
        let mut guard = 0usize;
        while let Some(current) = cursor {
            if current == ancestor {
                return true;
            }
            guard += 1;
            if guard > MAX_FOLDER_DEPTH {
                // Cycle (corrupt host data): treat as non-descendant, never loop forever.
                return false;
            }
            cursor = self.parent_of.get(&current).cloned().flatten();
        }
        false
    }
}

impl NativeHost {
    /// Reads `I_FOLDERDEPTH` of one track only, without enumerating the project.
    ///
    /// On `Err` the caller must stay "unknown", never treat it as `false`.
    /// See docs page, `NativeHost::track_folder_depth`.
    pub(crate) fn track_folder_depth(
        &self,
        track: *mut c_void,
        authorized: &impl Fn() -> bool,
    ) -> Result<i32, String> {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.track_folder_depth(track, authorized))?;
        }
        if std::thread::current().id() != self.thread {
            return Err("REAPER track inventory queried outside host thread".into());
        }
        let api = self
            .folder
            .as_ref()
            .ok_or("REAPER track inventory API unavailable")?;
        let project = self.project(authorized)?;
        if track.is_null()
            || !checked(authorized, || unsafe {
                (api.validate)(project, track, c"MediaTrack*".as_ptr())
            })?
        {
            return Err("invalid host track object".into());
        }
        let depth = checked(authorized, || unsafe {
            (api.value)(track, c"I_FOLDERDEPTH".as_ptr())
        })?;
        normalize_folder_depth(depth)
    }

    /// Reads the host track folders. Must be called on the host UI/model thread.
    pub(crate) fn folder_tree(
        &self,
        authorized: &impl Fn() -> bool,
    ) -> Result<HostFolderTree, String> {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.folder_tree(authorized))?;
        }
        if std::thread::current().id() != self.thread {
            return Err("REAPER track inventory queried outside host thread".into());
        }
        let api = self
            .folder
            .as_ref()
            .ok_or("REAPER track inventory API unavailable")?;
        let project = self.project(authorized)?;
        let valid = |pointer: *mut c_void, kind: &CStr| -> Result<(), String> {
            if pointer.is_null()
                || !checked(authorized, || unsafe {
                    (api.validate)(project, pointer, kind.as_ptr())
                })?
            {
                return Err("invalid host track object".into());
            }
            Ok(())
        };
        valid(project, c"ReaProject*")?;
        let before = checked(authorized, || unsafe { (api.change)(project) })?;
        let count = checked(authorized, || unsafe { (api.count)(project) })?;
        if !(0..=MAX_TRACKS as i32).contains(&count) {
            return Err("host track inventory budget exceeded".into());
        }
        let mut nodes = Vec::with_capacity(count as usize);
        for index in 0..count {
            // Re-validate before each use: host references do not keep objects alive.
            valid(project, c"ReaProject*")?;
            let track = checked(authorized, || unsafe { (api.get)(project, index) })?;
            valid(track, c"MediaTrack*")?;
            let guid = read_text(api, authorized, track, c"GUID", &valid)?;
            let name = read_text(api, authorized, track, c"P_NAME", &valid)?;
            let order = checked(authorized, || unsafe {
                (api.value)(track, c"IP_TRACKNUMBER".as_ptr())
            })?;
            let depth = checked(authorized, || unsafe {
                (api.value)(track, c"I_FOLDERDEPTH".as_ptr())
            })?;
            nodes.push(RawTrackRow {
                guid,
                name,
                order,
                folder_depth: depth,
                track: track as usize,
            });
        }
        // Host changed during enumeration: discard the pass, never build from a partial list.
        if checked(authorized, || unsafe { (api.change)(project) })? != before {
            return Err("host changed during track inventory".into());
        }
        build_folder_tree(nodes.into_iter())
    }
}

/// Unvalidated host track row (raw host values); see [`build_folder_tree`].
struct RawTrackRow {
    guid: String,
    name: String,
    order: f64,
    folder_depth: f64,
    track: usize,
}

/// Validates and normalizes a raw `I_FOLDERDEPTH`.
///
/// Positive values above 1, non-integer, non-finite and out-of-range values are rejected.
fn normalize_folder_depth(value: f64) -> Result<i32, String> {
    if !value.is_finite()
        || value.fract() != 0.
        || !(-(MAX_FOLDER_DEPTH as f64)..=1.0).contains(&value)
    {
        return Err(format!("unsupported host folder depth {value}"));
    }
    Ok(value as i32)
}

/// Rebuilds folder parent/child links from the track sequence. Pure function.
///
/// The depth delta applies to tracks after this one: assign the parent first, then apply it.
fn build_folder_tree(rows: impl Iterator<Item = RawTrackRow>) -> Result<HostFolderTree, String> {
    let mut nodes = Vec::new();
    let mut parent_of: BTreeMap<String, Option<String>> = BTreeMap::new();
    // Open folder parent tracks, innermost last.
    let mut stack: Vec<String> = Vec::new();
    for row in rows {
        if nodes.len() >= MAX_TRACKS {
            return Err("host track inventory budget exceeded".into());
        }
        if row.guid.len() != 38 {
            return Err("invalid host track GUID".into());
        }
        if !row.order.is_finite()
            || row.order.fract() != 0.
            || !(0.0..=MAX_TRACKS as f64).contains(&row.order)
        {
            return Err("invalid host track number".into());
        }
        let folder_depth = normalize_folder_depth(row.folder_depth)
            .map_err(|error| format!("{error} on track {}", row.guid))?;
        parent_of.insert(row.guid.clone(), stack.last().cloned());
        nodes.push(HostTrackNode {
            guid: row.guid.clone(),
            name: row.name,
            order: row.order as i32,
            folder_depth,
            track: row.track,
        });
        if folder_depth == 1 {
            stack.push(row.guid);
            if stack.len() > MAX_FOLDER_DEPTH {
                return Err("host folder nesting budget exceeded".into());
            }
        } else if folder_depth < 0 {
            let close = (-folder_depth) as usize;
            if close > stack.len() {
                // Closing more levels than are open: malformed; reject, do not clamp to 0.
                return Err("malformed host folder nesting".into());
            }
            stack.truncate(stack.len() - close);
        }
    }
    Ok(HostFolderTree { nodes, parent_of })
}

/// Reads host text (GUID / name) of a track; re-validates the object before each call.
fn read_text(
    api: &FolderApi,
    authorized: &impl Fn() -> bool,
    track: *mut c_void,
    field: &CStr,
    valid: &impl Fn(*mut c_void, &CStr) -> Result<(), String>,
) -> Result<String, String> {
    let mut bytes = vec![0_u8; TEXT_BUDGET];
    valid(track, c"MediaTrack*")?;
    if !checked(authorized, || unsafe {
        (api.text)(track, field.as_ptr(), bytes.as_mut_ptr().cast(), false)
    })? {
        return Err("host track identity/name unavailable".into());
    }
    let end = bytes
        .iter()
        .position(|b| *b == 0)
        .ok_or("host track text budget exceeded")?;
    String::from_utf8(bytes[..end].to_vec()).map_err(|_| "invalid host track UTF-8".into())
}

#[cfg(test)]
mod tests;
