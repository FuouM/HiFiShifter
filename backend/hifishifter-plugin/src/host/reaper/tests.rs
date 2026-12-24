//! Native QI / vtable / raw function regressions; the fixture is not acceptance evidence of
//! real REAPER parent/API returns.
#[cfg(test)]
use super::media::PeakKick;
use super::*;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::CStr;
use std::sync::atomic::{AtomicU32, Ordering};

thread_local! {static ACTIVE:Cell<usize>=const {Cell::new(0)};}

/// One FX chain entry in the fake host (name / enabled / offline). Names are `&'static str`
/// because the fixture is constant data and a misspelt name should be a compile-time problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FxEntry {
    pub name: &'static str,
    pub enabled: bool,
    pub offline: bool,
}

impl FxEntry {
    /// This plugin's FX (class name matches `HiFiShifter`).
    pub const HFS: Self = Self {
        name: "VST3: HiFiShifter",
        enabled: true,
        offline: false,
    };
    /// A native FX unrelated to this plugin.
    pub const OTHER: Self = Self {
        name: "VST3: ReaEQ",
        enabled: true,
        offline: false,
    };
}

#[repr(C)]
pub struct Fixture {
    table: *const HostVtbl,
    refs: AtomicU32,
    take_token: u8,
    item_token: u8,
    track_token: u8,
    right_item_token: u8,
    right_take_token: u8,
    split_enabled: Cell<bool>,
    right_values: RefCell<Option<BTreeMap<&'static str, f64>>>,
    writer_enabled: Cell<bool>,
    take_volume: Cell<f64>,
    /// `SetEditCurPos2` 最近一次调用的 (time, moveview, seekplay)。
    pub edit_cursor: Cell<Option<(f64, bool, bool)>>,
    pub inventory_enabled: Cell<bool>,
    pub inventory_empty: Cell<bool>,
    /// Whether the multi-take enumeration interface (`GetMediaItemNumTakes` / `GetMediaItemTake`
    /// ...) is registered. Off by default: the inventory then presents only the active take.
    pub takes_enabled: Cell<bool>,
    /// Override of the `GetMediaItemNumTakes` return value (out-of-range / malformed budget).
    pub take_count_override: Cell<Option<i32>>,
    pub extra_takes: RefCell<Vec<Box<u8>>>,
    pub take_reversed: Cell<bool>,
    /// Whether `PCM_Source_GetSectionInfo` succeeds (false = direction unreadable, `None`).
    pub section_reports: Cell<bool>,
    /// Section bounds reported by `PCM_Source_GetSectionInfo` (updated by `SetItemStateChunk`
    /// per the `MODE` bits like REAPER: `MODE 3` = whole media, `MODE 0/2` = `STARTPOS`/`LENGTH`,
    /// non-section block = 0/0).
    pub take_section_start: Cell<f64>,
    pub take_section_length: Cell<f64>,
    /// Path from `GetMediaSourceFileName`; `None` = unreadable.
    pub source_file_name: RefCell<Option<String>>,
    undo_records: RefCell<Vec<std::ffi::CString>>,
    undo_position: Cell<i32>,
    /// `P_EXT:HiFiShifterUndoAnchor` text of the current project state (`None` = none).
    undo_anchor: RefCell<Option<String>>,
    media_enabled: Cell<bool>,
    media_sources: RefCell<Vec<Box<u8>>>,
    take_source: Cell<usize>,
    fail_media_take: Cell<bool>,
    media_path: RefCell<String>,
    extra_tracks: RefCell<Vec<Box<u8>>>,
    new_fx: RefCell<std::collections::HashSet<usize>>,
    fx_guid_bytes: [u8; 16],
    picker_paths: RefCell<Vec<String>>,
    pub valid: Cell<bool>,
    connection_host: Cell<bool>,
    /// The fake host accepts only the other IID layout (Wine / wrapper layer).
    alternate_iid_layout: Cell<bool>,
    calls: RefCell<Vec<String>>,
    revoke_at: Cell<usize>,
    change_at: Cell<usize>,
    missing: Cell<Option<&'static str>>,
    no_take: Cell<bool>,
    no_project: Cell<bool>,
    bad_type: Cell<Option<&'static str>>,
    values: RefCell<BTreeMap<&'static str, f64>>,
    markers: RefCell<Vec<(f64, f64, f64)>>,
    count_override: Cell<Option<i32>>,
    bad_marker: Cell<bool>,
    /// Whether `GUID` (shared by item and take) returns a malformed string. Visible across
    /// modules so the inventory tests can reproduce "every take geometry unreadable" (see the
    /// empty-table guard of `ui_inventory`).
    pub bad_guid: Cell<bool>,
    change: Cell<i32>,
    /// Track-level `GetMediaTrackInfo_Value` reading. The fixture does not distinguish field
    /// names (`IP_TRACKNUMBER` and `I_FOLDERDEPTH` share it); default 1. Tests that must tell a
    /// folder parent from a plain track set it explicitly.
    pub track_value: Cell<f64>,
    pub hook: RefCell<Option<(String, Box<dyn Fn()>)>>,
    /// Whether the `TrackFX_*` / `TakeFX_*` / `I_FXEN` readings are registered. A separate switch:
    /// the bypass reading is optional (`fx_bypass_state` is `Unknown` without it) and must not be
    /// tied to `media_enabled`.
    pub fx_api: Cell<bool>,
    pub fx_track_chain: RefCell<Vec<FxEntry>>,
    pub fx_take_chain: RefCell<Vec<FxEntry>>,
    pub fx_chain_on: Cell<bool>,
    pub take_fx_api: Cell<bool>,
    /// Command id reported for "Take: Toggle take pitch envelope" in the action table (default
    /// 41612). Changeable so "resolve by name" can be verified: a fixture-only id must still work.
    pub pitch_action_id: Cell<i32>,
    /// Which take `parent(2)` reports; 0 = main take (multi-take tests point it elsewhere).
    pub parent_take: Cell<usize>,
    pub item_state_enabled: Cell<bool>,
    /// Whether `SetItemStateChunk` **rejects** write-back like a real machine under take FX.
    pub item_state_write_refused: Cell<bool>,
    /// Whether the take envelope family (`GetTakeEnvelopeByName` / `*EnvelopeStateChunk` /
    /// actions) is registered.
    pub take_env_enabled: Cell<bool>,
    pub take_env_chunk: RefCell<Option<String>>,
    /// Item selection bit (`B_UISEL`); the action path changes and restores it.
    pub item_ui_selected: Cell<bool>,
    /// Item state chunk currently held by the fixture (`SetItemStateChunk` writes here).
    pub item_state_chunk: RefCell<String>,
}
impl Fixture {
    /// The fixture pointer is handed to `NativeHost` (the `IMainFactory` QI path) and drop order
    /// depends on test declaration order; releasing into freed memory would be a use-after-free
    /// that only shows on some allocators (glibc tcache). The fixture is process-level anyway, so
    /// it is deliberately leaked: one leak removes a whole class of order-dependent crashes.
    pub fn new() -> &'static Self {
        let value: &'static Self = Box::leak(Box::new(Self {
            table: &TABLE,
            refs: AtomicU32::new(1),
            take_token: 1,
            item_token: 2,
            track_token: 3,
            writer_enabled: Cell::new(false),
            take_volume: Cell::new(1.),
            edit_cursor: Cell::new(None),
            right_item_token: 4,
            right_take_token: 5,
            split_enabled: Cell::new(false),
            right_values: RefCell::new(None),
            inventory_enabled: Cell::new(false),
            inventory_empty: Cell::new(false),
            takes_enabled: Cell::new(false),
            take_count_override: Cell::new(None),
            extra_takes: RefCell::new(Vec::new()),
            take_reversed: Cell::new(false),
            section_reports: Cell::new(false),
            take_section_start: Cell::new(0.),
            take_section_length: Cell::new(0.),
            source_file_name: RefCell::new(None),
            undo_records: RefCell::new(vec![std::ffi::CString::new("Initial state").unwrap()]),
            undo_position: Cell::new(0),
            undo_anchor: RefCell::new(None),
            media_enabled: Cell::new(false),
            media_sources: RefCell::new(Vec::new()),
            take_source: Cell::new(0),
            fail_media_take: Cell::new(false),
            media_path: RefCell::new(String::new()),
            extra_tracks: RefCell::new(Vec::new()),
            new_fx: RefCell::new(Default::default()),
            fx_guid_bytes: [4; 16],
            picker_paths: RefCell::new(Vec::new()),
            valid: Cell::new(true),
            connection_host: Cell::new(false),
            alternate_iid_layout: Cell::new(false),
            calls: RefCell::new(Vec::new()),
            revoke_at: Cell::new(0),
            change_at: Cell::new(0),
            missing: Cell::new(None),
            no_take: Cell::new(false),
            no_project: Cell::new(false),
            bad_type: Cell::new(None),
            values: RefCell::new(BTreeMap::from([
                ("D_POSITION", 1.),
                ("D_VOL", 1.),
                ("D_LENGTH", 4.),
                ("D_SNAPOFFSET", 0.),
                ("I_GROUPID", 0.),
                ("D_STARTOFFS", 0.),
                // The action path temporarily switches the active take.
                ("I_CURTAKE", 0.),
                ("D_PLAYRATE", 0.5),
                ("B_PPITCH", 1.),
                ("I_CHANMODE", 2.),
                ("D_PITCH", 3.),
                ("C_BEATATTACHMODE", 1.),
                ("C_AUTOSTRETCH", 1.),
                ("B_MUTE", 0.),
                ("B_MUTE_ACTUAL", 0.),
                // The loop source is an item property (same source as the RPP LOOP line).
                ("B_LOOPSRC", 0.),
                ("D_FADEINLEN", 0.2),
                ("D_FADEOUTLEN", 0.3),
                ("D_FADEINLEN_AUTO", 0.4),
                ("D_FADEOUTLEN_AUTO", 0.5),
                ("C_FADEINSHAPE", 1.),
                ("C_FADEOUTSHAPE", 6.),
                ("D_FADEINDIR", -0.1),
                ("D_FADEOUTDIR", 0.1),
                ("D_FADEINDIR_NEW", -0.2),
                ("D_FADEOUTDIR_NEW", 0.2),
                ("D_FADEINDIR2_NEW", -0.3),
                ("D_FADEOUTDIR2_NEW", 0.3),
            ])),
            markers: RefCell::new(vec![(-1., -2., 2.5), (6., 3., -2.5)]),
            count_override: Cell::new(None),
            bad_marker: Cell::new(false),
            bad_guid: Cell::new(false),
            change: Cell::new(-9),
            track_value: Cell::new(1.),
            hook: RefCell::new(None),
            fx_api: Cell::new(false),
            fx_track_chain: RefCell::new(Vec::new()),
            fx_take_chain: RefCell::new(Vec::new()),
            fx_chain_on: Cell::new(true),

            take_fx_api: Cell::new(false),
            pitch_action_id: Cell::new(41612),
            parent_take: Cell::new(0),
            item_state_enabled: Cell::new(false),
            item_state_write_refused: Cell::new(false),
            take_env_enabled: Cell::new(false),
            take_env_chunk: RefCell::new(None),
            item_ui_selected: Cell::new(false),
            item_state_chunk: RefCell::new(String::new()),
        }));
        ACTIVE.set(value as *const Self as usize);
        value
    }
    pub fn context(&self) -> *mut c_void {
        (self as *const Self as *mut Self).cast()
    }
    pub(crate) fn enable_split(&self) {
        self.split_enabled.set(true);
        self.writer_enabled.set(true);
    }
    /// Take volume is independent of the item (negative checks polarity).
    pub(crate) fn set_take_volume(&self, value: f64) {
        self.take_volume.set(value);
        self.change.set(self.change.get().wrapping_add(1));
    }
    fn right_item(&self) -> *mut c_void {
        (&self.right_item_token as *const u8 as *mut u8).cast()
    }
    fn right_take(&self) -> *mut c_void {
        (&self.right_take_token as *const u8 as *mut u8).cast()
    }
    fn project(&self) -> *mut c_void {
        self.context()
    }
    fn take(&self) -> *mut c_void {
        (&self.take_token as *const u8 as *mut u8).cast()
    }
    /// The take `parent(2)` reports now (main take by default).
    fn parent_take(&self) -> *mut c_void {
        let override_ = self.parent_take.get();
        if override_ == 0 {
            self.take()
        } else {
            override_ as *mut c_void
        }
    }
    fn item(&self) -> *mut c_void {
        (&self.item_token as *const u8 as *mut u8).cast()
    }
    fn track(&self) -> *mut c_void {
        (&self.track_token as *const u8 as *mut u8).cast()
    }
    pub fn enable_writer(&self) {
        self.writer_enabled.set(true);
    }
    /// Enable structure read/write (`Get/SetItemStateChunk`) with an initial chunk. Media and
    /// multi-take enumeration are enabled too: direction write-back needs chunk text, total media
    /// length (mirror axis) and the `PCM_Source_GetSectionInfo` direction bit.
    pub fn enable_item_state(&self, chunk: &str) {
        self.enable_media();
        self.takes_enabled.set(true);
        self.take_source.set(0x1000);
        self.section_reports.set(true);
        self.clear_markers();
        self.item_state_chunk.replace(chunk.to_string());
        self.item_state_enabled.set(true);
    }
    pub fn single_take_chunk(&self) -> String {
        "<ITEM\nPOSITION 0\nLENGTH 0.00009070294784580499\nSEL 1\n\
         IGUID {11111111-1111-1111-1111-111111111111}\n\
         SOFFS 0\nPLAYRATE 1 1 0\nGUID {22222222-2222-2222-2222-222222222222}\n\
         <SOURCE WAVE\nFILE \"ara://source\"\n>\n>\n"
            .to_string()
    }
    pub fn enable_media(&self) {
        self.enable_writer();
        self.media_enabled.set(true);
    }
    /// Register the multi-take interface with `extra` takes besides the active one.
    pub fn enable_takes(&self, extra: usize) {
        self.inventory_enabled.set(true);
        self.takes_enabled.set(true);
        // Direction reads need a non-null PCM_source: use a sentinel.
        self.take_source.set(0x1000);
        self.extra_takes.borrow_mut().clear();
        for _ in 0..extra {
            self.extra_takes.borrow_mut().push(Box::new(11));
        }
    }
    /// Simulate "the host moved the same processor to another chain": clear the take chain and
    /// put this plugin on the track chain.
    pub fn forget_and_rearm_as_track_fx(&self) {
        self.fx_take_chain.borrow_mut().clear();
        *self.fx_track_chain.borrow_mut() = vec![FxEntry::HFS];
    }
    pub fn num_takes(&self) -> i32 {
        self.take_count_override
            .get()
            .unwrap_or(1 + self.extra_takes.borrow().len() as i32)
    }
    pub fn take_at(&self, index: i32) -> *mut c_void {
        if index == 0 {
            return self.take();
        }
        let takes = self.extra_takes.borrow();
        takes
            .get(index as usize - 1)
            .map_or(std::ptr::null_mut(), |take| {
                (&**take as *const u8 as *mut u8).cast()
            })
    }
    pub fn extra_take_index(&self, pointer: *mut c_void) -> Option<usize> {
        self.extra_takes
            .borrow()
            .iter()
            .position(|take| std::ptr::eq(&**take as *const u8, pointer as *const u8))
            .map(|index| index + 1)
    }
    pub fn clear_markers(&self) {
        self.markers.borrow_mut().clear();
    }
    pub fn client(&self) -> NativeHost {
        unsafe { NativeHost::from_context(self.context(), || self.valid.get()) }.unwrap()
    }
    pub fn reset(&self) {
        self.calls.borrow_mut().clear();
        self.revoke_at.set(0);
        self.change_at.set(0);
        self.valid.set(true);
    }
    pub fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }
    /// Current `GetProjectStateChangeCount` reading; tests use it to pin "the host change count
    /// does not move" (take-level changes need a fallback path, see `FACTS_REFRESH_INTERVAL`).
    pub fn change_count(&self) -> i32 {
        self.change.get()
    }
    pub fn references(&self) -> u32 {
        self.refs.load(Ordering::Acquire)
    }
    pub fn enable_connection_host(&self) {
        self.connection_host.set(true);
    }
    /// Compare IIDs by the other layout (see the retry in `NativeHost::from_context`).
    pub fn force_alternate_iid_layout(&self) {
        self.alternate_iid_layout.set(true);
    }
    pub fn set_value(&self, name: &'static str, value: f64) {
        self.values.borrow_mut().insert(name, value);
        self.change.set(self.change.get().wrapping_add(1));
    }
    /// Read back a fixture field's current value (shares the table with `set_value`). Needed
    /// because `calls()` only shows which field was written, not the value. `set_item` only
    /// updates **existing** keys, so a missing key means the host write port ignored it.
    pub fn item_value(&self, name: &'static str) -> Option<f64> {
        self.values.borrow().get(name).copied()
    }
    fn record(&self, name: impl Into<String>) {
        assert!(
            self.valid.get(),
            "raw getter called after prior getter revoked authorization"
        );
        let name = name.into();
        self.calls.borrow_mut().push(name.clone());
        let index = self.calls.borrow().len();
        if self.revoke_at.get() == index {
            self.valid.set(false);
        }
        if self.change_at.get() == index {
            self.change.set(self.change.get().wrapping_add(1));
        }
        let matches = self
            .hook
            .borrow()
            .as_ref()
            .is_some_and(|(label, _)| *label == name);
        if matches {
            let (_, hook) = self.hook.borrow_mut().take().unwrap();
            hook();
        }
    }
    fn geometry(
        &self,
        client: &NativeHost,
    ) -> Result<crate::host::geometry::HostClipGeometry, String> {
        client.geometry(|| self.valid.get())
    }
}
fn fixture() -> &'static Fixture {
    unsafe { &*(ACTIVE.get() as *const Fixture) }
}
unsafe extern "system" fn query(this: *mut c_void, iid: *const u8, out: *mut *mut c_void) -> i32 {
    let f = unsafe { &*this.cast::<Fixture>() };
    f.record("QI");
    let requested = unsafe { std::slice::from_raw_parts(iid, 16) };
    // Real hosts compare IIDs by platform layout (Windows: COM/GUID; Linux / macOS: big-endian
    // per word). The fixture follows that; `force_alternate_iid_layout` swaps it to prove the
    // `from_context` fallback retry is not decoration.
    let own_iid = if f.alternate_iid_layout.get() {
        crate::vst3_abi::alternate_iid(IID)
    } else {
        crate::vst3_abi::platform_iid(IID)
    };
    let host_iid = crate::vst3_abi::platform_iid([0x58E595CC, 0xDB2D4969, 0x8B6AAF8C, 0x36A664E5]);
    if requested != own_iid && !(f.connection_host.get() && requested == host_iid) {
        unsafe {
            *out = std::ptr::null_mut();
        }
        return crate::vst3_abi::K_NO_INTERFACE;
    }
    unsafe {
        *out = this;
        add(this);
    }
    K_RESULT_OK
}
unsafe extern "system" fn add(this: *mut c_void) -> u32 {
    unsafe {
        (&*this.cast::<Fixture>())
            .refs
            .fetch_add(1, Ordering::AcqRel)
            + 1
    }
}
unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    unsafe {
        (&*this.cast::<Fixture>())
            .refs
            .fetch_sub(1, Ordering::AcqRel)
            - 1
    }
}
unsafe extern "system" fn parent(this: *mut c_void, selector: u32) -> *mut c_void {
    let f = unsafe { &*this.cast::<Fixture>() };
    f.record(format!("parent:{selector}"));
    match selector {
        3 if !f.no_project.get() => f.project(),
        2 if !f.no_take.get() => f.parent_take(),
        1 if f.media_enabled.get() => f.track(),
        _ => std::ptr::null_mut(),
    }
}
unsafe extern "system" fn api(_: *mut c_void, name: *const c_char) -> *mut c_void {
    let f = fixture();
    let name = unsafe { std::ffi::CStr::from_ptr(name) }.to_str().unwrap();
    f.record(format!("api:{name}"));
    if f.missing.get() == Some(name) {
        return std::ptr::null_mut();
    }
    let p = match name {
        "GetPlayPositionEx" | "GetCursorPositionEx" => position as *const (),
        "GetPlayStateEx" => state as *const (),
        "SetEditCurPos2" => set_edit_cur_pos2 as *const (),
        "GetAppVersion" => version as *const (),
        "ValidatePtr2" => validate as *const (),
        "GetMediaItemTake_Item" => item as *const (),
        "GetMediaItemInfo_Value" => item_value as *const (),
        "GetMediaItemTakeInfo_Value" => take_value as *const (),
        "GetSetMediaItemInfo_String" => item_guid as *const (),
        "GetSetMediaItemTakeInfo_String" => take_guid as *const (),
        "GetTakeNumStretchMarkers" => count as *const (),
        "GetTakeStretchMarker" => marker as *const (),
        "GetTakeStretchMarkerSlope" => slope as *const (),
        "GetProjectStateChangeCount" => change as *const (),
        "SetMediaItemInfo_Value" if f.writer_enabled.get() => set_item as *const (),
        "SetMediaItemTakeInfo_Value" if f.writer_enabled.get() => set_take as *const (),
        "GetMediaItem_Track" if f.writer_enabled.get() => item_track as *const (),
        "MoveMediaItemToTrack" if f.writer_enabled.get() => move_item as *const (),
        "SplitMediaItem" if f.split_enabled.get() => split_item as *const (),
        "GetActiveTake" if f.split_enabled.get() => split_active_take as *const (),
        "Undo_BeginBlock2" if f.writer_enabled.get() => undo_begin as *const (),
        "Undo_EndBlock2" if f.writer_enabled.get() => undo_end as *const (),
        "UpdateItemInProject" if f.writer_enabled.get() => update_item as *const (),
        "UpdateArrange" if f.writer_enabled.get() => update_arrange as *const (),
        "Undo_DoUndo2" if f.writer_enabled.get() => do_undo as *const (),
        "Undo_DoRedo2" if f.writer_enabled.get() => do_redo as *const (),
        "Undo_CanUndo2" if f.writer_enabled.get() => can_undo as *const (),
        "Undo_CanRedo2" if f.writer_enabled.get() => can_redo as *const (),
        "Undo_GetCurEntry" if f.writer_enabled.get() => undo_current as *const (),
        "Undo_GetNumEntries" if f.writer_enabled.get() => undo_count as *const (),
        "Undo_GetEntryDesc" if f.writer_enabled.get() => undo_entry as *const (),
        "PCM_Source_CreateFromFileEx" if f.media_enabled.get() => media_source as *const (),
        "PCM_Source_BuildPeaks" if f.media_enabled.get() => build_peaks as *const (),
        "PCM_Source_Destroy" if f.media_enabled.get() => media_destroy as *const (),
        "GetMediaSourceLength" if f.media_enabled.get() => media_length as *const (),
        "AddMediaItemToTrack" if f.media_enabled.get() => media_item as *const (),
        "AddTakeToMediaItem" if f.media_enabled.get() => media_take as *const (),
        "GetSetMediaItemTakeInfo" if f.media_enabled.get() => media_info as *const (),
        "DeleteTrackMediaItem" if f.media_enabled.get() => media_delete as *const (),
        "GetSetMediaTrackInfo_String" if f.media_enabled.get() => media_track_guid as *const (),
        "GetTrackMediaItem" if f.inventory_enabled.get() => inventory_item as *const (),
        "GetActiveTake" if f.inventory_enabled.get() => inventory_take as *const (),
        "GetTakeName" if f.inventory_enabled.get() => inventory_name as *const (),
        "GetMediaItemNumTakes" if f.takes_enabled.get() => num_takes as *const (),
        "GetMediaItemTake" if f.takes_enabled.get() => take_at as *const (),
        "GetMediaItemTake_Source" if f.takes_enabled.get() => take_source as *const (),
        "PCM_Source_GetSectionInfo" if f.takes_enabled.get() => section_info as *const (),
        "GetMediaSourceFileName" if f.takes_enabled.get() => source_file_name as *const (),
        "GetMediaTrackInfo_Value" if f.inventory_enabled.get() || f.fx_api.get() => {
            inventory_track_value as *const ()
        }
        "GetItemStateChunk" if f.item_state_enabled.get() => get_item_state as *const (),
        "GetTakeEnvelopeByName" if f.take_env_enabled.get() => get_take_envelope as *const (),
        "GetEnvelopeStateChunk" if f.take_env_enabled.get() => get_envelope_state as *const (),
        "SetEnvelopeStateChunk" if f.take_env_enabled.get() => set_envelope_state as *const (),
        "kbd_enumerateActions" if f.take_env_enabled.get() => enumerate_actions as *const (),
        "CountSelectedMediaItems" if f.take_env_enabled.get() => count_selected as *const (),
        "GetSelectedMediaItem" if f.take_env_enabled.get() => selected_item as *const (),
        "SelectAllMediaItems" if f.take_env_enabled.get() => select_all as *const (),
        "SetMediaItemSelected" if f.take_env_enabled.get() => set_item_selected as *const (),
        "IsMediaItemSelected" if f.take_env_enabled.get() => item_is_selected as *const (),
        "SectionFromUniqueID" if f.take_env_enabled.get() => section_from_unique_id as *const (),
        "kbd_getTextFromCmd" if f.take_env_enabled.get() => action_text as *const (),
        "Main_OnCommandEx" if f.take_env_enabled.get() => run_command_ex as *const (),
        "Main_OnCommand" if f.take_env_enabled.get() => run_command as *const (),
        "SetItemStateChunk" if f.item_state_enabled.get() => set_item_state as *const (),
        "genGuid" if f.item_state_enabled.get() => gen_guid as *const (),
        "guidToString" if f.item_state_enabled.get() => guid_to_string as *const (),
        "GetUserFileNameForRead" if f.media_enabled.get() => media_picker as *const (),
        "GetUserFileName" if f.media_enabled.get() => multi_picker as *const (),
        "InsertTrackInProject" if f.media_enabled.get() => insert_track as *const (),
        "CountTracks" if f.media_enabled.get() => count_tracks as *const (),
        "GetTrack" if f.media_enabled.get() => get_track as *const (),
        "TrackFX_AddByName" if f.media_enabled.get() => add_fx as *const (),
        "DeleteTrack" if f.media_enabled.get() => delete_track as *const (),
        "CountTrackMediaItems" if f.media_enabled.get() => count_track_items as *const (),
        "TrackFX_GetCount" if f.fx_api.get() || f.media_enabled.get() => fx_count as *const (),
        "TrackFX_GetFXGUID" if f.media_enabled.get() => fx_guid as *const (),
        "TrackFX_GetEnabled" if f.fx_api.get() => fx_enabled as *const (),
        "TrackFX_GetOffline" if f.fx_api.get() => fx_offline as *const (),
        "TrackFX_GetFXName" if f.fx_api.get() => fx_name as *const (),
        "TakeFX_GetCount" if f.fx_api.get() && f.take_fx_api.get() => take_fx_count as *const (),
        "TakeFX_GetEnabled" if f.fx_api.get() && f.take_fx_api.get() => {
            take_fx_enabled as *const ()
        }
        "TakeFX_GetOffline" if f.fx_api.get() && f.take_fx_api.get() => {
            take_fx_offline as *const ()
        }
        "TakeFX_GetFXName" if f.fx_api.get() && f.take_fx_api.get() => take_fx_name as *const (),
        _ => std::ptr::null(),
    };
    p as *mut c_void
}
// The fixture uses the new axis of REAPER 7.81.
//
// Thread-local, not a fixture field: `version()` runs before the fixture is installed and
// `fixture()` dereferences the raw pointer in `ACTIVE` (null would segfault).
thread_local! {
    static APP_VERSION: Cell<&'static std::ffi::CStr> = const { Cell::new(c"7.81/x64") };
}

unsafe extern "C" fn version() -> *const c_char {
    APP_VERSION.with(|value| value.get().as_ptr())
}

/// B_MUTE is the effective mute after the item solo override.
#[test]
fn effective_item_mute_uses_host_solo_override_not_raw_mute() {
    let fixture = Fixture::new();
    let client = fixture.client();
    assert!(!fixture.geometry(&client).unwrap().muted);
    fixture.set_value("B_MUTE", 1.);
    fixture.set_value("B_MUTE_ACTUAL", 1.);
    assert!(fixture.geometry(&client).unwrap().muted);
    fixture.set_value("B_MUTE", 0.);
    assert!(
        !fixture.geometry(&client).unwrap().muted,
        "item solo覆盖必须与宿主有效状态一致"
    );
}
unsafe extern "system" fn extended(
    _: *mut c_void,
    _: u32,
    _: *mut c_void,
    _: *mut c_void,
    _: *mut c_void,
) -> *mut c_void {
    panic!("unverified extended opcode must not be queried")
}
static TABLE: HostVtbl = HostVtbl {
    base: UnknownVtbl {
        query,
        add,
        release,
    },
    api,
    parent,
    extended,
};
unsafe extern "C" fn position(project: *mut c_void) -> f64 {
    let f = fixture();
    assert_eq!(project, f.project());
    f.record("position");
    2.5
}
unsafe extern "C" fn state(project: *mut c_void) -> i32 {
    let f = fixture();
    assert_eq!(project, f.project());
    f.record("state");
    1
}
unsafe extern "C" fn set_edit_cur_pos2(
    project: *mut c_void,
    time: f64,
    moveview: bool,
    seekplay: bool,
) {
    let f = fixture();
    assert_eq!(project, f.project());
    f.record("set_edit_cur_pos2");
    f.edit_cursor.set(Some((time, moveview, seekplay)));
}
unsafe extern "C" fn change(project: *mut c_void) -> i32 {
    let f = fixture();
    assert_eq!(project, f.project());
    f.record("change");
    f.change.get()
}
unsafe extern "C" fn validate(
    project: *mut c_void,
    object: *mut c_void,
    kind: *const c_char,
) -> bool {
    let f = fixture();
    assert_eq!(project, f.project());
    let kind = unsafe { std::ffi::CStr::from_ptr(kind) }.to_str().unwrap();
    f.record(format!("validate:{kind}"));
    if f.bad_type.get() == Some(kind) {
        return false;
    }
    match kind {
        "ReaProject*" => object == f.project(),
        "MediaItem_Take*" => {
            object == f.take()
                || (f.right_values.borrow().is_some() && object == f.right_take())
                || f.extra_take_index(object).is_some()
        }
        "MediaItem*" => {
            object == f.item() || (f.right_values.borrow().is_some() && object == f.right_item())
        }
        "PCM_source*" => object == f.take_source.get() as *mut c_void,
        "MediaTrack*" => {
            object == f.track()
                || f.extra_tracks
                    .borrow()
                    .iter()
                    .any(|track| std::ptr::eq(&**track as *const u8, object as *const u8))
        }
        _ => false,
    }
}
unsafe extern "C" fn item(take: *mut c_void) -> *mut c_void {
    let f = fixture();
    if take == f.right_take() {
        f.record("right-item");
        return f.right_item();
    }
    // The other takes of one item share the item pointer: exactly the take enumeration semantics.
    if f.extra_take_index(take).is_some() {
        f.record("take-item");
        return f.item();
    }
    assert_eq!(take, f.take());
    f.record("item");
    f.item()
}
fn value(object: *mut c_void, name: *const c_char, is_take: bool) -> f64 {
    let f = fixture();
    if is_take && unsafe { CStr::from_ptr(name) } == c"D_VOL" {
        f.record("D_VOL");
        return f.take_volume.get();
    }
    // The host returns 0.0 for **unknown** parameters: real REAPER behaviour, not laziness. The
    // take-FX "not bypassed but silent" bug came from reading `B_TAKEFX`, which does not exist on
    // takes, as "chain off". Copying it lets tests catch such reads on the spot.
    if is_take {
        let name = unsafe { CStr::from_ptr(name) }.to_str().unwrap();
        if !f.values.borrow().contains_key(name) {
            f.record(format!("unknown-take-param:{name}"));
            return 0.0;
        }
    }
    if object
        == if is_take {
            f.right_take()
        } else {
            f.right_item()
        }
    {
        let name = unsafe { CStr::from_ptr(name) }.to_str().unwrap();
        f.record(name);
        return f.right_values.borrow().as_ref().unwrap()[name];
    }
    // Extra takes share the main take's value table: these tests verify enumeration / identity /
    // direction, not per-take values.
    if is_take && f.extra_take_index(object).is_some() {
        let name = unsafe { CStr::from_ptr(name) }.to_str().unwrap();
        f.record(name);
        return f.values.borrow()[name];
    }
    assert_eq!(object, if is_take { f.take() } else { f.item() });
    let name = unsafe { std::ffi::CStr::from_ptr(name) }.to_str().unwrap();
    f.record(name);
    // The action path reads/writes `B_UISEL`.
    if !is_take && name == "B_UISEL" {
        return if f.item_ui_selected.get() { 1. } else { 0. };
    }
    f.values.borrow()[name]
}
unsafe extern "C" fn item_value(object: *mut c_void, name: *const c_char) -> f64 {
    value(object, name, false)
}
unsafe extern "C" fn take_value(object: *mut c_void, name: *const c_char) -> f64 {
    value(object, name, true)
}
/// Typed-setter boundary fixture: records host writes.
unsafe extern "C" fn set_item(object: *mut c_void, name: *const c_char, value: f64) -> bool {
    let f = fixture();
    assert_eq!(object, f.item());
    let name = unsafe { CStr::from_ptr(name) }.to_str().unwrap();
    f.record(format!("write-item:{name}"));
    if name == "B_UISEL" {
        f.item_ui_selected.set(value != 0.0);
        return true;
    }
    let mut values = f.values.borrow_mut();
    let key = values.keys().find(|key| **key == name).copied();
    if let Some(key) = key {
        values.insert(key, value);
    }
    f.change.set(f.change.get().wrapping_add(1));
    true
}
unsafe extern "C" fn set_take(object: *mut c_void, name: *const c_char, value: f64) -> bool {
    let f = fixture();
    // Per-take write-back (sibling take channel mode) uses the same entry; extra takes share the
    // main value table, as in `value`.
    assert!(
        object == f.take() || f.extra_take_index(object).is_some(),
        "take field writes must target an enumerated take"
    );
    let name = unsafe { CStr::from_ptr(name) }.to_str().unwrap();
    f.record(format!("write-take:{name}"));
    // Take volume has its own slot (see `take_volume`), independent of the item's `D_VOL`, or
    // "clip volume edit changed take polarity" regressions would be invisible; writes must land
    // there too, or `take_gain` stays at the initial value.
    if name == "D_VOL" {
        f.take_volume.set(value);
        f.change.set(f.change.get().wrapping_add(1));
        // Return after writing: the read path intercepts a take's D_VOL separately (see `value`),
        // so this slot must never also land in the shared item table, which would fake the defect
        // the test wants to disprove.
        return true;
    }
    let mut values = f.values.borrow_mut();
    let key = values.keys().find(|key| **key == name).copied();
    if let Some(key) = key {
        values.insert(key, value);
    }
    f.change.set(f.change.get().wrapping_add(1));
    true
}
unsafe extern "C" fn item_track(item: *mut c_void) -> *mut c_void {
    let f = fixture();
    assert!(item == f.item() || item == f.right_item());
    f.record("item-track");
    f.track()
}
/// Simulates the official split semantics: the left item keeps its GUID, the right item gets a
/// new GUID and a source start advanced by the rate.
unsafe extern "C" fn split_item(item: *mut c_void, position: f64) -> *mut c_void {
    let f = fixture();
    assert_eq!(item, f.item());
    f.record("split-item");
    let mut left = f.values.borrow_mut();
    let delta = position - left["D_POSITION"];
    let mut right = left.clone();
    right.insert("D_POSITION", position);
    right.insert("D_LENGTH", left["D_LENGTH"] - delta);
    right.insert(
        "D_STARTOFFS",
        left["D_STARTOFFS"] + delta * left["D_PLAYRATE"],
    );
    left.insert("D_LENGTH", delta);
    *f.right_values.borrow_mut() = Some(right);
    f.change.set(f.change.get().wrapping_add(1));
    f.right_item()
}
unsafe extern "C" fn split_active_take(item: *mut c_void) -> *mut c_void {
    let f = fixture();
    assert_eq!(item, f.right_item());
    f.record("split-active-take");
    f.right_take()
}
unsafe extern "C" fn move_item(item: *mut c_void, track: *mut c_void) -> bool {
    let f = fixture();
    assert_eq!(item, f.item());
    assert_eq!(track, f.track());
    f.record("move-item");
    true
}
unsafe extern "C" fn undo_begin(project: *mut c_void) {
    let f = fixture();
    assert_eq!(project, f.project());
    f.record("undo-begin");
}
unsafe extern "C" fn undo_end(project: *mut c_void, label: *const c_char, flags: i32) {
    let f = fixture();
    assert_eq!(project, f.project());
    assert_eq!(flags, -1);
    f.record("undo-end");
    let mut records = f.undo_records.borrow_mut();
    records.truncate(f.undo_position.get() as usize + 1);
    records.push(unsafe { CStr::from_ptr(label) }.to_owned());
    f.undo_position.set(records.len() as i32 - 1);
    f.change.set(f.change.get().wrapping_add(1));
}
unsafe extern "C" fn undo_current(project: *mut c_void) -> i32 {
    let f = fixture();
    assert_eq!(project, f.project());
    f.record("undo-current");
    f.undo_position.get()
}
unsafe extern "C" fn undo_count(project: *mut c_void) -> i32 {
    let f = fixture();
    assert_eq!(project, f.project());
    f.undo_records.borrow().len() as i32
}
unsafe extern "C" fn undo_entry(project: *mut c_void, index: i32) -> *const c_char {
    let f = fixture();
    assert_eq!(project, f.project());
    f.record(format!("undo-entry:{index}"));
    if index < 0 {
        return c"".as_ptr();
    }
    f.undo_records
        .borrow()
        .get(index as usize)
        .map_or(c"".as_ptr(), |s| s.as_ptr())
}
unsafe extern "C" fn can_undo(project: *mut c_void) -> *const c_char {
    let f = fixture();
    assert_eq!(project, f.project());
    if f.undo_position.get() > 0 {
        unsafe { undo_entry(project, f.undo_position.get()) }
    } else {
        std::ptr::null()
    }
}
unsafe extern "C" fn can_redo(project: *mut c_void) -> *const c_char {
    let f = fixture();
    assert_eq!(project, f.project());
    if f.undo_position.get() + 1 < f.undo_records.borrow().len() as i32 {
        unsafe { undo_entry(project, f.undo_position.get() + 1) }
    } else {
        std::ptr::null()
    }
}
unsafe extern "C" fn do_undo(project: *mut c_void) -> i32 {
    let f = fixture();
    assert_eq!(project, f.project());
    f.record("undo-action");
    if f.undo_position.get() > 0 {
        f.undo_position.set(f.undo_position.get() - 1);
        f.change.set(f.change.get().wrapping_add(1));
        1
    } else {
        0
    }
}
unsafe extern "C" fn do_redo(project: *mut c_void) -> i32 {
    let f = fixture();
    assert_eq!(project, f.project());
    f.record("redo-action");
    if f.undo_position.get() + 1 < f.undo_records.borrow().len() as i32 {
        f.undo_position.set(f.undo_position.get() + 1);
        f.change.set(f.change.get().wrapping_add(1));
        1
    } else {
        0
    }
}
unsafe extern "C" fn media_source(path: *const c_char, force: bool) -> *mut c_void {
    let f = fixture();
    assert!(force);
    f.record("media-source-create");
    *f.media_path.borrow_mut() = unsafe { CStr::from_ptr(path) }.to_str().unwrap().into();
    let mut source = Box::new(7_u8);
    let pointer = (&mut *source as *mut u8).cast();
    f.media_sources.borrow_mut().push(source);
    pointer
}
/// `int PCM_Source_BuildPeaks(PCM_source* src, int mode)`: only answers "this round is done".
/// It asserts `mode == 0`: 1 forces a rebuild and would recompute a whole peak file when an item
/// is imported twice.
unsafe extern "C" fn build_peaks(source: *mut c_void, mode: i32) -> i32 {
    let f = fixture();
    assert_eq!(mode, 0, "缺才建，不强制重建");
    assert_eq!(
        source as usize,
        f.take_source.get(),
        "峰值必须建在活动 take 的那个源上"
    );
    f.record("build-peaks");
    1
}

unsafe extern "C" fn media_destroy(pointer: *mut c_void) {
    let f = fixture();
    f.record("media-source-destroy");
    let mut sources = f.media_sources.borrow_mut();
    let index = sources
        .iter()
        .position(|source| std::ptr::eq(&**source as *const u8, pointer as *const u8))
        .expect("source must be owned and destroyed once");
    sources.remove(index);
}
unsafe extern "C" fn media_length(_source: *mut c_void, qn: *mut bool) -> f64 {
    fixture().record("media-length");
    unsafe { *qn = false };
    2.
}
unsafe extern "C" fn media_item(track: *mut c_void) -> *mut c_void {
    let f = fixture();
    assert_eq!(track, f.track());
    f.record("media-item-create");
    f.item()
}
unsafe extern "C" fn media_take(item: *mut c_void) -> *mut c_void {
    let f = fixture();
    assert_eq!(item, f.item());
    f.record("media-take-create");
    if f.fail_media_take.get() {
        std::ptr::null_mut()
    } else {
        f.take()
    }
}
unsafe extern "C" fn media_info(
    take: *mut c_void,
    name: *const c_char,
    new: *mut c_void,
) -> *mut c_void {
    let f = fixture();
    assert_eq!(take, f.take());
    assert_eq!(unsafe { CStr::from_ptr(name) }, c"P_SOURCE");
    if new.is_null() {
        f.record("media-source-read");
        f.take_source.get() as *mut c_void
    } else {
        f.record("media-source-attach");
        f.take_source.replace(new as usize) as *mut c_void
    }
}
unsafe extern "C" fn media_delete(track: *mut c_void, item: *mut c_void) -> bool {
    let f = fixture();
    assert_eq!(track, f.track());
    assert_eq!(item, f.item());
    f.record("media-item-delete");
    let source = f.take_source.replace(0);
    if source != 0 {
        unsafe { media_destroy(source as *mut c_void) };
    }
    true
}
unsafe extern "C" fn media_track_guid(
    track: *mut c_void,
    name: *const c_char,
    buffer: *mut c_char,
    set: bool,
) -> bool {
    let f = fixture();
    if set {
        let key = unsafe { CStr::from_ptr(name) }.to_str().unwrap_or("");
        // Undo anchor: private P_EXT string (the only key `set_undo_anchor` writes).
        if key == "P_EXT:HiFiShifterUndoAnchor" {
            let value = unsafe { CStr::from_ptr(buffer) }
                .to_string_lossy()
                .into_owned();
            f.record(format!("undo-anchor:{value}"));
            *f.undo_anchor.borrow_mut() = Some(value);
            return true;
        }
        assert_eq!(key, "P_NAME");
        f.record("track-name");
        return true;
    }
    if unsafe { CStr::from_ptr(name) } == c"P_EXT:HiFiShifterUndoAnchor" {
        let anchor = f.undo_anchor.borrow().clone();
        return match anchor {
            Some(anchor) => {
                let bytes = anchor.as_bytes();
                assert!(
                    bytes.len() + 1 < 64,
                    "anchor text must fit the fixed buffer"
                );
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer as *mut u8, bytes.len());
                    *buffer.add(bytes.len()) = 0;
                }
                true
            }
            None => false,
        };
    }
    if unsafe { CStr::from_ptr(name) } == c"P_NAME" {
        let text = c"Inventory track";
        unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr(), buffer, text.to_bytes_with_nul().len());
        }
        return true;
    }
    assert_eq!(unsafe { CStr::from_ptr(name) }, c"GUID");
    f.record("track-guid");
    let guid = if track == f.track() {
        std::ffi::CString::new("{33333333-3333-3333-3333-333333333333}").unwrap()
    } else {
        let tracks = f.extra_tracks.borrow();
        let index = tracks
            .iter()
            .position(|t| std::ptr::eq(&**t as *const u8, track as *const u8))
            .unwrap();
        std::ffi::CString::new(format!("{{44444444-4444-4444-4444-{:012}}}", index + 1)).unwrap()
    };
    unsafe {
        std::ptr::copy_nonoverlapping(guid.as_ptr(), buffer, guid.to_bytes_with_nul().len());
    }
    true
}
unsafe extern "C" fn media_picker(
    _path: *mut c_char,
    _title: *const c_char,
    _ext: *const c_char,
) -> bool {
    fixture().record("media-picker");
    false
}
unsafe extern "C" fn multi_picker(
    mode: i32,
    _caption: *const c_char,
    _initial: *const c_char,
    _extensions: *const c_char,
    buffer: *mut c_char,
    size: i32,
) -> bool {
    let f = fixture();
    assert!((1..=2).contains(&mode));
    f.record("media-multi-picker");
    let paths = f.picker_paths.borrow();
    if paths.is_empty() {
        return false;
    }
    let value = std::ffi::CString::new(paths.join("|")).unwrap();
    assert!(value.to_bytes_with_nul().len() < size as usize);
    unsafe {
        std::ptr::copy_nonoverlapping(value.as_ptr(), buffer, value.to_bytes_with_nul().len());
    }
    true
}
unsafe extern "C" fn count_tracks(project: *mut c_void) -> i32 {
    let f = fixture();
    assert_eq!(project, f.project());
    f.record("count-tracks");
    1 + f.extra_tracks.borrow().len() as i32
}
unsafe extern "C" fn get_track(project: *mut c_void, index: i32) -> *mut c_void {
    let f = fixture();
    assert_eq!(project, f.project());
    f.record(format!("get-track:{index}"));
    if index == 0 {
        f.track()
    } else {
        f.extra_tracks
            .borrow()
            .get(index as usize - 1)
            .map_or(std::ptr::null_mut(), |track| {
                (&**track as *const u8 as *mut u8).cast()
            })
    }
}
unsafe extern "C" fn insert_track(project: *mut c_void, index: i32, flags: i32) {
    let f = fixture();
    assert_eq!(project, f.project());
    assert_eq!(flags, 0);
    // Track 0 is always the FX track, so valid insert points start at 1.
    let len = f.extra_tracks.borrow().len() as i32;
    assert!(
        (1..=len + 1).contains(&index),
        "insert index must land at/after the FX track: {index}"
    );
    f.record(format!("insert-track:{index}"));
    f.extra_tracks
        .borrow_mut()
        .insert(index as usize - 1, Box::new(9));
    f.change.set(f.change.get().wrapping_add(1));
}
unsafe extern "C" fn add_fx(
    track: *mut c_void,
    name: *const c_char,
    record: bool,
    index: i32,
) -> i32 {
    let f = fixture();
    assert_eq!(unsafe { CStr::from_ptr(name) }, c"VST3:HiFiShifter");
    assert!(!record);
    assert_eq!(index, -1000);
    f.record("add-hfs-first-fx");
    f.new_fx.borrow_mut().insert(track as usize);
    0
}
unsafe extern "C" fn delete_track(track: *mut c_void) {
    let f = fixture();
    f.record("delete-created-track");
    let mut tracks = f.extra_tracks.borrow_mut();
    let index = tracks
        .iter()
        .position(|t| std::ptr::eq(&**t as *const u8, track as *const u8))
        .unwrap();
    tracks.remove(index);
    f.new_fx.borrow_mut().remove(&(track as usize));
    f.change.set(f.change.get().wrapping_add(1));
}
unsafe extern "C" fn count_track_items(_track: *mut c_void) -> i32 {
    let f = fixture();
    i32::from(f.inventory_enabled.get() && !f.inventory_empty.get())
}
unsafe extern "C" fn inventory_item(track: *mut c_void, index: i32) -> *mut c_void {
    let f = fixture();
    assert_eq!(track, f.track());
    assert_eq!(index, 0);
    f.item()
}
unsafe extern "C" fn inventory_take(item: *mut c_void) -> *mut c_void {
    let f = fixture();
    assert_eq!(item, f.item());
    f.take()
}
unsafe extern "C" fn inventory_name(_take: *mut c_void) -> *const c_char {
    c"short voice".as_ptr()
}
unsafe extern "C" fn inventory_track_value(track: *mut c_void, name: *const c_char) -> f64 {
    let f = fixture();
    assert_eq!(track, f.track());
    // Dispatch here: `GetMediaTrackInfo_Value` serves both folder readings and the chain master
    // switch; answering by **field name** keeps "folder depth" and "FX chain off" independent.
    if unsafe { CStr::from_ptr(name) } == c"I_FXEN" {
        f.record("fx-chain-enabled");
        return if f.fx_chain_on.get() { 1. } else { 0. };
    }
    f.track_value.get()
}
unsafe extern "C" fn num_takes(item: *mut c_void) -> i32 {
    let f = fixture();
    // The right half has as many takes as the left (REAPER gives both new items all takes).
    if item == f.right_item() {
        f.record("num-takes-right");
        return f.num_takes();
    }
    assert_eq!(item, f.item());
    f.record("num-takes");
    f.num_takes()
}
unsafe extern "C" fn take_at(item: *mut c_void, index: i32) -> *mut c_void {
    let f = fixture();
    if item == f.right_item() {
        f.record(format!("take-at-right:{index}"));
        // The fixture builds only **one** right-half take at the same ordinal (the instance sits
        // on the last take); other ordinals return null, so callers must refuse rather than fall
        // back to the active take.
        if index == f.num_takes() - 1 {
            return f.right_take();
        }
        return std::ptr::null_mut();
    }
    assert_eq!(item, f.item());
    f.record(format!("take-at:{index}"));
    if index < 0 || index >= f.num_takes() {
        return std::ptr::null_mut();
    }
    f.take_at(index)
}
unsafe extern "C" fn take_source(take: *mut c_void) -> *mut c_void {
    let f = fixture();
    f.record("take-source");
    assert!(
        take == f.take() || f.extra_take_index(take).is_some() || take == f.right_take(),
        "source read must be for an enumerated take"
    );
    f.take_source.get() as *mut c_void
}
unsafe extern "C" fn section_info(
    source: *mut c_void,
    offset: *mut f64,
    length: *mut f64,
    reversed: *mut bool,
) -> bool {
    let f = fixture();
    assert_eq!(source, f.take_source.get() as *mut c_void);
    f.record("section-info");
    if !f.section_reports.get() {
        return false;
    }
    unsafe {
        *offset = f.take_section_start.get();
        *length = f.take_section_length.get();
        *reversed = f.take_reversed.get();
    }
    true
}

/// Fixture envelope handle: non-null means "this take has a Pitch envelope".
const ENVELOPE_HANDLE: usize = 0xE70E;

unsafe extern "C" fn get_take_envelope(
    take: *mut c_void,
    name: *const std::ffi::c_char,
) -> *mut c_void {
    let f = fixture();
    assert_eq!(take, f.take());
    let name = unsafe { CStr::from_ptr(name) }.to_str().unwrap();
    f.record(format!("get-take-envelope:{name}"));
    if f.take_env_chunk.borrow().is_some() {
        ENVELOPE_HANDLE as *mut c_void
    } else {
        std::ptr::null_mut()
    }
}

unsafe extern "C" fn get_envelope_state(
    envelope: *mut c_void,
    buffer: *mut std::ffi::c_char,
    size: i32,
    _is_undo: bool,
) -> bool {
    let f = fixture();
    assert_eq!(envelope as usize, ENVELOPE_HANDLE);
    f.record("get-envelope-state");
    let stored = f.take_env_chunk.borrow().clone();
    let Some(text) = stored else {
        return false;
    };
    let bytes = text.as_bytes();
    if size <= 0 || bytes.len() + 1 > size as usize {
        return false;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(
            bytes.as_ptr().cast::<std::ffi::c_char>(),
            buffer,
            bytes.len(),
        );
        *buffer.add(bytes.len()) = 0;
    }
    true
}

/// `SetEnvelopeStateChunk(TrackEnvelope*, const char*, bool)`. A block with a header and no
/// points is stored as `None`: on a real machine it makes the host delete the whole envelope.
unsafe extern "C" fn set_envelope_state(
    envelope: *mut c_void,
    text: *const std::ffi::c_char,
    _is_undo: bool,
) -> bool {
    let f = fixture();
    assert_eq!(envelope as usize, ENVELOPE_HANDLE);
    f.record("set-envelope-state");
    if text.is_null() {
        return false;
    }
    let chunk = unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .to_string();
    let has_points = chunk
        .lines()
        .any(|line| line.split_whitespace().next() == Some("PT"));
    f.take_env_chunk
        .replace(if has_points { Some(chunk) } else { None });
    true
}

const SECTION_HANDLE: usize = 0x5EC7;

/// The fixture action table: one unrelated action + the two this plugin needs. The unrelated
/// action comes first so "matching the wrong position" is caught (the real code enumerates by
/// index and matches by name).
fn action_table() -> [(&'static std::ffi::CStr, i32); 4] {
    [
        (c"File: New project", 40023),
        (
            c"Take: Toggle take pitch envelope",
            fixture().pitch_action_id.get(),
        ),
        (c"Item properties: Toggle take reverse", 41051),
        // Public name of the peaks fallback (resolved by name, not number).
        (c"Item: Build peaks for selected items", 40047),
    ]
}

/// `SectionFromUniqueID(int)`: only the main action section (0).
unsafe extern "C" fn section_from_unique_id(unique: i32) -> *mut c_void {
    if unique == 0 {
        SECTION_HANDLE as *mut c_void
    } else {
        std::ptr::null_mut()
    }
}

/// `int kbd_enumerateActions(KbdSectionInfo*, int idx, const char** nameOut)`. The signature
/// copies the real machine: the out parameter is a **pointer to the name**, not a character
/// buffer, so reading it as a buffer (the field bug) is caught.
unsafe extern "C" fn enumerate_actions(
    section: *mut c_void,
    index: i32,
    name_out: *mut *const std::ffi::c_char,
) -> i32 {
    let f = fixture();
    assert_eq!(section as usize, SECTION_HANDLE, "必须传主动作段的指针");
    f.record(format!("enumerate:{index}"));
    let table = action_table();
    let Some((name, command)) = table.get(index as usize) else {
        return 0;
    };
    if !name_out.is_null() {
        unsafe { *name_out = name.as_ptr() };
    }
    *command
}

/// Selection state: a single item (`item_ui_selected`).
unsafe extern "C" fn count_selected(_project: *mut c_void) -> i32 {
    i32::from(fixture().item_ui_selected.get())
}

unsafe extern "C" fn selected_item(_project: *mut c_void, index: i32) -> *mut c_void {
    let f = fixture();
    if index == 0 && f.item_ui_selected.get() {
        f.item()
    } else {
        std::ptr::null_mut()
    }
}

unsafe extern "C" fn select_all(_project: *mut c_void, selected: bool) {
    fixture().item_ui_selected.set(selected);
}

unsafe extern "C" fn set_item_selected(item: *mut c_void, selected: bool) {
    let f = fixture();
    assert_eq!(item, f.item());
    f.item_ui_selected.set(selected);
}

unsafe extern "C" fn item_is_selected(item: *mut c_void) -> bool {
    let f = fixture();
    assert_eq!(item, f.item());
    f.item_ui_selected.get()
}

unsafe extern "C" fn action_text(command: i32, _section: *mut c_void) -> *const std::ffi::c_char {
    for (name, id) in action_table() {
        if id == command {
            return name.as_ptr();
        }
    }
    std::ptr::null()
}

/// The **effect** of an action: create a take pitch envelope / flip the take direction.
fn action_effect(command: i32) {
    let f = fixture();
    if command == f.pitch_action_id.get() && f.take_env_chunk.borrow().is_none() {
        f.take_env_chunk.replace(Some(
            "<PITCHENV\nACT 1 -1\nVIS 1 1 1\nLANEHEIGHT 0 0\nARM 0\nDEFSHAPE 0 -1 -1\nPT 0 0 0\n>\n"
                .to_string(),
        ));
    }
    if command == 41051 {
        let reversed = !f.take_reversed.get();
        f.take_reversed.set(reversed);
        // As on a real machine: the host toggle wraps the take source in SECTION/REVERSE, so
        // `PCM_Source_GetSectionInfo` becomes readable right after the action (absent to readable).
        f.section_reports.set(true);
    }
}

unsafe extern "C" fn run_command_ex(command: i32, _flag: i32, project: *mut c_void) {
    let f = fixture();
    assert_eq!(project, f.project(), "动作必须落在本实例的工程上");
    f.record(format!("run-command-ex:{command}"));
    action_effect(command);
}

unsafe extern "C" fn run_command(command: i32, _flag: i32) {
    let f = fixture();
    f.record(format!("run-command:{command}"));
    action_effect(command);
}

unsafe extern "C" fn get_item_state(
    item: *mut c_void,
    buffer: *mut std::ffi::c_char,
    size: i32,
    _is_undo: bool,
) -> bool {
    let f = fixture();
    assert!(item == f.item() || item == f.right_item());
    f.record("get-item-state");
    let chunk = f.item_state_chunk.borrow().clone();
    let bytes = chunk.as_bytes();
    // As in REAPER: return false when it does not fit (the caller grows the buffer and retries).
    if size <= 0 || bytes.len() + 1 > size as usize {
        return false;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(
            bytes.as_ptr().cast::<std::ffi::c_char>(),
            buffer,
            bytes.len(),
        );
        *buffer.add(bytes.len()) = 0;
    }
    true
}

/// `SetItemStateChunk(MediaItem*, const char* chunk, bool isUndo)`. The fixture "parses" the
/// direction: callers immediately do write-read-compare through `PCM_Source_GetSectionInfo`, and
/// merely storing the text would make the self-check always read the old value.
unsafe extern "C" fn set_item_state(
    item: *mut c_void,
    text: *const std::ffi::c_char,
    _is_undo: bool,
) -> bool {
    let f = fixture();
    assert!(item == f.item() || item == f.right_item());
    f.record("set-item-state");
    // Real behaviour under take FX: the host refuses to rewrite this instance's item (`take_env`).
    if f.item_state_write_refused.get() {
        return false;
    }
    if text.is_null() {
        return false;
    }
    let chunk = unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .to_string();
    if chunk.is_empty() {
        return false;
    }
    let sectioned = chunk.contains("<SOURCE SECTION");
    let field = |name: &str| -> Option<f64> {
        chunk
            .lines()
            .find(|line| line.trim_start().starts_with(&format!("{name} ")))
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|value| value.parse::<f64>().ok())
    };
    let mode = field("MODE").map_or(0, |value| value as i32);
    // REAPER 7.85 `MODE` bits: 1 = whole media, 2 = reverse.
    f.take_reversed.set(sectioned && mode & 2 != 0);
    if sectioned && mode & 1 == 0 {
        f.take_section_start.set(field("STARTPOS").unwrap_or(0.));
        f.take_section_length.set(field("LENGTH").unwrap_or(0.));
    } else if sectioned {
        // `MODE 1/3`: whole media (see `source_direction`).
        f.take_section_start.set(0.);
        f.take_section_length.set(2.);
    } else {
        f.take_section_start.set(0.);
        f.take_section_length.set(0.);
    }
    f.item_state_chunk.replace(chunk);
    f.change.set(f.change.get().wrapping_add(1));
    true
}

/// `genGuid(GUID*)`: the fixture needs no real GUID, a fixed zero is enough (identity checks go
/// through `GetSetMediaItem*Info_String`).
unsafe extern "C" fn gen_guid(out: *mut super::item_chunk::NativeGuid) {
    unsafe { std::ptr::write(out, super::item_chunk::NativeGuid::default()) };
}

unsafe extern "C" fn guid_to_string(
    _guid: *const super::item_chunk::NativeGuid,
    buffer: *mut std::ffi::c_char,
) {
    let text = c"{00000000-0000-0000-0000-000000000000}";
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), buffer, text.to_bytes_with_nul().len());
    }
}

/// `GetMediaSourceFileName(PCM_source*, char* buf, int sz)`.
unsafe extern "C" fn source_file_name(
    source: *mut c_void,
    buffer: *mut std::ffi::c_char,
    size: i32,
) {
    let f = fixture();
    assert_eq!(source, f.take_source.get() as *mut c_void);
    f.record("source-file-name");
    if buffer.is_null() || size <= 0 {
        return;
    }
    let path = f.source_file_name.borrow();
    let Some(path) = path.as_deref() else {
        // Unreadable: write an empty string (callers treat "empty" as unavailable).
        unsafe { *buffer = 0 };
        return;
    };
    let bytes = path.as_bytes();
    let count = bytes.len().min(size as usize - 1);
    // SAFETY: the caller provides a writable buffer of `size` bytes; at most count+1 are written.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.cast::<u8>(), count);
        *buffer.add(count) = 0;
    }
}

/// The folder criterion is a **single-value read**: the FX track's own `I_FOLDERDEPTH` is the
/// answer, no project-wide enumeration. A wrong "this FX is on a folder parent track" hint would
/// send users editing the project in the wrong direction, so values pass through unchanged (0 /
/// 1 / -1) and an out-of-range value **errors instead of becoming 0** (the caller stays "unknown").
#[test]
fn folder_depth_is_read_from_the_fx_track_alone() {
    let f = Fixture::new();
    f.enable_media();
    f.inventory_enabled.set(true);
    let host = std::sync::Arc::new(f.client());
    let target = host.direct_track_target(&|| true).unwrap();
    for depth in [0., 1., -1.] {
        f.track_value.set(depth);
        assert_eq!(target.folder_depth(&|| true).unwrap(), depth as i32);
    }
    for broken in [2., 1.5, f64::NAN] {
        f.track_value.set(broken);
        assert!(
            target.folder_depth(&|| true).is_err(),
            "越界/非整数深度必须报错而不是当成 0：{broken}"
        );
    }
}
unsafe extern "C" fn fx_count(track: *mut c_void) -> i32 {
    let f = fixture();
    // Two semantics: with `fx_api` on, answer from the explicit chain contents (bypass tests);
    // otherwise the old "a new track comes with one FX" behaviour (track creation tests).
    if f.fx_api.get() {
        f.record("track-fx-count");
        return f.fx_track_chain.borrow().len() as i32;
    }
    i32::from(f.new_fx.borrow().contains(&(track as usize)))
}

unsafe extern "C" fn fx_enabled(track: *mut c_void, index: i32) -> bool {
    let f = fixture();
    assert_eq!(track, f.track());
    f.record(format!("track-fx-enabled:{index}"));
    f.fx_track_chain.borrow()[index as usize].enabled
}

unsafe extern "C" fn fx_offline(track: *mut c_void, index: i32) -> bool {
    let f = fixture();
    assert_eq!(track, f.track());
    f.record(format!("track-fx-offline:{index}"));
    f.fx_track_chain.borrow()[index as usize].offline
}

unsafe extern "C" fn fx_name(
    track: *mut c_void,
    index: i32,
    buffer: *mut c_char,
    size: i32,
) -> bool {
    let f = fixture();
    assert_eq!(track, f.track());
    f.record(format!("track-fx-name:{index}"));
    copy_fx_name(f.fx_track_chain.borrow()[index as usize].name, buffer, size)
}

unsafe extern "C" fn take_fx_count(take: *mut c_void) -> i32 {
    let f = fixture();
    assert_eq!(
        take,
        f.parent_take(),
        "take FX chain read must use the bound take"
    );
    f.record("take-fx-count");
    f.fx_take_chain.borrow().len() as i32
}

unsafe extern "C" fn take_fx_enabled(take: *mut c_void, index: i32) -> bool {
    let f = fixture();
    assert_eq!(take, f.parent_take());
    f.record(format!("take-fx-enabled:{index}"));
    f.fx_take_chain.borrow()[index as usize].enabled
}

unsafe extern "C" fn take_fx_offline(take: *mut c_void, index: i32) -> bool {
    let f = fixture();
    assert_eq!(take, f.parent_take());
    f.record(format!("take-fx-offline:{index}"));
    f.fx_take_chain.borrow()[index as usize].offline
}

unsafe extern "C" fn take_fx_name(
    take: *mut c_void,
    index: i32,
    buffer: *mut c_char,
    size: i32,
) -> bool {
    let f = fixture();
    assert_eq!(take, f.parent_take());
    f.record(format!("take-fx-name:{index}"));
    copy_fx_name(f.fx_take_chain.borrow()[index as usize].name, buffer, size)
}

/// Write the FX display name into the host buffer (NUL-terminated, truncated like the host).
fn copy_fx_name(name: &str, buffer: *mut c_char, size: i32) -> bool {
    if buffer.is_null() || size <= 0 {
        return false;
    }
    let bytes = name.as_bytes();
    let count = bytes.len().min(size as usize - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.cast::<u8>(), count);
        *buffer.add(count) = 0;
    }
    true
}
unsafe extern "C" fn fx_guid(track: *mut c_void, index: i32) -> *const u8 {
    let f = fixture();
    assert_eq!(index, 0);
    if f.new_fx.borrow().contains(&(track as usize)) {
        f.fx_guid_bytes.as_ptr()
    } else {
        std::ptr::null()
    }
}

#[test]
fn host_media_new_track_uses_project_guid_difference_and_first_plugin_and_rolls_back_empty_failure()
{
    let f = Fixture::new();
    f.enable_media();
    let host = std::sync::Arc::new(f.client());
    {
        let _track = host.create_audio_track("元音", None, &|| true).unwrap();
        assert_eq!(f.extra_tracks.borrow().len(), 1);
        assert!(f.calls().contains(&"add-hfs-first-fx".into()));
    }
    assert!(f.extra_tracks.borrow().is_empty());
    assert!(f.calls().contains(&"delete-created-track".into()));
    let mut track = host.create_audio_track("保留", None, &|| true).unwrap();
    track.commit();
    drop(track);
    assert_eq!(f.extra_tracks.borrow().len(), 1);
}

/// The insert anchor decides the new track's position; a missing or invalid one means the end.
#[test]
fn host_media_new_track_honours_the_anchor_and_falls_back_to_the_end() {
    let f = Fixture::new();
    f.enable_media();
    let host = std::sync::Arc::new(f.client());
    // Anchor = the only track with `IP_TRACKNUMBER` 1: the new track takes 0-based index 1.
    let mut track = host
        .create_audio_track("锚点后", Some(1), &|| true)
        .unwrap();
    track.commit();
    drop(track);
    assert!(f.calls().contains(&"insert-track:1".into()));
    // Out-of-range anchor (only 2 tracks in the project): fall back to the end, index 2.
    let mut track = host.create_audio_track("末尾", Some(99), &|| true).unwrap();
    track.commit();
    drop(track);
    assert!(f.calls().contains(&"insert-track:2".into()));
    // 0 / negative also fall back to the end (`IP_TRACKNUMBER` is 1-based).
    for anchor in [Some(0), Some(-4), None] {
        let mut track = host.create_audio_track("末尾", anchor, &|| true).unwrap();
        track.commit();
        drop(track);
    }
    assert_eq!(f.extra_tracks.borrow().len(), 5);
    assert!(f.calls().contains(&"insert-track:5".into()));
}
/// Absolute path for tests: the notation differs per platform and the validation under test is
/// `Path::is_absolute()`; a Windows-style literal would be (correctly) rejected on other
/// platforms and misreported as a regression.
fn abs_path(relative: &str) -> String {
    if cfg!(windows) {
        format!(r"E:\{relative}")
    } else {
        format!("/tmp/hifishifter-tests/{relative}")
    }
}

#[test]
fn host_media_multi_picker_preserves_complete_unicode_paths_and_cancel_is_empty() {
    let f = Fixture::new();
    f.enable_media();
    let host = std::sync::Arc::new(f.client());
    assert!(host.pick_audio_paths(true, &|| true).unwrap().is_empty());
    let paths = vec![abs_path("声音/第一段.wav"), abs_path("声音/第二段.wav")];
    *f.picker_paths.borrow_mut() = paths.clone();
    assert_eq!(host.pick_audio_paths(true, &|| true).unwrap(), paths);
}

/// Typed media-object ownership contract (not real ARA PCM or REAPER import acceptance).
#[test]
fn host_media_import_preserves_utf8_and_transfers_source_ownership() {
    let f = Fixture::new();
    f.enable_media();
    let host = std::sync::Arc::new(f.client());
    let target = host.direct_track_target(&|| true).unwrap();
    let path = abs_path("素材/辅音和元音.wav");
    let guid = target.import_audio(&path, 3., &|| true).unwrap();
    assert_eq!(guid, "{11111111-1111-1111-1111-111111111111}");
    assert_eq!(f.media_path.borrow().as_str(), path.as_str());
    assert_eq!(f.values.borrow()["D_POSITION"], 3.);
    assert_eq!(f.values.borrow()["D_LENGTH"], 2.);
    assert_eq!(f.media_sources.borrow().len(), 1);
    assert!(!f.calls().contains(&"media-source-destroy".into()));
    unsafe { media_delete(f.track(), f.item()) };
    assert!(f.media_sources.borrow().is_empty());
}
#[test]
fn host_media_import_failure_removes_only_created_item_and_frees_unattached_source() {
    let f = Fixture::new();
    f.enable_media();
    f.fail_media_take.set(true);
    let host = std::sync::Arc::new(f.client());
    let target = host.direct_track_target(&|| true).unwrap();
    assert!(target
        .import_audio(&abs_path("clip.wav"), 0., &|| true)
        .unwrap_err()
        .contains("take creation"));
    assert!(f.calls().contains(&"media-item-delete".into()));
    assert_eq!(
        f.calls()
            .iter()
            .filter(|s| s.as_str() == "media-source-destroy")
            .count(),
        1
    );
    assert!(f.media_sources.borrow().is_empty());
}
/// `PCM_source* GetMediaItemTake_Source` / `GetActiveTake` come with the `enable_item_state`
/// fixture bundle: the trio import tests need (enumeration / active take / media API).
fn peaks_fixture() -> (
    &'static Fixture,
    std::sync::Arc<NativeHost>,
    HostTrackTarget,
) {
    let f = Fixture::new();
    f.enable_item_state(&f.single_take_chunk());
    f.inventory_enabled.set(true);
    let host = std::sync::Arc::new(f.client());
    let target = host.direct_track_target(&|| true).unwrap();
    (f, host, target)
}

/// Peaks are kicked only after the import guard exits (the field defect was kicking from inside a
/// host callback); while the guard is held `kick_peaks` refuses before touching the host.
#[test]
fn the_import_kicks_peaks_after_the_host_call_guard_is_released() {
    let f = Fixture::new();
    f.enable_media();
    // Not `enable_takes`: its sentinel `take_source` would be destroyed as an "old source".
    f.inventory_enabled.set(true);
    f.takes_enabled.set(true);
    let host = std::sync::Arc::new(f.client());
    let target = host.direct_track_target(&|| true).unwrap();
    let guid = target
        .import_audio(&abs_path("clip.wav"), 0., &|| true)
        .unwrap();
    // The import returned, so its guard has dropped.
    assert!(!crate::host::in_host_call());
    assert_eq!(
        target.kick_peaks(&guid, &|| true).unwrap(),
        PeakKick::Built(1)
    );
    assert!(f.calls().iter().any(|call| call == "build-peaks"));
    // Kick inside another guard: refused, with no host call.
    let before = f.calls().len();
    let depth = crate::host::HostCallGuard::enter("test");
    assert_eq!(
        target
            .kick_peaks("{99999999-9999-9999-9999-999999999999}", &|| true)
            .unwrap(),
        PeakKick::Skipped("host-call")
    );
    drop(depth);
    assert_eq!(f.calls().len(), before, "拒绝必须发生在调用宿主之前");
}

#[test]
fn peaks_are_kicked_once_per_imported_item() {
    let (f, _host, target) = peaks_fixture();
    let guid = "{11111111-1111-1111-1111-111111111111}";
    assert_eq!(
        target.kick_peaks(guid, &|| true).unwrap(),
        PeakKick::Built(1)
    );
    assert_eq!(
        target.kick_peaks(guid, &|| true).unwrap(),
        PeakKick::Skipped("repeat")
    );
    assert_eq!(
        f.calls()
            .iter()
            .filter(|call| call.as_str() == "build-peaks")
            .count(),
        1
    );
}

#[test]
fn a_cancelled_import_never_kicks_peaks() {
    let f = Fixture::new();
    f.enable_media();
    f.inventory_enabled.set(true);
    f.fail_media_take.set(true);
    let host = std::sync::Arc::new(f.client());
    let target = host.direct_track_target(&|| true).unwrap();
    assert!(target
        .import_audio(&abs_path("clip.wav"), 0., &|| true)
        .is_err());
    assert!(!f.calls().iter().any(|call| call == "build-peaks"));
    // After a user undo the item is gone by GUID; this path must be quiet.
    assert_eq!(
        target
            .kick_peaks("{00000000-0000-0000-0000-000000000000}", &|| true)
            .unwrap(),
        PeakKick::Gone
    );
    assert!(!f.calls().iter().any(|call| call == "build-peaks"));
}

/// Without the source-level entry, fall back to the host action and restore the selection.
#[test]
fn peaks_fall_back_to_the_host_action_when_the_api_is_absent() {
    let f = Fixture::new();
    f.enable_item_state(&f.single_take_chunk());
    f.inventory_enabled.set(true);
    f.take_env_enabled.set(true);
    // Before `client()`: a missing API is an assembly-time fact.
    f.missing.set(Some("PCM_Source_BuildPeaks"));
    let host = std::sync::Arc::new(f.client());
    let target = host.direct_track_target(&|| true).unwrap();
    let guid = "{11111111-1111-1111-1111-111111111111}";
    assert_eq!(target.kick_peaks(guid, &|| true).unwrap(), PeakKick::Action);
    assert!(
        f.calls().iter().any(|call| call == "run-command-ex:40047"),
        "{:?}",
        f.calls()
    );
    assert!(!f.item_ui_selected.get(), "动作路径必须还原用户的选区");
}

/// Regression: the host's `*_AUTO` pair is derived; once the plugin wrote it, the plugin wins
/// (the model and the host mirror are stored separately).
#[test]
fn a_host_auto_fade_never_overrides_what_the_plugin_wrote() {
    let f = Fixture::new();
    f.enable_media();
    let host = std::sync::Arc::new(f.client());
    // Cold load: the host value seeds the model.
    let cold = f.geometry(&host).unwrap();
    assert_eq!(cold.auto_fade_in_sec, 0.4);
    assert_eq!(cold.auto_fade_in_sec_host, 0.4);
    // The plugin writes 0: the model is 0, the host mirror stays truthful.
    host.remember_auto_fades(&cold.item_id, 0., 0.);
    f.set_value("D_FADEINLEN_AUTO", 1.0);
    f.set_value("D_FADEOUTLEN_AUTO", 1.0);
    let warm = f.geometry(&host).unwrap();
    assert_eq!(warm.auto_fade_in_sec, 0., "宿主 auto 不许进模型");
    assert_eq!(warm.auto_fade_out_sec, 0., "宿主 auto 不许进模型");
    assert_eq!(warm.auto_fade_in_sec_host, 1.0, "镜像读数仍然如实");
    assert_eq!(warm.auto_fade_out_sec_host, 1.0, "镜像读数仍然如实");
}

/// WP-3 breakpoint A: after a host undo restores `D_FADE*LEN_AUTO`, the `auto_fade_intent` cache
/// must be invalidated, or the next read-back still uses the last written 0.
#[test]
fn host_undo_forgets_auto_fade_intent_and_reseeds_from_the_host() {
    let f = Fixture::new();
    f.enable_media();
    let host = std::sync::Arc::new(f.client());

    let cold = f.geometry(&host).unwrap();
    assert_eq!(cold.auto_fade_in_sec, 0.4);
    assert_eq!(cold.auto_fade_out_sec, 0.5);

    // The plugin writes auto = 0 (cache and host value).
    host.remember_auto_fades(&cold.item_id, 0., 0.);
    f.set_value("D_FADEINLEN_AUTO", 0.0);
    f.set_value("D_FADEOUTLEN_AUTO", 0.0);
    let written = f.geometry(&host).unwrap();
    assert_eq!(written.auto_fade_in_sec, 0.);
    assert_eq!(written.auto_fade_out_sec, 0.);

    // An undoable host operation; the host undo restores auto.
    let block = host.begin_project_undo(&|| true, None, false).unwrap();
    drop(block);
    f.set_value("D_FADEINLEN_AUTO", 0.4);
    f.set_value("D_FADEOUTLEN_AUTO", 0.5);
    assert!(host.history_jump(false, &|| true).unwrap());

    // The cache is invalid: cold load seeds from the host-restored value.
    let after_undo = f.geometry(&host).unwrap();
    assert_eq!(
        after_undo.auto_fade_in_sec, 0.4,
        "宿主 undo 后模型必须用宿主恢复值播种"
    );
    assert_eq!(after_undo.auto_fade_out_sec, 0.5);
    assert_eq!(after_undo.auto_fade_in_sec_host, 0.4);
    assert_eq!(after_undo.auto_fade_out_sec_host, 0.5);
}
unsafe extern "C" fn update_item(item: *mut c_void) {
    let f = fixture();
    assert!(item == f.item() || item == f.right_item());
    f.record("update-item");
}
unsafe extern "C" fn update_arrange() {
    fixture().record("update-arrange");
}

/// A reused captured address must fail the GUID check before any setter runs.
#[test]
fn host_edit_reused_item_identity_never_reaches_setter() {
    let fixture = Fixture::new();
    fixture.enable_writer();
    let client = std::sync::Arc::new(fixture.client());
    let target = client.clip_target(|| true).unwrap();
    fixture.reset();
    fixture.bad_guid.set(true);
    assert!(target
        .set_item(c"D_POSITION", 3., &|| true)
        .unwrap_err()
        .contains("identity"));
    assert!(!fixture
        .calls()
        .iter()
        .any(|name| name.starts_with("write-")));
}

/// The first write may trigger a close/route undo; later setters stop and the undo block still
/// finishes on the original project.
#[test]
fn host_edit_reentry_revokes_later_writes_and_finishes_undo() {
    let fixture = Fixture::new();
    fixture.enable_writer();
    let client = std::sync::Arc::new(fixture.client());
    let live = std::rc::Rc::new(Cell::new(true));
    let target = client.clip_target(|| live.get()).unwrap();
    let block = target.begin_undo(&|| live.get()).unwrap();
    fixture.reset();
    let flag = live.clone();
    *fixture.hook.borrow_mut() = Some((
        "write-item:D_POSITION".into(),
        Box::new(move || flag.set(false)),
    ));
    assert!(target.set_item(c"D_POSITION", 3., &|| live.get()).is_err());
    assert!(target.set_take(c"D_PLAYRATE", 2., &|| live.get()).is_err());
    drop(block);
    let calls = fixture.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|name| name.starts_with("write-"))
            .count(),
        1
    );
    assert!(calls.contains(&"undo-end".into()));
    assert!(!calls.contains(&"write-take:D_PLAYRATE".into()));
}
fn guid(
    object: *mut c_void,
    name: *const c_char,
    buffer: *mut c_char,
    write: bool,
    is_take: bool,
) -> bool {
    let f = fixture();
    let right = object
        == if is_take {
            f.right_take()
        } else {
            f.right_item()
        };
    let extra = if is_take {
        f.extra_take_index(object)
    } else {
        None
    };
    assert!(right || extra.is_some() || object == if is_take { f.take() } else { f.item() });
    assert!(!write, "GUID must remain read-only");
    assert_eq!(unsafe { std::ffi::CStr::from_ptr(name) }, c"GUID");
    f.record(if is_take { "take_guid" } else { "item_guid" });
    let owned;
    let text = if f.bad_guid.get() {
        c"bad"
    } else if let Some(index) = extra {
        owned =
            std::ffi::CString::new(format!("{{55555555-5555-5555-5555-{:012}}}", index)).unwrap();
        owned.as_c_str()
    } else if right && is_take {
        c"{44444444-4444-4444-4444-444444444444}"
    } else if right {
        c"{33333333-3333-3333-3333-333333333333}"
    } else if is_take {
        c"{22222222-2222-2222-2222-222222222222}"
    } else {
        c"{11111111-1111-1111-1111-111111111111}"
    };
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), buffer, text.to_bytes_with_nul().len());
    }
    true
}
unsafe extern "C" fn item_guid(o: *mut c_void, n: *const c_char, b: *mut c_char, w: bool) -> bool {
    guid(o, n, b, w, false)
}
unsafe extern "C" fn take_guid(o: *mut c_void, n: *const c_char, b: *mut c_char, w: bool) -> bool {
    // Import names the take (`P_NAME`): writable, unlike the read-only GUID.
    if w {
        assert_eq!(unsafe { CStr::from_ptr(n) }, c"P_NAME");
        fixture().record("take-name");
        return true;
    }
    if unsafe { CStr::from_ptr(n) } == c"P_NAME" {
        fixture().record("take-name-read");
        return true;
    }
    guid(o, n, b, w, true)
}
unsafe extern "C" fn count(take: *mut c_void) -> i32 {
    let f = fixture();
    if take == f.right_take() {
        f.record("right-count");
        return 0;
    }
    assert!(
        take == f.take() || f.extra_take_index(take).is_some(),
        "stretch markers are read for an enumerated take"
    );
    f.record("count");
    f.count_override
        .get()
        .unwrap_or(f.markers.borrow().len() as i32)
}
unsafe extern "C" fn marker(take: *mut c_void, index: i32, pos: *mut f64, src: *mut f64) -> i32 {
    let f = fixture();
    assert!(take == f.take() || f.extra_take_index(take).is_some());
    f.record(format!("marker:{index}"));
    if f.bad_marker.get() {
        return -1;
    }
    let (p, s, _) = f.markers.borrow()[index as usize];
    unsafe {
        *pos = p;
        *src = s;
    }
    index
}
unsafe extern "C" fn slope(take: *mut c_void, index: i32) -> f64 {
    let f = fixture();
    assert!(take == f.take() || f.extra_take_index(take).is_some());
    f.record(format!("slope:{index}"));
    f.markers.borrow()[index as usize].2
}

#[test]
fn initialization_without_project_retains_interface_and_binds_only_the_later_direct_parent() {
    let f = Fixture::new();
    f.no_project.set(true);
    let client = f.client();
    assert_eq!(f.references(), 2);
    f.reset();
    assert!(client
        .sample(|| f.valid.get())
        .unwrap_err()
        .contains("not attached"));
    assert_eq!(
        f.calls(),
        ["parent:3"],
        "不能把null传给API而暗中使用当前活动project"
    );
    f.no_project.set(false);
    f.reset();
    assert_eq!(client.sample(|| f.valid.get()).unwrap(), (2.5, true));
    assert!(f.calls().contains(&"parent:3".into()));
    f.reset();
    client.sample(|| f.valid.get()).unwrap();
    assert!(
        !f.calls().contains(&"parent:3".into()),
        "绑定后不跟随活动tab重新选项目"
    );
    drop(client);
    assert_eq!(f.references(), 1);
}
#[test]
fn set_edit_cursor_uses_native_set_edit_cur_pos2_without_starting_playback() {
    let f = Fixture::new();
    let client = f.client();
    f.reset();
    assert!(client.set_edit_cursor(12.5, &|| f.valid.get()).unwrap());
    assert_eq!(
        f.edit_cursor.get(),
        Some((12.5, false, false)),
        "必须 moveview=false, seekplay=false：定位不启动播放"
    );
    assert!(f.calls().contains(&"set_edit_cur_pos2".to_string()));

    // 宿主没有这个入口：报"未处理"，由调用方退回 ARA 定位。
    f.missing.set(Some("SetEditCurPos2"));
    let without = f.client();
    assert!(!without.set_edit_cursor(12.5, &|| f.valid.get()).unwrap());

    // 非有限值不传进宿主。
    assert!(without
        .set_edit_cursor(f64::NAN, &|| f.valid.get())
        .is_err());
}

#[test]
fn deferred_project_query_reentry_cannot_bind_or_call_the_next_api() {
    let f = Fixture::new();
    f.no_project.set(true);
    let client = f.client();
    f.no_project.set(false);
    f.reset();
    f.revoke_at.set(1);
    assert!(client.sample(|| f.valid.get()).is_err());
    assert_eq!(f.calls(), ["parent:3"]);
    assert_eq!(
        client.project.load(Ordering::Acquire),
        0,
        "外部调用撤销许可后不保存刚返回的parent"
    );
    drop(client);
    assert_eq!(f.references(), 1);
}
#[test]
fn task38a_native_geometry_preserves_direct_identity_new_fades_and_outside_raw_markers() {
    let f = Fixture::new();
    let client = f.client();
    f.reset();
    let g = f.geometry(&client).unwrap();
    assert_eq!(
        (
            g.start_sec,
            g.duration_sec,
            g.source_start_sec,
            g.playback_rate
        ),
        (1., 4., 0., 0.5)
    );
    assert_eq!(
        (
            g.preserve_pitch,
            g.channel_mode,
            g.take_pitch,
            g.item_timebase,
            g.auto_stretch
        ),
        (true, 2, 3., 1, true)
    );
    assert_eq!(g.item_id, "{11111111-1111-1111-1111-111111111111}");
    assert_eq!(g.take_id, "{22222222-2222-2222-2222-222222222222}");
    assert_eq!(
        (
            g.fade_in_sec,
            g.fade_out_sec,
            g.auto_fade_in_sec,
            g.auto_fade_out_sec
        ),
        (0.2, 0.3, 0.4, 0.5)
    );
    assert_eq!(
        (
            g.fade_in_shape,
            g.fade_out_shape,
            g.fade_in_dir,
            g.fade_out_dir
        ),
        (1., 6., -0.1, 0.1)
    );
    assert_eq!(
        (
            g.fade_in_dir_new,
            g.fade_out_dir_new,
            g.fade_in_dir2_new,
            g.fade_out_dir2_new
        ),
        (-0.2, 0.2, -0.3, 0.3)
    );
    assert_eq!(
        g.markers
            .iter()
            .map(|m| (m.item_position_raw, m.source_position_raw, m.slope_raw))
            .collect::<Vec<_>>(),
        [(-1., -2., 2.5), (6., 3., -2.5)]
    );
    assert!(f.calls.borrow().contains(&"parent:2".into()));
    assert_eq!(f.refs.load(Ordering::Acquire), 2);
    drop(client);
    assert_eq!(f.refs.load(Ordering::Acquire), 1);
}

#[test]
fn task38a_missing_geometry_apis_and_take_never_disable_transport() {
    for name in [
        "ValidatePtr2",
        "GetMediaItemTake_Item",
        "GetMediaItemInfo_Value",
        "GetMediaItemTakeInfo_Value",
        "GetSetMediaItemInfo_String",
        "GetSetMediaItemTakeInfo_String",
        "GetTakeNumStretchMarkers",
        "GetTakeStretchMarker",
        "GetTakeStretchMarkerSlope",
        "GetProjectStateChangeCount",
    ] {
        let f = Fixture::new();
        f.missing.set(Some(name));
        let client = f.client();
        f.reset();
        assert!(f.geometry(&client).unwrap_err().contains("API unavailable"));
        assert_eq!(client.sample(|| f.valid.get()).unwrap(), (2.5, true));
    }
    let f = Fixture::new();
    f.no_take.set(true);
    let client = f.client();
    assert!(f.geometry(&client).unwrap_err().contains("parent take"));
    assert!(client.sample(|| f.valid.get()).is_ok());
    f.no_take.set(false);
    for kind in ["ReaProject*", "MediaItem_Take*", "MediaItem*"] {
        f.bad_type.set(Some(kind));
        assert!(f.geometry(&client).is_err());
    }
    drop(client);
    let f = Fixture::new();
    f.missing.set(Some("GetPlayStateEx"));
    let client = f.client();
    assert!(client.sample(|| f.valid.get()).is_err());
    assert!(f.geometry(&client).is_ok());
}

#[test]
fn task38a_bad_fields_guid_and_marker_count_are_bounded_and_explicit() {
    for (name, value) in [
        ("D_POSITION", f64::NAN),
        ("D_LENGTH", 0.),
        ("D_PLAYRATE", 0.),
        ("B_PPITCH", 2.),
        ("I_CHANMODE", 1.5),
        ("D_FADEINLEN", -1.),
    ] {
        let f = Fixture::new();
        f.values.borrow_mut().insert(name, value);
        let client = f.client();
        assert!(f.geometry(&client).is_err(), "{name}");
    }
    let f = Fixture::new();
    let client = f.client();
    f.bad_guid.set(true);
    assert!(f.geometry(&client).is_err());
    f.bad_guid.set(false);
    for count in [-1, MAX_MARKERS + 1, i32::MAX] {
        f.count_override.set(Some(count));
        f.reset();
        assert!(f.geometry(&client).is_err());
        assert!(!f.calls.borrow().iter().any(|s| s.starts_with("marker:")));
    }
    f.count_override.set(None);
    f.bad_marker.set(true);
    assert!(f.geometry(&client).is_err());
    f.bad_marker.set(false);
    f.markers.borrow_mut()[0].2 = f64::INFINITY;
    assert!(f.geometry(&client).is_err());
    *f.markers.borrow_mut() = vec![(f64::NAN, 0., 0.)];
    assert!(f.geometry(&client).is_err());
    *f.markers.borrow_mut() = vec![(0., f64::NAN, 0.)];
    assert!(f.geometry(&client).is_err());
    f.markers.borrow_mut().clear();
    assert!(f.geometry(&client).unwrap().markers.is_empty());
    *f.markers.borrow_mut() = vec![(0., 0., 0.); MAX_MARKERS as usize];
    assert_eq!(
        f.geometry(&client).unwrap().markers.len(),
        MAX_MARKERS as usize
    );
}

/// A negative rate is the host's reverse signal, not an invalid value: geometry keeps the
/// magnitude (as the standalone app's `reaper_import.rs` does) instead of dropping the item.
#[test]
fn a_negative_play_rate_is_normalized_instead_of_dropping_the_item() {
    let f = Fixture::new();
    f.values.borrow_mut().insert("D_PLAYRATE", -2.);
    let client = f.client();
    let geometry = f
        .geometry(&client)
        .expect("a negative rate must not drop the item");
    assert_eq!(geometry.playback_rate, 2.);
}

#[test]
fn task38a_each_raw_geometry_getter_reentry_stops_before_the_next_getter() {
    let f = Fixture::new();
    let client = f.client();
    f.reset();
    f.geometry(&client).unwrap();
    let count = f.calls.borrow().len();
    for index in 1..=count {
        f.reset();
        f.revoke_at.set(index);
        assert!(f.geometry(&client).is_err(), "getter {index}");
        assert_eq!(f.calls.borrow().len(), index);
    }
    f.reset();
    f.revoke_at.set(1);
    assert!(client.sample(|| f.valid.get()).is_err());
    assert_eq!(&*f.calls.borrow(), &["validate:ReaProject*"]);
}

#[test]
fn task38a_project_change_integer_discards_whole_snapshot_without_retry() {
    let f = Fixture::new();
    let client = f.client();
    f.reset();
    f.geometry(&client).unwrap();
    let baseline = f.calls.borrow().clone();
    let index = baseline.iter().position(|v| v == "D_LENGTH").unwrap() + 1;
    f.reset();
    f.change_at.set(index);
    assert!(f.geometry(&client).unwrap_err().contains("project changed"));
    assert_eq!(*f.calls.borrow(), baseline);
    f.reset();
    f.change.set(i32::MIN);
    assert!(
        f.geometry(&client).is_ok(),
        "integer is compared for equality, not monotonicity/sign"
    );
}

#[test]
fn task38a_native_take_invalidation_is_checked_before_another_take_getter() {
    let f = Fixture::new();
    let client = f.client();
    f.reset();
    *f.hook.borrow_mut() = Some((
        "item_guid".into(),
        Box::new(|| {
            fixture().bad_type.set(Some("MediaItem_Take*"));
        }),
    ));
    assert!(f.geometry(&client).is_err());
    assert!(
        !f.calls.borrow().contains(&"take_guid".into()),
        "owning extension reference does not keep a deleted take alive"
    );
}

#[test]
fn task38a_query_initialization_reentry_balances_qi_and_stops_lookup() {
    let f = Fixture::new();
    let client = f.client();
    let count = f.calls.borrow().len();
    drop(client);
    for index in 1..=count {
        f.reset();
        f.revoke_at.set(index);
        assert!(unsafe { NativeHost::from_context(f.context(), || f.valid.get()) }.is_none());
        assert_eq!(f.calls.borrow().len(), index);
        assert_eq!(f.refs.load(Ordering::Acquire), 1);
    }
}

/// A forwarding layer comparing IID bytes by the other layout must still yield the extension
/// (the fallback retry for wrapped hosts: Wine / CrossOver / wrapper processes).
#[test]
fn a_host_answering_in_the_alternate_layout_is_still_found() {
    let f = Fixture::new();
    f.force_alternate_iid_layout();
    let host = unsafe { NativeHost::from_context(f.context(), || true) };
    assert!(
        host.is_some(),
        "the alternate IID layout must be retried instead of giving up"
    );
}

#[test]
fn task38a_geometry_and_transport_reject_worker_threads_without_host_calls() {
    let f = Fixture::new();
    let client = f.client();
    f.reset();
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                assert!(client.geometry(|| true).is_err());
                assert!(client.sample(|| true).is_err());
            })
            .join()
            .unwrap();
    });
    assert!(f.calls.borrow().is_empty());
    f.valid.set(false);
    assert!(f.geometry(&client).is_err());
    assert!(f.calls.borrow().is_empty());
}

fn take_fx_fixture() -> &'static Fixture {
    let fixture = Fixture::new();
    fixture.enable_media();
    fixture.fx_api.set(true);
    fixture.take_fx_api.set(true);
    *fixture.fx_take_chain.borrow_mut() = vec![FxEntry::HFS, FxEntry::OTHER];
    fixture
}

/// The track chain's master switch (`I_FXEN`) still closes the gate (shares `decide()` with the
/// take side).
#[test]
fn a_track_chain_toggle_still_closes_the_gate() {
    let f = Fixture::new();
    f.enable_media();
    f.fx_api.set(true);
    *f.fx_track_chain.borrow_mut() = vec![FxEntry::HFS];
    let host = std::sync::Arc::new(f.client());
    assert_eq!(host.fx_bypass_state(&|| true), FxBypass::Active);
    f.fx_chain_on.set(false);
    assert_eq!(host.fx_bypass_state(&|| true), FxBypass::Bypassed);
    f.fx_chain_on.set(true);
    assert_eq!(host.fx_bypass_state(&|| true), FxBypass::Active);
}

/// A take FX instance reads the take chain, not the track chain: bypassing it reports `Bypassed`,
/// restoring reports `Active` (`fx_bypass_state` used to see only the track chain).
#[test]
fn a_take_fx_instance_reads_the_take_chain_not_the_track_chain() {
    let f = take_fx_fixture();
    let host = std::sync::Arc::new(f.client());
    assert_eq!(
        host.resolve_placement(&[], &|| true),
        HostPlacement::TakeFx {
            track: f.track() as usize,
            item: f.item() as usize,
            take: f.take() as usize,
        }
    );
    assert_eq!(host.fx_bypass_state(&|| true), FxBypass::Active);
    f.fx_take_chain.borrow_mut()[0].enabled = false;
    assert_eq!(host.fx_bypass_state(&|| true), FxBypass::Bypassed);
    f.fx_take_chain.borrow_mut()[0].enabled = true;
    assert_eq!(host.fx_bypass_state(&|| true), FxBypass::Active);
    // A take has no "chain master switch" parameter; the host answers 0.0 for unknown ones and the
    // old code read that as "chain off".
}

/// A track FX instance never reads another take chain on the same track (it would otherwise
/// treat a bypassed take instance as itself).
#[test]
fn a_track_fx_instance_never_reads_a_sibling_take_chain() {
    let f = Fixture::new();
    f.enable_media();
    f.fx_api.set(true);
    f.take_fx_api.set(true);
    // Bypassed on the track chain, enabled on the take chain.
    *f.fx_track_chain.borrow_mut() = vec![FxEntry {
        enabled: false,
        ..FxEntry::HFS
    }];
    *f.fx_take_chain.borrow_mut() = vec![FxEntry::HFS];
    let host = std::sync::Arc::new(f.client());
    // A region outside the item: track FX.
    assert_eq!(
        host.resolve_placement(&[(0.0, 0.5)], &|| true),
        HostPlacement::TrackFx {
            track: f.track() as usize
        }
    );
    assert_eq!(host.fx_bypass_state(&|| true), FxBypass::Bypassed);
    // Reverse: enabled on the track chain, bypassed on the take chain: still active.
    f.fx_track_chain.borrow_mut()[0].enabled = true;
    f.fx_take_chain.borrow_mut()[0].enabled = false;
    assert_eq!(host.fx_bypass_state(&|| true), FxBypass::Active);
}

/// Both chains have this plugin and all regions are inside the item: take FX.
#[test]
fn both_chains_are_disambiguated_by_the_bound_item_span() {
    let f = take_fx_fixture();
    *f.fx_track_chain.borrow_mut() = vec![FxEntry::HFS];
    let host = std::sync::Arc::new(f.client());
    // The item interval is [1, 5).
    assert_eq!(
        host.resolve_placement(&[(1.0, 4.0), (4.0, 5.0)], &|| true),
        HostPlacement::TakeFx {
            track: f.track() as usize,
            item: f.item() as usize,
            take: f.take() as usize,
        }
    );
    assert_eq!(
        host.resolve_placement(&[(1.0, 4.0), (5.5, 9.0)], &|| true),
        HostPlacement::TrackFx {
            track: f.track() as usize
        }
    );
}

/// Without `TakeFX_*` a take instance reports `Unknown` and must not read the track chain.
#[test]
fn a_take_fx_instance_without_the_take_api_stays_unknown() {
    let f = Fixture::new();
    f.enable_media();
    f.fx_api.set(true);
    *f.fx_track_chain.borrow_mut() = vec![FxEntry {
        enabled: false,
        ..FxEntry::HFS
    }];
    let host = std::sync::Arc::new(f.client());
    assert_eq!(host.fx_bypass_state(&|| true), FxBypass::Bypassed);
    assert!(host.probe_placement(&|| true).take.is_none());
}

/// The placement is re-evaluated after a rebind.
#[test]
fn the_placement_is_recomputed_after_a_rebind() {
    let f = take_fx_fixture();
    let host = std::sync::Arc::new(f.client());
    assert!(host.resolve_placement(&[], &|| true).is_take_fx());
    assert!(host.placement_resolved());
    // Rebind: the host moves the processor to another chain.
    host.forget_placement();
    f.forget_and_rearm_as_track_fx();
    assert_eq!(host.placement(), HostPlacement::Unbound);
    assert!(!host.placement_resolved());
    assert_eq!(
        host.resolve_placement(&[], &|| true),
        HostPlacement::TrackFx {
            track: f.track() as usize
        }
    );
}

/// Under take FX the item this instance hangs on must be recognised: it is the only criterion for
/// "direction/envelope do not rewrite the item chunk".
#[test]
fn a_take_fx_item_is_recognised_as_the_one_hosting_this_instance() {
    let f = take_fx_fixture();
    f.enable_item_state(&f.single_take_chunk());
    let host = std::sync::Arc::new(f.client());
    assert_eq!(host.placement().item(), None, "还没求值前不许瞎认");
    let target = host.clip_target(|| true).expect("bound take");
    assert!(!target.hosts_this_instance(), "Unbound 时按历史路径走");
    assert!(host.resolve_placement(&[], &|| true).is_take_fx());
    assert!(
        target.hosts_this_instance(),
        "take FX 下目标 item 就是本实例挂着的那个"
    );
    f.forget_and_rearm_as_track_fx();
    host.forget_placement();
    assert!(host.resolve_placement(&[], &|| true).track().is_some());
    let target = host.clip_target(|| true).expect("bound take");
    assert!(!target.hosts_this_instance());
}

/// A take FX inventory holds only the item of its own take, with write-back bound to it (the key
/// case is a non-active take: `GetActiveTake` points at the host-selected one).
#[test]
fn a_take_fx_inventory_lists_only_the_bound_take() {
    let f = take_fx_fixture();
    f.enable_takes(2);
    f.parent_take.set(f.take_at(2) as usize);
    let host = std::sync::Arc::new(f.client());
    assert!(host.resolve_placement(&[], &|| true).is_take_fx());
    let scope = host.ui_scope(&|| true, &[]).unwrap();
    assert!(scope.complete, "单条 take 的作用域必须完整枚举");
    let tracks = scope.tracks;
    assert_eq!(tracks.len(), 1, "take FX 只属于一条轨道");
    assert_eq!(tracks[0].items.len(), 1, "take FX 只列自己那个 item");
    let item = &tracks[0].items[0];
    assert_eq!(item.takes.len(), 3, "全部 take 仍然供界面展示");
    // The bound take is the 3rd (not active); geometry and write-back follow it.
    assert_eq!(
        item.bound_take.as_deref(),
        Some("{55555555-5555-5555-5555-000000000002}")
    );
    assert_eq!(
        item.geometry.take_id,
        "{55555555-5555-5555-5555-000000000002}"
    );
    assert_eq!(
        item.takes.iter().filter(|take| take.active).count(),
        1,
        "active 标记仍然且只有一个"
    );
}

/// Under take FX the import / track creation / clipboard entries are disabled.
#[test]
fn a_take_fx_instance_never_offers_track_level_entries() {
    let f = Fixture::new();
    f.enable_media();
    f.enable_split();
    f.enable_item_state(&f.single_take_chunk());
    let host = std::sync::Arc::new(f.client());
    let track_fx = host.capabilities_for(HostPlacement::TrackFx { track: 1 });
    assert!(track_fx.media_import, "轨道 FX 下导入仍然可用");
    assert!(track_fx.track_create, "轨道 FX 下建轨仍然可用");
    assert!(track_fx.item_clipboard, "轨道 FX 下剪贴板仍然可用");
    let take_fx = host.capabilities_for(HostPlacement::TakeFx {
        track: 1,
        item: 2,
        take: 3,
    });
    assert!(!take_fx.media_import, "take FX 下导入的目标对象不成立");
    assert!(!take_fx.track_create, "take FX 下建轨的目标对象不成立");
    assert!(!take_fx.item_clipboard, "复制 item 会连带复制出第二个实例");
    assert!(take_fx.clip_write);
    assert!(take_fx.split);
    assert!(take_fx.take_pitch_bridge);
    assert!(take_fx.clip_reverse);
}

/// With an envelope object, pitch write-back touches only the envelope and never rewrites the item
/// chunk (under take FX the host rejects `SetItemStateChunk` for the ARA item even as-is).
#[test]
fn a_take_pitch_write_uses_the_envelope_object_when_it_exists() {
    let f = Fixture::new();
    f.enable_item_state(&f.single_take_chunk());
    f.inventory_enabled.set(true);
    f.take_env_enabled.set(true);
    f.take_env_chunk.replace(Some(
        "<PITCHENV\nACT 1 -1\nVIS 1 1 1\nLANEHEIGHT 0 0\nARM 0\nDEFSHAPE 0 -1 -1\nPT 0 0 0\n>\n"
            .to_string(),
    ));
    let host = std::sync::Arc::new(f.client());
    let target = host.clip_target(|| true).expect("bound take");
    let points = vec![
        hifishifter_kernel::pitch_bridge::EnvelopePoint::new(0.0, 3.0),
        hifishifter_kernel::pitch_bridge::EnvelopePoint::new(1.5, -2.0),
    ];
    target
        .write_take_pitch_points(&points, &|| true)
        .expect("write through the envelope");
    assert!(
        !f.calls().iter().any(|call| call == "set-item-state"),
        "不得重写 item chunk"
    );
    assert!(f.calls().iter().any(|call| call == "set-envelope-state"));
    let read = target.take_pitch_points(&|| true).expect("read");
    assert_eq!(read.points, points);
    assert!(read.present);
}

/// With no envelope, first create one through a host action; the item chunk must not be touched
/// at all (writing it first always fails under take FX).
#[test]
fn a_missing_envelope_is_created_through_the_host_action_first() {
    let f = Fixture::new();
    f.enable_item_state(&f.single_take_chunk());
    f.inventory_enabled.set(true);
    f.take_env_enabled.set(true);
    // The host would reject a chunk write-back, but this path must not reach it.
    f.item_state_write_refused.set(true);
    let host = std::sync::Arc::new(f.client());
    let target = host.clip_target(|| true).expect("bound take");
    let points = vec![hifishifter_kernel::pitch_bridge::EnvelopePoint::new(
        0.0, 5.0,
    )];
    target
        .write_take_pitch_points(&points, &|| true)
        .expect("write through a created envelope");
    assert!(
        f.calls().iter().any(|call| call == "run-command-ex:41612"),
        "必须借宿主自己的动作建包络"
    );
    assert!(
        !f.calls().iter().any(|call| call == "get-item-state"),
        "建包络不该先读一份 item chunk"
    );
    let stored = f.take_env_chunk.borrow().clone().expect("envelope created");
    assert!(stored.contains("PT 0.00000000000000000 5.00000000000000000 0"));
    // The selection bit must be restored.
    assert!(!f.item_ui_selected.get(), "选择位要还原");
}

/// The action id is resolved by name, not by a hard-coded number (the fixture changes it to
/// 99999). Regression: the enumeration out parameter was once read as a character buffer.
#[test]
fn the_action_is_resolved_by_name_not_by_a_remembered_number() {
    let f = Fixture::new();
    f.enable_item_state(&f.single_take_chunk());
    f.inventory_enabled.set(true);
    f.take_env_enabled.set(true);
    f.pitch_action_id.set(99_999);
    let host = std::sync::Arc::new(f.client());
    let target = host.clip_target(|| true).expect("bound take");
    let points = vec![hifishifter_kernel::pitch_bridge::EnvelopePoint::new(
        0.0, 1.0,
    )];
    target
        .write_take_pitch_points(&points, &|| true)
        .expect("write through the enumerated action");
    assert!(
        f.calls().iter().any(|call| call == "run-command-ex:99999"),
        "用的是动作表里的命令号：{:?}",
        f.calls()
    );
    assert!(f.take_env_chunk.borrow().is_some());
}

/// An empty point set deletes the envelope without touching the item chunk.
#[test]
fn an_empty_point_set_clears_the_envelope_without_touching_the_item() {
    let f = Fixture::new();
    f.enable_item_state(&f.single_take_chunk());
    f.inventory_enabled.set(true);
    f.take_env_enabled.set(true);
    f.take_env_chunk.replace(Some(
        "<PITCHENV\nACT 1 -1\nVIS 1 1 1\nLANEHEIGHT 0 0\nARM 0\nDEFSHAPE 0 -1 -1\nPT 0 0 0\n>\n"
            .to_string(),
    ));
    let host = std::sync::Arc::new(f.client());
    let target = host.clip_target(|| true).expect("bound take");
    target
        .write_take_pitch_points(&[], &|| true)
        .expect("clear");
    assert!(
        f.take_env_chunk.borrow().is_none(),
        "只有头的块 = 宿主删掉整条包络"
    );
    assert!(!f.calls().iter().any(|call| call == "set-item-state"));
}

/// An item chunk larger than the first read buffer is read and written back in full. Regression
/// of "take pitch conversion always fails": the old code stopped at the first 64 KiB and took
/// "read to the NUL" as complete; the criterion must be structure, not a byte count.
#[test]
fn a_chunk_larger_than_the_first_read_is_read_whole() {
    let f = Fixture::new();
    f.enable_media();
    let mut chunk = String::from(
        "<ITEM\nPOSITION 0\nLENGTH 1\nSEL 1\n\
         IGUID {11111111-1111-1111-1111-111111111111}\n\
         GUID {22222222-2222-2222-2222-222222222222}\n\
         <SOURCE WAVE\nFILE \"ara://source\"\n>\n<PITCHENV\nACT 1 -1\n",
    );
    for index in 0..6000 {
        chunk.push_str(&format!("PT {:.17} {:.17} 0\n", index as f64 * 0.01, 0.0));
    }
    chunk.push_str(">\n>\n");
    assert!(chunk.len() > 64 * 1024, "chunk is {} bytes", chunk.len());
    f.enable_item_state(&chunk);
    let host = std::sync::Arc::new(f.client());
    let target = host.clip_target(|| true).expect("bound take");
    // Read: the old code stopped at 64 KiB with half a chunk.
    let read = target.item_state_chunk(&|| true).expect("whole chunk");
    assert_eq!(read.len(), chunk.len());
    // Write: still one complete chunk containing the new point set.
    let points = vec![
        hifishifter_kernel::pitch_bridge::EnvelopePoint::new(0.0, 3.0),
        hifishifter_kernel::pitch_bridge::EnvelopePoint::new(1.0, -2.0),
    ];
    target
        .write_take_pitch_points(&points, &|| true)
        .expect("write");
    let written = target.item_state_chunk(&|| true).expect("reread");
    let parsed =
        super::take_pitch::read_take_pitch(&written, "{22222222-2222-2222-2222-222222222222}")
            .expect("parse");
    assert_eq!(parsed.points, points);
}

/// After splitting a multi-take item the right half's write-back target is the same take (the old
/// code took `GetActiveTake(right)`, which is host-selected and may be another take).
#[test]
fn a_multi_take_split_keeps_the_bound_take() {
    let f = Fixture::new();
    f.enable_split();
    f.enable_takes(1);
    f.parent_take.set(f.take_at(1) as usize);
    let host = std::sync::Arc::new(f.client());
    let target = host.clip_target(|| true).expect("bound take");
    let (left, right) = target.split_at(2.0, &|| true).expect("split");
    assert_eq!(left.item_id, "{11111111-1111-1111-1111-111111111111}");
    assert_eq!(right.take_id, "{44444444-4444-4444-4444-444444444444}");
    assert_eq!(right.item_id, "{33333333-3333-3333-3333-333333333333}");
    // Both halves are written (one update-item each).
    assert_eq!(
        f.calls()
            .iter()
            .filter(|call| call.as_str() == "update-item")
            .count(),
        2
    );
}
