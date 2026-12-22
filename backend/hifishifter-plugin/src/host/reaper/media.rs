//! Official REAPER media creation API: the host creates item/take/source; PCM and regions still
//! wait for the real ARA readback authorization.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/media.md
use super::{checked, Guid, HostPlacement, HostVtbl, NativeHost};
use std::ffi::{c_char, c_void, CString};
use std::sync::Arc;

pub(super) type CreateSource = unsafe extern "C" fn(*const c_char, bool) -> *mut c_void;
pub(super) type DestroySource = unsafe extern "C" fn(*mut c_void);
pub(super) type SourceLength = unsafe extern "C" fn(*mut c_void, *mut bool) -> f64;
pub(super) type CreateItem = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
pub(super) type CreateTake = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
pub(super) type TakeInfo =
    unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void) -> *mut c_void;
pub(super) type SetActiveTake = unsafe extern "C" fn(*mut c_void);
pub(super) type CountTakes = unsafe extern "C" fn(*mut c_void) -> i32;
pub(super) type TakeString =
    unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_char, bool) -> bool;
pub(super) type DeleteItem = unsafe extern "C" fn(*mut c_void, *mut c_void) -> bool;
/// `int PCM_Source_BuildPeaks(PCM_source* src, int mode)`: builds peaks directly on the source
/// (peak files belong to the source; the item route would need to change the user's selection).
pub(super) type BuildPeaks = unsafe extern "C" fn(*mut c_void, i32) -> i32;
pub(super) type FilePicker =
    unsafe extern "C" fn(*mut c_char, *const c_char, *const c_char) -> bool;
pub(super) type MultiPicker = unsafe extern "C" fn(
    i32,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut c_char,
    i32,
) -> bool;
pub(super) type InsertTrack = unsafe extern "C" fn(*mut c_void, i32, i32);
pub(super) type CountTracks = unsafe extern "C" fn(*mut c_void) -> i32;
pub(super) type GetTrack = unsafe extern "C" fn(*mut c_void, i32) -> *mut c_void;
pub(super) type AddFx = unsafe extern "C" fn(*mut c_void, *const c_char, bool, i32) -> i32;
pub(super) type DeleteTrack = unsafe extern "C" fn(*mut c_void);
pub(super) type TrackCount = unsafe extern "C" fn(*mut c_void) -> i32;
pub(super) type FxGuid = unsafe extern "C" fn(*mut c_void, i32) -> *const u8;
pub(super) struct NewTrackApi {
    pub insert: InsertTrack,
    pub count: CountTracks,
    pub get: GetTrack,
    pub add_fx: AddFx,
    pub delete: DeleteTrack,
    pub item_count: TrackCount,
    pub fx_count: TrackCount,
    pub fx_guid: FxGuid,
}
pub(super) struct MediaApi {
    pub create_source: CreateSource,
    pub destroy_source: DestroySource,
    pub length: SourceLength,
    pub create_item: CreateItem,
    pub create_take: CreateTake,
    pub take_info: TakeInfo,
    pub delete_item: DeleteItem,
    pub track_guid: Guid,
    pub picker: FilePicker,
    /// `SetActiveTake`: makes a take the item's active take. Optional: without it media creation
    /// still works (old host / future rename); the self-check log below states the degradation.
    pub set_active_take: Option<SetActiveTake>,
    /// `CountTakes`: only for the `[import]` diagnostic line (how many takes the item has).
    pub count_takes: Option<CountTakes>,
    pub take_string: Option<TakeString>,
    /// `PCM_Source_BuildPeaks`: lets the host build peaks for a source (see
    /// [`HostTrackTarget::kick_peaks`]). Optional: without it import works but the waveform
    /// appears late; fall back to the `Item: Build peaks for selected items` host action (see
    /// `host_action`), and degrade explicitly if neither exists.
    pub build_peaks: Option<BuildPeaks>,
}
pub(super) struct ExtendedMedia {
    pub picker: Option<MultiPicker>,
    pub tracks: Option<NewTrackApi>,
}

/// The target track is proven by the direct parent or the real parent of the bound item; JS
/// addresses and active-project numbers are not accepted.
#[derive(Clone)]
pub(crate) struct HostTrackTarget {
    host: Arc<NativeHost>,
    project: usize,
    track: usize,
    guid: String,
}
/// A detached source from Source_Create is owned by the caller; the duty to destroy it is
/// cancelled right after attaching.
struct OwnedSource {
    pointer: *mut c_void,
    destroy: DestroySource,
}
impl Drop for OwnedSource {
    fn drop(&mut self) {
        if !self.pointer.is_null() {
            unsafe { (self.destroy)(self.pointer) };
        }
    }
}
/// Rolls back only an item it created whose GUID is unchanged; address reuse or project
/// destruction never deletes user data.
struct CreatedItem {
    target: HostTrackTarget,
    item: usize,
    guid: String,
    state_guid: Option<String>,
    committed: bool,
}
/// On failure only a track that is still empty and holds only its own added FX is rolled back;
/// user content added by re-entry must not be deleted.
pub(crate) struct CreatedTrack {
    pub target: HostTrackTarget,
    fx: Option<[u8; 16]>,
    committed: bool,
}
impl CreatedTrack {
    pub(crate) fn commit(&mut self) {
        self.committed = true;
    }
}
impl Drop for CreatedTrack {
    fn drop(&mut self) {
        if self.committed || self.target.verify(&|| true).is_err() {
            return;
        }
        let Some(api) = self
            .target
            .host
            .extended_media
            .as_ref()
            .and_then(|m| m.tracks.as_ref())
        else {
            return;
        };
        let track = self.target.track as *mut c_void;
        if unsafe { (api.item_count)(track) } != 0 {
            return;
        }
        let count = unsafe { (api.fx_count)(track) };
        let expected = if let Some(guid) = self.fx {
            count == 1 && fx_guid(api, track, 0).is_some_and(|current| current == guid)
        } else {
            count == 0
        };
        if expected {
            unsafe { (api.delete)(track) };
        }
    }
}
fn fx_guid(api: &NewTrackApi, track: *mut c_void, index: i32) -> Option<[u8; 16]> {
    let pointer = unsafe { (api.fx_guid)(track, index) };
    if pointer.is_null() {
        return None;
    }
    let mut value = [0_u8; 16];
    unsafe { std::ptr::copy_nonoverlapping(pointer, value.as_mut_ptr(), 16) };
    Some(value)
}
impl CreatedItem {
    fn verify(&self, authorized: &impl Fn() -> bool) -> Result<(), String> {
        self.target.verify(authorized)?;
        let api = self
            .target
            .host
            .geometry
            .as_ref()
            .ok_or("REAPER geometry API unavailable")?;
        if !checked(authorized, || unsafe {
            (api.validate)(
                self.target.project as *mut c_void,
                self.item as *mut c_void,
                c"MediaItem*".as_ptr(),
            )
        })? {
            return Err("created item no longer valid".into());
        }
        let guid = read_guid(api.item_guid, self.item as *mut c_void, authorized)?;
        let write = self
            .target
            .host
            .write
            .as_ref()
            .ok_or("REAPER write API unavailable")?;
        if (guid != self.guid && self.state_guid.as_ref() != Some(&guid))
            || checked(authorized, || unsafe {
                (write.item_track)(self.item as *mut c_void)
            })? as usize
                != self.target.track
        {
            return Err("created item identity/parent changed during import".into());
        }
        Ok(())
    }
}
impl Drop for CreatedItem {
    fn drop(&mut self) {
        if self.committed || std::thread::current().id() != self.target.host.thread {
            return;
        }
        let Some(media) = &self.target.host.media else {
            return;
        };
        let Some(api) = &self.target.host.geometry else {
            return;
        };
        let project = self.target.project as *mut c_void;
        let item = self.item as *mut c_void;
        if self.verify(&|| true).is_ok()
            && unsafe { (api.validate)(project, item, c"MediaItem*".as_ptr()) }
        {
            unsafe { (media.delete_item)(self.target.track as *mut c_void, item) };
        }
    }
}

fn read_guid(
    getter: Guid,
    object: *mut c_void,
    authorized: &impl Fn() -> bool,
) -> Result<String, String> {
    let mut bytes = [0_u8; 64];
    if !checked(authorized, || unsafe {
        getter(object, c"GUID".as_ptr(), bytes.as_mut_ptr().cast(), false)
    })? || bytes[0] != b'{'
        || bytes[37] != b'}'
        || bytes[38] != 0
    {
        return Err("invalid host import GUID".into());
    }
    if !(1..37).all(|i| {
        if [9, 14, 19, 24].contains(&i) {
            bytes[i] == b'-'
        } else {
            bytes[i].is_ascii_hexdigit()
        }
    }) {
        return Err("invalid host import GUID".into());
    }
    String::from_utf8(bytes[..38].to_vec()).map_err(|_| "invalid GUID encoding".into())
}

impl NativeHost {
    /// The media clipboard needs the full create/delete/history/state API; clipEditing is not
    /// borrowed to claim every command is available.
    pub(crate) fn can_clipboard_items(&self) -> bool {
        self.can_import_audio() && self.item_state.is_some() && self.split.is_some()
    }
    /// Only generates host GUIDs and resolves state, creating no object; a whole batch can be
    /// preflighted before Undo / the first setter.
    pub(crate) fn prepare_copied_item(
        &self,
        chunk: &str,
        position: f64,
        authorized: &impl Fn() -> bool,
    ) -> Result<super::RewrittenItem, String> {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.prepare_copied_item(chunk, position, authorized))?;
        }
        self.project(authorized)?;
        let api = self
            .item_state
            .as_ref()
            .ok_or("host item state API unavailable")?;
        super::item_chunk::rewrite_item(chunk, position, || {
            let mut guid = super::item_chunk::NativeGuid::default();
            checked(authorized, || unsafe { (api.generate)(&mut guid) })?;
            let mut bytes = [0_u8; 64];
            checked(authorized, || unsafe {
                (api.stringify)(&guid, bytes.as_mut_ptr().cast())
            })?;
            let end = bytes
                .iter()
                .position(|value| *value == 0)
                .ok_or("unterminated generated GUID")?;
            String::from_utf8(bytes[..end].to_vec())
                .map_err(|_| "generated GUID is not UTF-8".into())
        })
    }
    pub(crate) fn can_import_audio(&self) -> bool {
        self.media.is_some() && self.has_project_history()
    }
    pub(crate) fn can_create_audio_track(&self) -> bool {
        self.can_import_audio()
            && self
                .extended_media
                .as_ref()
                .is_some_and(|m| m.tracks.is_some())
    }
    /// Modern host pickers support multi-select and return full UTF-8 paths; old hosts fall back
    /// to a single file.
    pub(crate) fn pick_audio_paths(
        &self,
        multiple: bool,
        authorized: &impl Fn() -> bool,
    ) -> Result<Vec<String>, String> {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.pick_audio_paths(multiple, authorized))?;
        }
        self.project(authorized)?;
        // Guard the picker too: the host picker is modal and pumps pending events (ARA callbacks
        // included) in its own message loop; the guard tells them they run inside a host call, or
        // they would wait for the prepare worker inside the modal loop and hang the picker.
        let _call = crate::host::HostCallGuard::enter("host.pick_audio");
        if let Some(picker) = self.extended_media.as_ref().and_then(|m| m.picker) {
            let mut bytes = vec![0_u8; 65536];
            if !checked(authorized, || unsafe {
                picker(
                    if multiple { 2 } else { 1 },
                    c"Import audio into HiFiShifter".as_ptr(),
                    c".wav".as_ptr(),
                    c"Audio files|*.wav;*.flac;*.mp3;*.aiff;*.aif;*.ogg;*.opus;*.m4a|All files|*.*"
                        .as_ptr(),
                    bytes.as_mut_ptr().cast(),
                    bytes.len() as i32,
                )
            })? {
                return Ok(Vec::new());
            }
            let end = bytes
                .iter()
                .position(|b| *b == 0)
                .ok_or("host picker path budget exceeded")?;
            let text =
                std::str::from_utf8(&bytes[..end]).map_err(|_| "host picker path is not UTF-8")?;
            let paths = text
                .split('|')
                .filter(|path| !path.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if paths.len() > 512
                || paths
                    .iter()
                    .any(|path| !std::path::Path::new(path).is_absolute())
            {
                return Err("host picker returned invalid path batch".into());
            }
            return Ok(paths);
        }
        Ok(self.pick_audio(authorized)?.into_iter().collect())
    }
    /// The new track is the unique GUID difference before/after creation in its project; extra
    /// re-entrant adds/removes fail instead of guessing by position. `after_track_order` is the
    /// anchor's `IP_TRACKNUMBER` (1-based); the new track lands after it. A missing or
    /// out-of-range anchor falls back to the project end (a legal, understandable result).
    pub(crate) fn create_audio_track(
        self: &Arc<Self>,
        name: &str,
        after_track_order: Option<i32>,
        authorized: &impl Fn() -> bool,
    ) -> Result<CreatedTrack, String> {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if std::thread::current().id() != self.thread {
            return self
                .on_host(|| self.create_audio_track(name, after_track_order, authorized))?;
        }
        if !self.can_create_audio_track() {
            return Err("REAPER new-track import API unavailable".into());
        }
        let api = self
            .extended_media
            .as_ref()
            .and_then(|media| media.tracks.as_ref())
            .ok_or("REAPER new-track API unavailable")?;
        let project = self.project(authorized)?;
        let enumerate = || -> Result<Vec<(String, usize)>, String> {
            let token = self.geometry_revision(authorized)?;
            let count = checked(authorized, || unsafe { (api.count)(project) })?;
            if !(0..=10000).contains(&count) {
                return Err("host track count budget exceeded".into());
            }
            let mut result = Vec::new();
            for index in 0..count {
                let track = checked(authorized, || unsafe { (api.get)(project, index) })?;
                if track.is_null() {
                    return Err("host track enumeration changed".into());
                }
                let target = self.track_target(project as usize, track as usize, authorized)?;
                result.push((target.guid, target.track));
            }
            if token != self.geometry_revision(authorized)? {
                return Err("host tracks changed during enumeration".into());
            }
            Ok(result)
        };
        let before = enumerate()?;
        // Guard the insert: it changes the track set and the host rebuilds its ARA document
        // (region reassignment / `beginEditing`), a much heavier re-entry than a field write.
        let _call = crate::host::HostCallGuard::enter("track.create");
        // `IP_TRACKNUMBER` is 1-based while the `InsertTrackInProject` idx is 0-based and the new
        // track takes idx, so "after IP_TRACKNUMBER=N" = `idx = N`.
        let insert_at = match after_track_order {
            Some(order) if order >= 1 && (order as usize) <= before.len() => order as usize,
            _ => before.len(),
        };
        checked(authorized, || unsafe {
            (api.insert)(project, insert_at as i32, 0)
        })?;
        let after = enumerate()?;
        let old = before
            .iter()
            .map(|(guid, _)| guid)
            .collect::<std::collections::HashSet<_>>();
        let added = after
            .iter()
            .filter(|(guid, _)| !old.contains(guid))
            .collect::<Vec<_>>();
        if after.len() != before.len() + 1
            || added.len() != 1
            || before
                .iter()
                .any(|(guid, _)| !after.iter().any(|(known, _)| known == guid))
        {
            return Err("new track creation reentered; undo the host operation to cancel".into());
        }
        let target = self.track_target(project as usize, added[0].1, authorized)?;
        let mut created = CreatedTrack {
            target,
            fx: None,
            committed: false,
        };
        let mut name = CString::new(name)
            .map_err(|_| "track name contains NUL")?
            .into_bytes_with_nul();
        created.target.verify(authorized)?;
        let media = self.media.as_ref().ok_or("REAPER media API unavailable")?;
        if !checked(authorized, || unsafe {
            (media.track_guid)(
                created.target.track as *mut c_void,
                c"P_NAME".as_ptr(),
                name.as_mut_ptr().cast(),
                true,
            )
        })? {
            return Err("host track naming failed".into());
        }
        let index = checked(authorized, || unsafe {
            (api.add_fx)(
                created.target.track as *mut c_void,
                c"VST3:HiFiShifter".as_ptr(),
                false,
                -1000,
            )
        })?;
        if index != 0 {
            return Err("new audio track could not attach HiFiShifter as first FX".into());
        }
        created.fx = fx_guid(api, created.target.track as *mut c_void, index);
        if created.fx.is_none() {
            return Err("new HiFiShifter FX identity unavailable".into());
        }
        created.target.verify(authorized)?;
        Ok(created)
    }
    /// The native picker only opens media files; cancelling creates no item or Undo block, and
    /// UTF-8 paths bypass ANSI conversion.
    pub(crate) fn pick_audio(
        &self,
        authorized: &impl Fn() -> bool,
    ) -> Result<Option<String>, String> {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.pick_audio(authorized))?;
        }
        self.project(authorized)?;
        let media = self.media.as_ref().ok_or("REAPER media API unavailable")?;
        let mut bytes = vec![0_u8; 4096];
        if !checked(authorized, || unsafe {
            (media.picker)(
                bytes.as_mut_ptr().cast(),
                c"Import audio into HiFiShifter".as_ptr(),
                c"wav".as_ptr(),
            )
        })? {
            return Ok(None);
        }
        let end = bytes
            .iter()
            .position(|b| *b == 0)
            .ok_or("host file picker path exceeds buffer")?;
        String::from_utf8(bytes[..end].to_vec())
            .map(Some)
            .map_err(|_| "host file path is not UTF-8".into())
    }
    /// The host track of this instance: via take -> item -> track under take FX, else the direct
    /// `parent(1)`. Under take FX `parent(1)` may not be the item's host track (or may be `null`),
    /// while manifest scope and folder depth need a real track; the reliable source is the edge
    /// `GetMediaItemTake_Item` -> `GetMediaItem_Track`.
    pub(crate) fn direct_track_target(
        self: &Arc<Self>,
        authorized: &impl Fn() -> bool,
    ) -> Result<HostTrackTarget, String> {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.direct_track_target(authorized))?;
        }
        let project = self.project(authorized)?;
        let pointer = self._interface.0 as *mut c_void;
        let table = unsafe { &**pointer.cast::<*const HostVtbl>() };
        let track = match self.placement() {
            HostPlacement::TakeFx { track, .. } => track as *mut c_void,
            _ => checked(authorized, || unsafe { (table.parent)(pointer, 1) })?,
        };
        if track.is_null() {
            return Err("REAPER instance has no host track".into());
        }
        self.track_target(project as usize, track as usize, authorized)
    }
    pub(super) fn track_target(
        self: &Arc<Self>,
        project: usize,
        track: usize,
        authorized: &impl Fn() -> bool,
    ) -> Result<HostTrackTarget, String> {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.track_target(project, track, authorized))?;
        }
        if !self.can_import_audio() {
            return Err("REAPER audio import API unavailable".into());
        }
        let api = self
            .geometry
            .as_ref()
            .ok_or("REAPER geometry API unavailable")?;
        if project == 0
            || track == 0
            || !checked(authorized, || unsafe {
                (api.validate)(
                    project as *mut c_void,
                    track as *mut c_void,
                    c"MediaTrack*".as_ptr(),
                )
            })?
        {
            return Err("invalid import target track".into());
        }
        let media = self.media.as_ref().ok_or("REAPER media API unavailable")?;
        let guid = read_guid(media.track_guid, track as *mut c_void, authorized)?;
        let target = HostTrackTarget {
            host: self.clone(),
            project,
            track,
            guid,
        };
        target.verify(authorized)?;
        Ok(target)
    }
}
impl HostTrackTarget {
    /// Creates a MIDI item on a host track with verified ownership. Track identity uses the
    /// existing HostTrackTarget lease; no JS address, no guessing by track name.
    pub(crate) fn create_midi_item(
        &self,
        start_sec: f64,
        length_sec: f64,
        data: &hifishifter_kernel::midi_take::MidiTakeData,
        name: &str,
        authorized: &impl Fn() -> bool,
    ) -> Result<String, String> {
        self.host.create_midi_item(
            self.track as *mut c_void,
            start_sec,
            length_sec,
            data,
            name,
            authorized,
        )
    }

    /// This track's `I_FOLDERDEPTH` (`>= 1` = folder parent). On `Err` the caller must stay
    /// "unknown" and never treat it as `0` (a possibly wrong hint is worse than none).
    pub(crate) fn folder_depth(&self, authorized: &impl Fn() -> bool) -> Result<i32, String> {
        self.host
            .track_folder_depth(self.track as *mut c_void, authorized)
    }

    /// Creates from real item state with rebuilt identity; SOURCE/take/FX ownership is managed
    /// by the host state loader.
    pub(crate) fn create_copied_item(
        &self,
        state: &super::RewrittenItem,
        authorized: &impl Fn() -> bool,
    ) -> Result<crate::host::geometry::HostClipGeometry, String> {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if std::thread::current().id() != self.host.thread {
            return self
                .host
                .on_host(|| self.create_copied_item(state, authorized))?;
        }
        self.verify(authorized)?;
        if !self.host.can_clipboard_items() {
            return Err("host clip clipboard capability unavailable".into());
        }
        let bytes = CString::new(state.text.as_str()).map_err(|_| "item state contains NUL")?;
        let media = self
            .host
            .media
            .as_ref()
            .ok_or("REAPER media API unavailable")?;
        let api = self
            .host
            .geometry
            .as_ref()
            .ok_or("REAPER geometry API unavailable")?;
        let state_api = self
            .host
            .item_state
            .as_ref()
            .ok_or("REAPER item state API unavailable")?;
        let write = self
            .host
            .write
            .as_ref()
            .ok_or("REAPER write API unavailable")?;
        let item = checked(authorized, || unsafe {
            (media.create_item)(self.track as *mut c_void)
        })?;
        if item.is_null() {
            return Err("host copied item creation failed".into());
        }
        let guid = read_guid(api.item_guid, item, authorized)?;
        let mut created = CreatedItem {
            target: self.clone(),
            item: item as usize,
            guid,
            state_guid: Some(state.item_guid.clone()),
            committed: false,
        };
        created.verify(authorized)?;
        if !checked(authorized, || unsafe {
            (state_api.set)(item, bytes.as_ptr(), false)
        })? {
            return Err("host rejected copied item state".into());
        }
        created.verify(authorized)?;
        if read_guid(api.item_guid, item, authorized)? != state.item_guid {
            return Err("copied item identity differs from prepared GUID".into());
        }
        let split = self
            .host
            .split
            .as_ref()
            .ok_or("REAPER split API unavailable")?;
        let take = checked(authorized, || unsafe { (split.active_take)(item) })?;
        if take.is_null() {
            return Err("copied item has no active take".into());
        }
        let geometry = self.host.geometry_for_take(take, authorized)?;
        if geometry.item_id != state.item_guid || !state.take_guids.contains(&geometry.take_id) {
            return Err("copied active take identity differs from prepared state".into());
        }
        created.verify(authorized)?;
        let _call = crate::host::HostCallGuard::enter("item.paste");
        checked(authorized, || unsafe { (write.update)(item) })?;
        checked(authorized, || unsafe { (write.arrange)() })?;
        created.committed = true;
        Ok(geometry)
    }
    /// The parent track GUID is used for GUI dedup; never guess by name or track number.
    pub(crate) fn inventory_guid(&self) -> &str {
        &self.guid
    }
    fn verify(&self, authorized: &impl Fn() -> bool) -> Result<(), String> {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if std::thread::current().id() != self.host.thread {
            return self.host.on_host(|| self.verify(authorized))?;
        }
        if std::thread::current().id() != self.host.thread {
            return Err("host audio import off UI thread".into());
        }
        let api = self
            .host
            .geometry
            .as_ref()
            .ok_or("host geometry API missing")?;
        for (pointer, kind) in [(self.project, c"ReaProject*"), (self.track, c"MediaTrack*")] {
            if !checked(authorized, || unsafe {
                (api.validate)(
                    self.project as *mut c_void,
                    pointer as *mut c_void,
                    kind.as_ptr(),
                )
            })? {
                return Err("import project/track no longer valid".into());
            }
        }
        let media = self
            .host
            .media
            .as_ref()
            .ok_or("REAPER media API unavailable")?;
        if read_guid(media.track_guid, self.track as *mut c_void, authorized)? != self.guid {
            return Err("import track identity changed".into());
        }
        Ok(())
    }
    /// The new source is not yet referenced by any project; ownership moves via
    /// GetSetMediaItemTakeInfo and the old source is destroyed per the official convention.
    pub(crate) fn import_audio(
        &self,
        path: &str,
        start_sec: f64,
        authorized: &impl Fn() -> bool,
    ) -> Result<String, String> {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if std::thread::current().id() != self.host.thread {
            return self
                .host
                .on_host(|| self.import_audio(path, start_sec, authorized))?;
        }
        self.verify(authorized)?;
        // The guard must cover the whole import: four re-entrant steps (source, item, take,
        // `UpdateItem` + `UpdateArrange`); the last synchronously triggers ARA `endEditing`, whose
        // callback waited 2 s on the prepare worker. Earlier steps' callbacks would wait too.
        let _call = crate::host::HostCallGuard::enter("import_audio");
        if !std::path::Path::new(path).is_absolute()
            || path.len() > 32767
            || !start_sec.is_finite()
            || start_sec < 0.
        {
            return Err("absolute audio path and nonnegative finite start required".into());
        }
        // Take name (`P_NAME`), taken before the path moves into a CString: an unnamed take is a
        // blank row in the host's take list, indistinguishable from "audio not attached".
        let file_stem = std::path::Path::new(path)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| String::from("imported audio"));
        let path = CString::new(path).map_err(|_| "audio path contains NUL")?;
        let media = self
            .host
            .media
            .as_ref()
            .ok_or("REAPER media API unavailable")?;
        let api = self
            .host
            .geometry
            .as_ref()
            .ok_or("REAPER geometry API unavailable")?;
        let write = self
            .host
            .write
            .as_ref()
            .ok_or("REAPER write API unavailable")?;
        if !authorized() {
            return Err("import authorization revoked".into());
        }
        let pointer = unsafe { (media.create_source)(path.as_ptr(), true) };
        if pointer.is_null() {
            return Err("REAPER could not open audio source".into());
        }
        let mut source = OwnedSource {
            pointer,
            destroy: media.destroy_source,
        };
        self.verify(authorized)?;
        let mut quarter_notes = false;
        let length = checked(authorized, || unsafe {
            (media.length)(source.pointer, &mut quarter_notes)
        })?;
        if quarter_notes || !length.is_finite() || length <= 0. {
            return Err("source must be nonempty time-based audio, not MIDI".into());
        }
        let item = checked(authorized, || unsafe {
            (media.create_item)(self.track as *mut c_void)
        })?;
        if item.is_null() {
            return Err("host item creation failed".into());
        }
        let guid = read_guid(api.item_guid, item, authorized)?;
        let mut created = CreatedItem {
            target: self.clone(),
            item: item as usize,
            guid: guid.clone(),
            state_guid: None,
            committed: false,
        };
        created.verify(authorized)?;
        let take = checked(authorized, || unsafe { (media.create_take)(item) })?;
        if take.is_null() {
            return Err("host take creation failed".into());
        }
        let take_guid = read_guid(api.take_guid, take, authorized)?;
        let verify = || -> Result<(), String> {
            created.verify(authorized)?;
            if !checked(authorized, || unsafe {
                (api.validate)(
                    self.project as *mut c_void,
                    take,
                    c"MediaItem_Take*".as_ptr(),
                )
            })? || checked(authorized, || unsafe { (api.item)(take) })? != item
                || read_guid(api.take_guid, take, authorized)? != take_guid
            {
                return Err("created take identity/parent changed during import".into());
            }
            Ok(())
        };
        for (name, value) in [
            (c"D_POSITION", start_sec),
            (c"D_LENGTH", length),
            (c"B_LOOPSRC", 0.),
        ] {
            verify()?;
            if !checked(authorized, || unsafe {
                (write.set_item)(item, name.as_ptr(), value)
            })? {
                return Err("host rejected imported item geometry".into());
            }
        }
        let old = checked(authorized, || unsafe {
            (media.take_info)(take, c"P_SOURCE".as_ptr(), std::ptr::null_mut())
        })?;
        verify()?;
        // This setter has no bool failure: once called the new source belongs to the host, so a
        // later lease loss must not double-free. Keep the handed-over pointer: the self-check
        // below proves the active take's source is it.
        let handed_over = source.pointer;
        unsafe { (media.take_info)(take, c"P_SOURCE".as_ptr(), source.pointer) };
        source.pointer = std::ptr::null_mut();
        if !old.is_null() {
            unsafe { (media.destroy_source)(old) };
        }
        verify()?;
        // Post-write self-check of the take: read back the active take, its name, and whether
        // `P_SOURCE` is the pointer just handed over; also `SetActiveTake`, because host read paths
        // (render, state chunk, copy) use the active take. See the docs page.
        if let Some(set_active_take) = media.set_active_take {
            checked(authorized, || unsafe { set_active_take(take) })?;
        } else {
            log::warn!(
                "[import] SetActiveTake is unavailable; the created take may not be the active one"
            );
        }
        if let Some(set_string) = media.take_string {
            if let Ok(name) = CString::new(file_stem.clone()) {
                verify()?;
                checked(authorized, || unsafe {
                    set_string(take, c"P_NAME".as_ptr(), name.as_ptr() as *mut c_char, true)
                })?;
            }
        }
        verify()?;
        // Prefer the host's own active take (`GetActiveTake` is in SplitApi); without it fall
        // back to the take just created, the only one we made.
        let active = match self.host.split.as_ref() {
            Some(split) => checked(authorized, || unsafe { (split.active_take)(item) })?,
            None => take,
        };
        let active_source = if active.is_null() {
            std::ptr::null_mut()
        } else {
            checked(authorized, || unsafe {
                (media.take_info)(active, c"P_SOURCE".as_ptr(), std::ptr::null_mut())
            })?
        };
        let takes = match media.count_takes {
            Some(count) => checked(authorized, || unsafe { count(item) })?,
            None => 1,
        };
        let active_guid = if active.is_null() {
            String::from("-")
        } else {
            read_guid(api.take_guid, active, authorized).unwrap_or_else(|_| String::from("-"))
        };
        let source_state = if active_source.is_null() {
            "none"
        } else if active_source == handed_over {
            "match"
        } else {
            "mismatch"
        };
        if source_state != "match" {
            // Self-check failed = this import is broken host-side. Delete it (CreatedItem's Drop
            // does), leaving no "item without audio" remnant.
            log::warn!(
                "[import] item={guid} takes={takes} active={active_guid} source={source_state} len={length:.6} name={file_stem} verdict=rolled-back"
            );
            return Err("imported take did not keep the audio source".into());
        }
        // One log line states the item / take / source status; region binding is logged by the
        // plugin's receipt pump (it knows the ARA graph), this reports host-side facts only.
        log::info!(
            "[import] item={guid} takes={takes} active={active_guid} source={source_state} len={length:.6} name={file_stem} verdict=ok"
        );
        checked(authorized, || unsafe { (write.update)(item) })?;
        checked(authorized, || unsafe { (write.arrange)() })?;
        created.committed = true;
        Ok(guid)
    }
}

/// `CountTrackMediaItems(MediaTrack*)` / `GetTrackMediaItem(MediaTrack*, int)`.
type CountItems = unsafe extern "C" fn(*mut c_void) -> i32;
type GetItemAt = unsafe extern "C" fn(*mut c_void, i32) -> *mut c_void;

/// Cap on items enumerated on a track for one import (same budget as manifest enumeration).
const MAX_ITEMS: i32 = 10_000;

/// `PCM_Source_BuildPeaks` `mode`: build only if missing (official value 0; 1 forces a
/// rebuild). A retry of the same import never recomputes a tens-of-MB `.reapeaks`.
const BUILD_PEAKS_IF_MISSING: i32 = 0;

/// Outcome of one peak kick; serves only the `[import] peaks` line and test assertions and
/// never changes whether the import succeeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PeakKick {
    /// The host answered the build progress directly (non-zero = done this round, 0 = more work).
    Built(i32),
    /// Went via the host action (an action has no return value).
    Action,
    /// The item is gone: the user undid the import; a normal end.
    Gone,
    /// Not kicked; the reason is here (`host-call` / `repeat` / `no-source` / `no-api`).
    Skipped(&'static str),
}

impl HostTrackTarget {
    /// Asks the host to build peaks once for a just-imported item. Rules:
    /// 1. never kick from inside another host call (`in_host_call()` is checked first, the
    ///    function itself enforces it);
    /// 2. kick each item once (`NativeHost::peaks_kicked`);
    /// 3. a missing item is not an error (the user may have undone the import).
    pub(crate) fn kick_peaks(
        &self,
        item_guid: &str,
        authorized: &impl Fn() -> bool,
    ) -> Result<PeakKick, String> {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if std::thread::current().id() != self.host.thread {
            return self
                .host
                .on_host(|| self.kick_peaks(item_guid, authorized))?;
        }
        if crate::host::in_host_call() {
            return Ok(PeakKick::Skipped("host-call"));
        }
        if self.host.peaks_kicked(item_guid) {
            return Ok(PeakKick::Skipped("repeat"));
        }
        let media = self
            .host
            .media
            .as_ref()
            .ok_or("REAPER media API unavailable")?;
        let Some(item) = self.imported_item(item_guid, authorized)? else {
            self.report_peaks(item_guid, "absent", PeakKick::Gone);
            return Ok(PeakKick::Gone);
        };
        let take = self.imported_take(item, authorized)?;
        let source = match take {
            None => None,
            Some(take) => Some(checked(authorized, || unsafe {
                (media.take_info)(take, c"P_SOURCE".as_ptr(), std::ptr::null_mut())
            })?),
        }
        .filter(|pointer| !pointer.is_null());
        let source_state = if source.is_some() { "ok" } else { "absent" };
        let kick = match (source, take, media.build_peaks) {
            (None, _, _) => PeakKick::Skipped("no-source"),
            (Some(source), _, Some(build)) => {
                // Guard this too: it is a new host call (the import ended long ago); the guard
                // only does timing and stall registration (peak building queues a short job).
                let _call = crate::host::HostCallGuard::enter("import.peaks");
                PeakKick::Built(checked(authorized, || unsafe {
                    build(source, BUILD_PEAKS_IF_MISSING)
                })?)
            }
            (Some(_), Some(take), None) => {
                let _call = crate::host::HostCallGuard::enter("import.peaks");
                self.host.run_item_action(
                    item,
                    take,
                    &super::host_action::BUILD_PEAKS,
                    authorized,
                )?;
                PeakKick::Action
            }
            // Source present but neither entry exists: degrade explicitly, not silently.
            (Some(_), None, None) => PeakKick::Skipped("no-api"),
        };
        self.report_peaks(item_guid, source_state, kick);
        if matches!(kick, PeakKick::Built(_) | PeakKick::Action) {
            self.host.remember_peaks_kick(item_guid);
        }
        Ok(kick)
    }

    /// Which take's source gets the peaks: active take first, else the first take. Not the active
    /// take alone because `GetActiveTake` ships only with `SplitApi` (the write capability bundle)
    /// while peaks do not depend on write-back; a new item has one take, the first.
    fn imported_take(
        &self,
        item: *mut c_void,
        authorized: &impl Fn() -> bool,
    ) -> Result<Option<*mut c_void>, String> {
        if let Some(split) = self.host.split.as_ref() {
            let take = checked(authorized, || unsafe { (split.active_take)(item) })?;
            if !take.is_null() {
                return Ok(Some(take));
            }
        }
        let Some(api) = self.host.take_enum.as_ref() else {
            return Ok(None);
        };
        let total = checked(authorized, || unsafe { (api.count)(item) })?;
        if total <= 0 {
            return Ok(None);
        }
        let take = checked(authorized, || unsafe { (api.at)(item, 0) })?;
        Ok((!take.is_null()).then_some(take))
    }

    /// The item on this track whose GUID equals `item_guid`; `None` without enumeration or when
    /// gone. By GUID, not the just-created pointer: after `import_audio` returns the host owns
    /// the item and a raw pointer may be stale, while the GUID is the host's own identity.
    fn imported_item(
        &self,
        item_guid: &str,
        authorized: &impl Fn() -> bool,
    ) -> Result<Option<*mut c_void>, String> {
        let Ok(count) = self
            .host
            .native_api::<CountItems>(c"CountTrackMediaItems", authorized)
        else {
            return Ok(None);
        };
        let Ok(at) = self
            .host
            .native_api::<GetItemAt>(c"GetTrackMediaItem", authorized)
        else {
            return Ok(None);
        };
        let geometry = self
            .host
            .geometry
            .as_ref()
            .ok_or("REAPER geometry API unavailable")?;
        let track = self.track as *mut c_void;
        let total = checked(authorized, || unsafe { count(track) })?;
        if !(0..=MAX_ITEMS).contains(&total) {
            return Err("host track item count budget exceeded".into());
        }
        for index in 0..total {
            let item = checked(authorized, || unsafe { at(track, index) })?;
            if item.is_null() {
                continue;
            }
            if read_guid(geometry.item_guid, item, authorized)
                .ok()
                .as_deref()
                == Some(item_guid)
            {
                return Ok(Some(item));
            }
        }
        Ok(None)
    }

    /// One `[import] peaks` line: which item, whether the source exists, the kick result. The
    /// result must be logged: the capability is invisible and the next frame may never come.
    fn report_peaks(&self, item_guid: &str, source_state: &str, kick: PeakKick) {
        match kick {
            PeakKick::Built(result) => {
                log::info!("[import] peaks guid={item_guid} source={source_state} result={result}")
            }
            PeakKick::Action => {
                log::info!("[import] peaks guid={item_guid} source={source_state} result=action")
            }
            PeakKick::Gone => {
                log::info!("[import] peaks guid={item_guid} source={source_state} result=gone")
            }
            PeakKick::Skipped(reason) => log::warn!(
                "[import] peaks guid={item_guid} source={source_state} result=skipped:{reason}"
            ),
        }
    }
}
