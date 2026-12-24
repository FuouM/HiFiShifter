//! Native REAPER host adapter, checked against the official SDK headers.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/mod.md
//! ABI basis: justinfrankel/reaper-sdk c0eafe87863b2bf69c5c822760f1b32a753b211b,
//! sdk/reaper_vst3_interfaces.h, reaper_plugin_functions.h (hand-written, not SDK files).
use crate::vst3_abi::UnknownVtbl;
use crate::vst3_abi::{alternate_iid, platform_iid, K_RESULT_OK};
use hifishifter_plugin_core::sync::MutexExt;
use std::ffi::{c_char, c_void};
pub(super) mod item_chunk;
pub(crate) use item_chunk::RewrittenItem;
mod write;
pub(crate) use write::{anchor_label, HostClipTarget, HostUndoBlock};
/// "The host is inside `Undo_EndBlock2`" and how many times it fetched state (diagnostics, see
/// `write.rs`). Re-exported here because `getState` lives in `render::extension::session`, which
/// is not a submodule of `reaper`.
pub(crate) use write::{note_undo_get_state, undo_block_is_closing};
mod media;
mod midi;
mod midi_time;
pub(crate) use media::HostTrackTarget;
pub(crate) use midi::{MidiReadPath, MidiTakeSnapshot};
mod ui_inventory;
pub(crate) use ui_inventory::{inventory_content_matches, UiItem, UiTake, UiTrack};
mod folder;
/// FX bypass / offline readings (whether the host still reads our output).
mod fx_state;
/// The host's own actions: borrows its action table for the two "no setter" jobs (create a take
/// envelope, flip direction).
mod host_action;
/// Where this instance is attached (track FX chain / take FX chain / none).
mod placement;
/// A take's Pitch envelope object, read and written via the Envelope API (an item chunk cannot be
/// written under take FX).
mod take_env;
/// Combines the bypass readings of several instances into "will this project still sound" (see
/// [fx_state::combine]).
pub(crate) use fx_state::combine as combine_fx_bypass;
pub(crate) use fx_state::FxBypass;
pub(crate) use placement::HostPlacement;
mod host_timer;
// Native host execution layer: write-back / split / clipboard / Undo scheduling. They call the
// REAPER API directly, so they live in this module; generic layers go through `crate::host`.
pub(crate) mod clipboard;
pub(crate) mod host_edit;
pub(crate) mod host_split;
/// Structural write-back of take direction (reverse): REAPER has no setter, reverse is a SOURCE
/// SECTION.
mod source_direction;
/// Parsing of "one take's field area" in an item state chunk (single and multi-take alike).
mod take_chunk;
/// Reads and writes the take pitch envelope (PITCHENV) in an item state chunk.
mod take_pitch;
pub(crate) mod undo;

const IID: [u32; 4] = [0x79655E36, 0x77EE4267, 0xA573FEF7, 0x4912C27C];
#[repr(C)]
struct HostVtbl {
    base: UnknownVtbl,
    api: unsafe extern "system" fn(*mut c_void, *const c_char) -> *mut c_void,
    parent: unsafe extern "system" fn(*mut c_void, u32) -> *mut c_void,
    extended: unsafe extern "system" fn(
        *mut c_void,
        u32,
        *mut c_void,
        *mut c_void,
        *mut c_void,
    ) -> *mut c_void,
}
struct Interface(usize);
impl Drop for Interface {
    fn drop(&mut self) {
        // SAFETY: a successful QI owns one reference; FUnknown release only balances the
        // reference and calls no REAPER project API.
        unsafe {
            let pointer = self.0 as *mut c_void;
            ((**pointer.cast::<*const UnknownVtbl>()).release)(pointer);
        }
    }
}
type Position = unsafe extern "C" fn(*mut c_void) -> f64;
type PlayState = unsafe extern "C" fn(*mut c_void) -> i32;
/// `void SetEditCurPos2(ReaProject* proj, double time, bool moveview, bool seekplay)`。
///
/// `seekplay=false` 只移动编辑光标、不启动播放 —— REAPER 的 ARA `requestSetPlaybackPosition`
/// 在停止态会把传输层拉起来（见 `editor/gui/client.rs` 的 `set_transport` 分支）。
type SetEditCurPos2 = unsafe extern "C" fn(*mut c_void, f64, bool, bool);
type Validate = unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> bool;
type TakeItem = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type Value = unsafe extern "C" fn(*mut c_void, *const c_char) -> f64;
type Guid = unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_char, bool) -> bool;
type Marker = unsafe extern "C" fn(*mut c_void, i32, *mut f64, *mut f64) -> i32;
type Slope = unsafe extern "C" fn(*mut c_void, i32) -> f64;
type AppVersion = unsafe extern "C" fn() -> *const c_char;
type TakeCount = unsafe extern "C" fn(*mut c_void) -> i32;
type TakeAt = unsafe extern "C" fn(*mut c_void, i32) -> *mut c_void;
type TakeSource = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type SectionInfo = unsafe extern "C" fn(*mut c_void, *mut f64, *mut f64, *mut bool) -> bool;
/// `void GetMediaSourceFileName(PCM_source*, char* bufOut, int sz)`: the take source file path.
type SourceFileName = unsafe extern "C" fn(*mut c_void, *mut std::ffi::c_char, i32);
/// `int plugin_register(const char* name, void* inf)`: the host's own registration entry. Only
/// `"timer"` is used: it runs the callback on the host main thread at about 30 Hz, the executor
/// the `host::marshal` pump needs (see `host_timer`).
pub(super) type PluginRegister = unsafe extern "C" fn(*const c_char, *mut c_void) -> i32;

/// How long to pause marshaling after the host thread "just did not pick up a task": 1 s is short
/// enough to retry right after recovery and long enough for a whole UI tick's dozen calls to fail
/// fast (no two-and-a-half-second UI stall).
const HOST_UNREACHABLE_BACKOFF_MS: u64 = 1000;

/// How many recent items `kicked_peaks` remembers. It only guards against "one import requested
/// twice", not session-wide dedup, so the latest 16 suffice.
const KICKED_PEAKS_MEMORY: usize = 16;

/// Wall-clock milliseconds; used only for the breaker window, never for audio/video timing.
fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// A take's direction reader (`GetMediaItemTake_Source` + `PCM_Source_GetSectionInfo`). A bundle
/// of its own so "can list takes" and "can read direction" degrade independently.
pub(super) struct TakeDirectionApi {
    pub source: TakeSource,
    pub section: SectionInfo,
    /// `GetMediaSourceFileName`: reads the take source file path. Needed so media grafting in
    /// `sync_host_takes` can match a take with another GUID but the same file (the same authorized
    /// PCM). Optional: without it the fallback is unavailable (better not to attach).
    pub filename: Option<SourceFileName>,
    /// `GetMediaSourceLength`: the take's total source length (seconds). The manifest layer needs
    /// it itself (mirror axis of reversed takes, wrap period of looped sources), see docs page.
    pub length: Option<media::SourceLength>,
}

/// A take's direction and section bounds (the three out parameters of
/// `PCM_Source_GetSectionInfo`), read in one call because they describe the same section; the
/// shared solve (`hifishifter_kernel::take_geometry`) needs `offset`/`length` for the mirror axis.
pub(super) struct TakeDirectionFacts {
    pub reversed: bool,
    /// Addressable SECTION bounds; `None` when unreadable or the length is invalid (no section).
    pub section: Option<hifishifter_kernel::take_geometry::SourceSection>,
}

/// Multi-take enumeration entries (`GetMediaItemNumTakes` / `GetMediaItemTake`). Optional: old
/// hosts may lack them, then only the active take exists (an optional enhancement must not break
/// the manifest).
pub(super) struct TakeEnumApi {
    pub count: TakeCount,
    pub at: TakeAt,
    pub direction: Option<TakeDirectionApi>,
}
struct Transport {
    position: Position,
    cursor: Position,
    state: PlayState,
}
struct GeometryApi {
    validate: Validate,
    item: TakeItem,
    item_value: Value,
    take_value: Value,
    item_guid: Guid,
    take_guid: Guid,
    count: PlayState,
    marker: Marker,
    slope: Slope,
    change: PlayState,
}
pub(crate) struct NativeHost {
    _interface: Interface,
    thread: std::thread::ThreadId,
    project: std::sync::atomic::AtomicUsize,
    transport: Option<Transport>,
    /// 原生编辑光标定位（`SetEditCurPos2`）。缺省时退回 ARA `SetPosition`。
    seek_edit_cur: Option<SetEditCurPos2>,
    geometry: Option<GeometryApi>,
    write: Option<write::WriteApi>,
    split: Option<write::SplitApi>,
    item_state: Option<item_chunk::ItemStateApi>,
    history: Option<write::HistoryApi>,
    media: Option<media::MediaApi>,
    extended_media: Option<media::ExtendedMedia>,
    /// REAPER native MIDI read/write bundle; without it MIDI entries are unavailable as a whole.
    midi: Option<midi::MidiApi>,
    validate: Option<Validate>,
    fade_axes_v2: Option<bool>,
    /// Raw host version string (`GetAppVersion`, e.g. `"7.81/x64"`), `None` if unreadable. Kept
    /// verbatim for diagnostic bundles; the fade axis only needs the `fade_axes_v2` boolean.
    app_version: Option<String>,
    /// Multi-take enumeration (optional); without it the manifest shows only the active take.
    take_enum: Option<TakeEnumApi>,
    /// Read-only track folder entries; decoupled from the track creation bundle (see `folder`).
    folder: Option<folder::FolderApi>,
    /// FX bypass reading entries; without them bypass is always `Unknown` (render as before).
    fx_state: Option<fx_state::FxStateApi>,
    /// This instance's placement cache (see [`placement`]). Recomputed after every bind.
    placement: std::sync::Mutex<placement::PlacementCache>,
    /// Fingerprint of the last placement diagnostic (logged again only on change).
    placement_reported: std::sync::Mutex<Option<String>>,
    /// Evidence behind the last bypass reading (`take-fx; take chain: found=1/1 ...`). Written by
    /// [`Self::fx_bypass_state`], read by `roles::refresh_host_bypass_cache`; kept here to avoid a
    /// new cross-thread channel.
    bypass_note: std::sync::Mutex<String>,
    /// `GetMediaItem_Track`: item -> host track. Kept separately because under take FX the track
    /// comes only from the take -> item -> track edge, the sole source of manifest scope and track
    /// target; the read path must not depend on the write bundle.
    item_track: Option<write::Track>,
    /// Timestamp cache of Undo entries created by this instance (entry index -> Unix ms),
    /// because `Undo_GetEntryDesc` gives no time. Index-keyed is safe: the undo stack only appends
    /// at the tail and truncates at the rollback point, and recording drops all higher indices.
    /// Host-own entries have no time (`null`).
    undo_entry_times: std::sync::Mutex<std::collections::BTreeMap<i32, u64>>,
    /// Host entry for writing undo anchors (optional: without it "no host entry", with a warning).
    undo_anchor: Option<write::UndoAnchorApi>,
    /// Undo blocks (project pointers) that must end on the host thread but are dropped on another.
    /// A queue because in-place blocking marshal would deadlock (see `HostUndoBlock::drop`);
    /// [`NativeHost::drain_undo_ends`] drains it on the host thread.
    undo_ends: std::sync::Mutex<
        Vec<(
            usize,
            Option<String>,
            bool,
            std::sync::Arc<write::UndoBlockClose>,
        )>,
    >,
    /// The previous host undo reading (for `undo_cursor_moved_back`). On `setState`, "host
    /// replays the undo stack" and "host redelivers the same state" look alike; the only provable
    /// difference is the cursor direction (replay lowers it), so the previous reading is kept.
    undo_cursor: std::sync::Mutex<Option<write::UndoReading>>,
    /// Parameter-history reading cache: no per-track anchor re-read while entry / num_entries are
    /// unchanged.
    undo_reading_cache: std::sync::Mutex<Option<write::UndoReading>>,
    /// This instance holds a tick reference (only then does drop decrement the count).
    host_timer_held: std::sync::atomic::AtomicBool,
    /// Whether the tick is mounted now (by anyone); `refresh_host_transport_tick` reads it to
    /// decide on self-healing.
    host_timer_ok: std::sync::atomic::AtomicBool,
    /// Host entry for mounting the tick (`plugin_register`); `None` = not provided, no self-heal.
    plugin_register: Option<PluginRegister>,
    /// Next time a mount retry is allowed (backoff, to avoid hitting the host at 50 Hz).
    host_timer_retry_at: std::sync::Mutex<Option<std::time::Instant>>,
    /// No marshaling before this time (Unix ms); see the breaker note in `on_host`.
    host_unreachable_until: std::sync::atomic::AtomicU64,
    /// Item GUIDs whose peaks were already kicked (the recent ones remembered by
    /// [`Self::peaks_kicked`]), keeping the "one `[import] peaks` line per import" contract; see
    /// `KICKED_PEAKS_MEMORY`.
    kicked_peaks: std::sync::Mutex<std::collections::VecDeque<String>>,
    /// Auto-crossfade lengths this plugin wrote per item this session (item GUID -> seconds per
    /// side). `D_FADEINLEN_AUTO` / `D_FADEOUTLEN_AUTO` are the same slot the host writes itself,
    /// so without the last written value a read-back cannot tell a user edit from a host
    /// re-decision. Not persisted: on cold load the host value seeds it.
    auto_fade_intent: std::sync::Mutex<std::collections::BTreeMap<String, (f64, f64)>>,
    /// Resolved host action ids (key = registered fallback command id). Cached because resolving
    /// enumerates thousands of actions (a host call each); the action table is static in-process.
    action_ids: std::sync::Mutex<std::collections::BTreeMap<i32, i32>>,
}

impl NativeHost {
    /// The thread the adapter is bound to (host queries must return to it). Public because
    /// `component_set_active` decides on another thread whether to rebuild the adapter.
    pub(crate) fn bound_thread(&self) -> std::thread::ThreadId {
        self.thread
    }

    pub(crate) fn host_timer_attached(&self) -> bool {
        self.host_timer_ok
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Retries mounting the host tick (idempotent; 5 s backoff). `acquire` is called only once in
    /// `from_context`; a missing tick makes every host call wait 250 ms before the breaker trips.
    /// The view timer is the only tick still running, so it retries every 5 s.
    pub(crate) fn ensure_host_timer(&self) {
        if self
            .host_timer_ok
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return;
        }
        let Some(register) = self.plugin_register else {
            return;
        };
        {
            let mut next = self.host_timer_retry_at.lock_or_recover();
            let now = std::time::Instant::now();
            if next.is_some_and(|at| now < at) {
                return;
            }
            *next = Some(now + std::time::Duration::from_secs(5));
        }
        // Check first whether someone else mounted it: the tick is process-wide, so we then need
        // no reference of our own (drop would remove their tick; see `host_timer::acquire`).
        if host_timer::attached() {
            self.host_timer_ok
                .store(true, std::sync::atomic::Ordering::Release);
            return;
        }
        if host_timer::acquire(register) {
            self.host_timer_held
                .store(true, std::sync::atomic::Ordering::Release);
            self.host_timer_ok
                .store(true, std::sync::atomic::Ordering::Release);
            log::warn!("[reaper-host] host-thread pump re-attached by the view timer");
        }
    }

    /// Which fade axis set the host uses (`Some(true)` = 7.81+ continuous curvature/S axes).
    /// Public because shape editing depends on it (old axes write `C_FADE*SHAPE`); the frontend
    /// picks preset buttons or continuous sliders. `None` = version unreadable -> read-only.
    pub(crate) fn fade_axes_v2(&self) -> Option<bool> {
        self.fade_axes_v2
    }

    /// Multi-take enumeration entry; `None` = not provided, callers use the single active take.
    pub(super) fn take_enum(&self) -> Option<&TakeEnumApi> {
        self.take_enum.as_ref()
    }

    pub(crate) fn app_version(&self) -> Option<&str> {
        self.app_version.as_deref()
    }
}

/// Backend identity and capabilities of the REAPER adapter. Capability bits derive from the
/// existing predicates (`can_edit_clips` / `can_split_clips` / ...), the single source of "usable",
/// translated into the host-neutral [`HostCapabilities`] to avoid a drifting second copy.
/// Drop removes the host tick: the callback points into this module's code, and a call after
/// module unload is a crash.
impl Drop for NativeHost {
    fn drop(&mut self) {
        if self
            .host_timer_held
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            host_timer::release();
        }
    }
}
impl hifishifter_kernel::editor::host::EditorHost for NativeHost {
    fn kind(&self) -> hifishifter_kernel::editor::host::HostKind {
        hifishifter_kernel::editor::host::HostKind::Reaper
    }

    fn capabilities(&self) -> hifishifter_kernel::editor::host::HostCapabilities {
        // Read the cached placement (no host call): capability bits are read by bootstrap and
        // every command dispatch, far more often than manifest enumeration, and the placement was
        // just evaluated on the same refresh chain (see `resolve_placement`).
        self.capabilities_for(self.placement())
    }

    fn app_version(&self) -> Option<&str> {
        self.app_version.as_deref()
    }
}

impl NativeHost {
    /// Capability bits derived from the placement: the same host API can do different things at
    /// the two positions. Under take FX import / track creation / clipboard are disabled; take
    /// pitch stays enabled (see docs page).
    pub(crate) fn capabilities_for(
        &self,
        placement: HostPlacement,
    ) -> hifishifter_kernel::editor::host::HostCapabilities {
        let take_fx = placement.is_take_fx();
        hifishifter_kernel::editor::host::HostCapabilities {
            transport: self.transport.is_some(),
            clip_geometry: self.geometry.is_some(),
            clip_write: self.can_edit_clips(),
            split: self.can_split_clips(),
            undo_stack: self.has_project_history(),
            // Why these three are off under take FX: their target objects do not exist there.
            media_import: self.can_import_audio() && !take_fx,
            track_create: self.can_create_audio_track() && !take_fx,
            item_clipboard: self.can_clipboard_items() && !take_fx,
            // Item / take gain write-back uses the same host write API as geometry; without write
            // capability the frontend must grey the knob out instead of a 0 dB that fails.
            clip_item_gain: self.can_edit_clips(),
            clip_take_gain: self.can_edit_clips(),
            // REAPER track D_VOL is not wired into the native adapter yet: report false honestly,
            // so the plugin fader does not look adjustable while the host multiplies again.
            track_volume: false,
            clip_reverse: self.can_reverse_clips(),
            take_pitch_bridge: self.can_bridge_take_pitch(),
            fade_axes: self.fade_axes_v2.is_some(),
            // Export is host-independent: both backends only read authorized PCM and write the
            // user-chosen file.
            export_audio: true,
            export_data: true,
            midi_read: self.can_read_midi(),
            // midi_create still cannot run under take FX: it creates an item from nothing.
            midi_create: self.can_create_midi() && !take_fx,
            /*
             * midi_write does not exclude take FX: the target is the bound take, which is the
             * take FX's parent(2). Excluding it would make the most common ARA insertion
             * position read-only.
             */
            midi_write: self.can_write_midi(),
            midi_bake: self.can_create_midi() && self.can_write_midi() && !take_fx,
            // split also needs a non-empty source_path; that is a content fact judged at runtime.
            midi_split_tracks: self.can_create_midi() && self.can_write_midi() && !take_fx,
            // Always false: REAPER uses the native extension + ARA, with material authorized per
            // region. Capture is the alternative when the host gives no clip geometry, so the two
            // never hold together; true would expose a recording entry that fights ARA regions.
            capture: false,
            // Report params-only: parameter-line paste works fully (parser in
            // hifishifter-clipboard), but pasting a whole VS project needs track + item creation
            // and media import, which are not implemented plugin-side. Capability bits must
            // tell the truth.
            vs_clipboard:
                hifishifter_kernel::editor::host::VsClipboardCapability::plugin_platform_default(),
        }
    }
}
/// Re-checked before and after every external call; Arc/FUnknown references do not keep
/// project/item/take alive.
fn checked<T>(
    authorized: &(impl Fn() -> bool + ?Sized),
    call: impl FnOnce() -> T,
) -> Result<T, String> {
    if !authorized() {
        return Err("host query authorization revoked".into());
    }
    let value = call();
    if !authorized() {
        return Err("host query authorization revoked by reentry".into());
    }
    Ok(value)
}
impl NativeHost {
    /// Whether this instance is currently bypassed in the host (see [fx_state]). Runs on the host
    /// thread (marshaled, like other host queries). Not found reports `Unknown`: asserting
    /// "bypassed" on a renamed FX or a Capture instance would silence an instance that sounds.
    pub(crate) fn fx_bypass_state(&self, authorized: &impl Fn() -> bool) -> FxBypass {
        if std::thread::current().id() != self.thread {
            return self
                .on_host(|| self.fx_bypass_state(authorized))
                .unwrap_or(FxBypass::Unknown);
        }
        let Some(api) = self.fx_state.as_ref() else {
            return FxBypass::Unknown;
        };
        // Lazily evaluate here: bypass sampling is the highest-frequency path (100 ms) while
        // placement is normally evaluated by bind/manifest refresh. In between a user may have
        // moved the FX from track to take, leaving a stale cache and the wrong chain; probe once
        // if never evaluated.
        let placement = if self.placement_resolved() {
            self.placement()
        } else {
            self.resolve_placement(&[], authorized)
        };
        // Re-fetch the direct parent of each chain: the cache holds the pointer from evaluation
        // time and the host may have deleted the item/take. The re-fetched object is the same one
        // but surely alive (if it cannot be fetched fall back to the cached value, which mostly
        // reads `Unknown` after `ValidatePtr2`, never the other chain).
        let pointer = self._interface.0 as *mut c_void;
        let table = unsafe { &**pointer.cast::<*const HostVtbl>() };
        let fresh = |selector: u32, fallback: usize| -> *mut c_void {
            let parent = checked(authorized, || unsafe { (table.parent)(pointer, selector) })
                .unwrap_or(std::ptr::null_mut());
            if parent.is_null() {
                fallback as *mut c_void
            } else {
                parent
            }
        };
        match placement {
            HostPlacement::TrackFx { track } => {
                let track = self.live_chain_owner(fresh(1, track), c"MediaTrack*", authorized);
                let Some(track) = track else {
                    return FxBypass::Unknown;
                };
                let chain = fx_state::TrackChain::new(&api.track, track, authorized);
                self.record_bypass_reading("track", placement, &chain)
            }
            HostPlacement::TakeFx { take, .. } => {
                // Not found is `Unknown`: never fall back to the track chain (another's switch).
                let Some(take_api) = api.take.as_ref() else {
                    return FxBypass::Unknown;
                };
                let take = self.live_chain_owner(fresh(2, take), c"MediaItem_Take*", authorized);
                let Some(take) = take else {
                    return FxBypass::Unknown;
                };
                let chain = fx_state::TakeChain::new(take_api, take, authorized);
                self.record_bypass_reading("take", placement, &chain)
            }
            HostPlacement::Unbound => FxBypass::Unknown,
        }
    }

    /// Reads one chain and records the evidence for logs and diagnostics. The four facts are kept
    /// because identical verdicts with different facts (`gate=unknown` vs `gate=open`) are the
    /// fork in debugging.
    fn record_bypass_reading(
        &self,
        chain_kind: &str,
        placement: HostPlacement,
        chain: &dyn fx_state::FxChain,
    ) -> FxBypass {
        let reading = match fx_state::read_chain(chain, hifishifter_plugin_core::CLASS_NAME) {
            Ok(reading) => reading,
            Err(error) => {
                *self.bypass_note.lock_or_recover() = format!("{chain_kind} chain: {error}");
                return FxBypass::Unknown;
            }
        };
        *self.bypass_note.lock_or_recover() = format!(
            "{}; {} chain: {}",
            placement.as_str(),
            chain_kind,
            reading.summary()
        );
        reading.verdict
    }

    /// Evidence of the last bypass reading, e.g.
    /// `take-fx; take chain: found=1/1 enabled=1 offline=0 gate=unknown`. Logged by
    /// `render::extension::roles` only when the verdict changes.
    pub(crate) fn host_bypass_note(&self) -> String {
        self.bypass_note.lock_or_recover().clone()
    }

    /// QI from the real host context; parent(3) is the owning project (never the active project
    /// or a guess by track name).
    /// # Safety
    /// `context` is a live FUnknown readable during initialization; the host keeps the
    /// interface/API valid while the owning reference is held.
    pub unsafe fn from_context(
        context: *mut c_void,
        authorized: impl Fn() -> bool,
    ) -> Option<Self> {
        if context.is_null() || !authorized() {
            return None;
        }
        // Use `platform_iid`, not `uid_guid`: queryInterface compares IIDs byte for byte and the
        // VST3 INLINE_UID expands to two layouts (Windows COM/GUID, Linux / macOS per-word big
        // endian; see `platform_iid` in vst3.rs). A hard-coded COM layout never hit on Linux.
        let mut pointer = std::ptr::null_mut();
        let mut result = unsafe {
            ((**context.cast::<*const UnknownVtbl>()).query)(
                context,
                platform_iid(IID).as_ptr(),
                &mut pointer,
            )
        };
        // Also try the other layout: forwarding layers (Wine / CrossOver / wrapper processes) may
        // compare IIDs their own way; log a hit so it becomes a readable fact.
        if pointer.is_null() {
            result = unsafe {
                ((**context.cast::<*const UnknownVtbl>()).query)(
                    context,
                    alternate_iid(IID).as_ptr(),
                    &mut pointer,
                )
            };
            if !pointer.is_null() {
                crate::log_line(
                    "[reaper-host] the host answers in the alternate IID layout \
                     (platform_iid missed; forwarding layer?)",
                );
            }
        }
        if result != K_RESULT_OK || pointer.is_null() {
            crate::log_line(&format!(
                "[reaper-host] QI result={result} interface={} (iid layout={}, tried both)",
                !pointer.is_null(),
                crate::vst3_abi::iid_layout()
            ));
            return None;
        }
        let interface = Interface(pointer as usize);
        crate::log_line("[reaper-host] QI succeeded");
        if !authorized() {
            return None;
        }
        let table = unsafe { &**pointer.cast::<*const HostVtbl>() };
        let project = checked(&authorized, || unsafe { (table.parent)(pointer, 3) }).ok()?;
        if project.is_null() {
            // Measured: initialize has no project attached yet; keep the owning interface and bind
            // later along the same direct parent only.
            crate::log_line(
                "[reaper-host] initialization parent(project) pending; retaining host interface",
            );
        }
        let api = |name: &std::ffi::CStr| {
            checked(&authorized, || unsafe {
                (table.api)(pointer, name.as_ptr())
            })
        };
        // SAFETY: each name/type comes from the pinned official header; a missing API only
        // disables the matching optional capability.
        macro_rules! lookup {
            ($name:expr,$ty:ty) => {{
                let p = api($name).ok()?;
                if p.is_null() {
                    None
                } else {
                    Some(unsafe { std::mem::transmute::<*mut c_void, $ty>(p) })
                }
            }};
        }
        let position = lookup!(c"GetPlayPositionEx", Position);
        let cursor = lookup!(c"GetCursorPositionEx", Position);
        let state = lookup!(c"GetPlayStateEx", PlayState);
        let seek_edit_cur = lookup!(c"SetEditCurPos2", SetEditCurPos2);
        let transport = position
            .zip(cursor)
            .zip(state)
            .map(|((position, cursor), state)| Transport {
                position,
                cursor,
                state,
            });
        let validate = lookup!(c"ValidatePtr2", Validate);
        // The official GetAppVersion returns a static string; only known versions select the
        // new/old fade axis.
        let version = lookup!(c"GetAppVersion", AppVersion);
        let app_version = version
            .and_then(|getter| checked(&authorized, || unsafe { getter() }).ok())
            .filter(|value| !value.is_null())
            .and_then(|value| unsafe { std::ffi::CStr::from_ptr(value) }.to_str().ok())
            .map(str::to_owned);
        let fade_axes_v2 = app_version.as_deref().and_then(new_fade_axes);
        let item = lookup!(c"GetMediaItemTake_Item", TakeItem);
        let item_value = lookup!(c"GetMediaItemInfo_Value", Value);
        let take_value = lookup!(c"GetMediaItemTakeInfo_Value", Value);
        let item_guid = lookup!(c"GetSetMediaItemInfo_String", Guid);
        let take_guid = lookup!(c"GetSetMediaItemTakeInfo_String", Guid);
        let count = lookup!(c"GetTakeNumStretchMarkers", PlayState);
        let marker = lookup!(c"GetTakeStretchMarker", Marker);
        let slope = lookup!(c"GetTakeStretchMarkerSlope", Slope);
        let change = lookup!(c"GetProjectStateChangeCount", PlayState);
        // Multi-take enumeration: both functions must exist to "list takes"; direction reading is
        // separately optional. Signatures verified in `reaper_plugin_functions.h`:
        // `int GetMediaItemNumTakes(MediaItem*)`,
        // `MediaItem_Take* GetMediaItemTake(MediaItem*, int)`.
        // The file-name and direction readers are independently optional (each degrades alone).
        let source_file_name = lookup!(c"GetMediaSourceFileName", SourceFileName);
        let source_length = lookup!(c"GetMediaSourceLength", media::SourceLength);
        let take_direction = lookup!(c"GetMediaItemTake_Source", TakeSource)
            .zip(lookup!(c"PCM_Source_GetSectionInfo", SectionInfo))
            .map(|(source, section)| TakeDirectionApi {
                source,
                section,
                filename: source_file_name,
                length: source_length,
            });
        let take_enum = lookup!(c"GetMediaItemNumTakes", TakeCount)
            .zip(lookup!(c"GetMediaItemTake", TakeAt))
            .map(|(count, at)| TakeEnumApi {
                count,
                at,
                direction: take_direction,
            });
        // Minimal MIDI read bundle: any missing required function makes it `None` so the frontend
        // greys it out instead of failing midway after a click.
        let midi = match (
            lookup!(c"TakeIsMIDI", midi::TakeIsMidi),
            lookup!(c"MIDI_CountEvts", midi::MidiCountEvts),
            lookup!(c"MIDI_GetNote", midi::MidiGetNote),
            lookup!(c"MIDI_GetAllEvts", midi::MidiGetAllEvts),
            lookup!(c"MIDI_GetProjTimeFromPPQPos", midi::MidiProjTimeFromPpq),
            lookup!(c"GetActiveTake", midi::ActiveTake),
        ) {
            (
                Some(take_is_midi),
                Some(count),
                Some(get_note),
                Some(get_all),
                Some(proj_time),
                active_take,
            ) => Some(midi::MidiApi {
                active_take,
                take_is_midi,
                count,
                get_note,
                get_all,
                set_all: lookup!(c"MIDI_SetAllEvts", midi::MidiSetAllEvts),
                hash: lookup!(c"MIDI_GetHash", midi::MidiGetHash),
                proj_time_from_ppq: proj_time,
                ppq_from_proj_time: lookup!(
                    c"MIDI_GetPPQPosFromProjTime",
                    midi::MidiPpqFromProjTime
                ),
                sort: lookup!(c"MIDI_Sort", midi::MidiSort),
                create_item: lookup!(c"CreateNewMIDIItemInProj", midi::CreateMidiItem),
                track_fx_instrument: lookup!(c"TrackFX_GetInstrument", midi::TrackFxInstrument),
            }),
            _ => None,
        };
        let tracks = match (
            lookup!(c"InsertTrackInProject", media::InsertTrack),
            lookup!(c"CountTracks", media::CountTracks),
            lookup!(c"GetTrack", media::GetTrack),
            lookup!(c"TrackFX_AddByName", media::AddFx),
            lookup!(c"DeleteTrack", media::DeleteTrack),
            lookup!(c"CountTrackMediaItems", media::TrackCount),
            lookup!(c"TrackFX_GetCount", media::TrackCount),
            lookup!(c"TrackFX_GetFXGUID", media::FxGuid),
        ) {
            (
                Some(insert),
                Some(count),
                Some(get),
                Some(add_fx),
                Some(delete),
                Some(item_count),
                Some(fx_count),
                Some(fx_guid),
            ) => Some(media::NewTrackApi {
                insert,
                count,
                get,
                add_fx,
                delete,
                item_count,
                fx_count,
                fx_guid,
            }),
            _ => None,
        };
        let extended_media = Some(media::ExtendedMedia {
            picker: lookup!(c"GetUserFileName", media::MultiPicker),
            tracks,
        });
        // `PCM_Source_BuildPeaks` is an enhancement (see `media::HostTrackTarget::kick_peaks`):
        // fetch it before the `match`, or the `?` in `lookup!` would turn "one optional entry
        // missing" into "the whole media API unavailable".
        let build_peaks = lookup!(c"PCM_Source_BuildPeaks", media::BuildPeaks);
        // Fetch first, pair later (same reason as above). These three are enhancements: without
        // any of them import still works, only the take-side self-check is lost.
        let take_extras = (
            lookup!(c"SetActiveTake", media::SetActiveTake),
            lookup!(c"CountTakes", media::CountTakes),
            lookup!(c"GetSetMediaItemTakeInfo_String", media::TakeString),
        );
        let media = match (
            lookup!(c"PCM_Source_CreateFromFileEx", media::CreateSource),
            lookup!(c"PCM_Source_Destroy", media::DestroySource),
            lookup!(c"GetMediaSourceLength", media::SourceLength),
            lookup!(c"AddMediaItemToTrack", media::CreateItem),
            lookup!(c"AddTakeToMediaItem", media::CreateTake),
            lookup!(c"GetSetMediaItemTakeInfo", media::TakeInfo),
            lookup!(c"DeleteTrackMediaItem", media::DeleteItem),
            lookup!(c"GetSetMediaTrackInfo_String", Guid),
            lookup!(c"GetUserFileNameForRead", media::FilePicker),
        ) {
            (
                Some(create_source),
                Some(destroy_source),
                Some(length),
                Some(create_item),
                Some(create_take),
                Some(take_info),
                Some(delete_item),
                Some(track_guid),
                Some(picker),
            ) => Some(media::MediaApi {
                create_source,
                destroy_source,
                length,
                create_item,
                create_take,
                take_info,
                delete_item,
                track_guid,
                picker,
                set_active_take: take_extras.0,
                count_takes: take_extras.1,
                take_string: take_extras.2,
                build_peaks,
            }),
            _ => None,
        };
        let history = match (
            lookup!(c"Undo_DoUndo2", write::UndoAction),
            lookup!(c"Undo_DoRedo2", write::UndoAction),
            lookup!(c"Undo_CanUndo2", write::UndoLabel),
            lookup!(c"Undo_CanRedo2", write::UndoLabel),
            lookup!(c"Undo_GetCurEntry", write::UndoAction),
            lookup!(c"Undo_GetNumEntries", write::UndoAction),
            lookup!(c"Undo_GetEntryDesc", write::UndoEntry),
        ) {
            (
                Some(undo),
                Some(redo),
                Some(can_undo),
                Some(can_redo),
                Some(current),
                Some(count),
                Some(entry),
            ) => Some(write::HistoryApi {
                undo,
                redo,
                can_undo,
                can_redo,
                current,
                count,
                entry,
            }),
            _ => None,
        };
        let split = lookup!(c"SplitMediaItem", write::Split)
            .zip(lookup!(c"GetActiveTake", write::Track))
            .map(|(split, active_take)| write::SplitApi { split, active_take });
        let item_state = match (
            lookup!(c"GetItemStateChunk", item_chunk::GetChunk),
            lookup!(c"SetItemStateChunk", item_chunk::SetChunk),
            lookup!(c"genGuid", item_chunk::GenGuid),
            lookup!(c"guidToString", item_chunk::GuidString),
        ) {
            (Some(get), Some(set), Some(generate), Some(stringify)) => {
                Some(item_chunk::ItemStateApi {
                    get,
                    set,
                    generate,
                    stringify,
                })
            }
            _ => None,
        };
        // item -> host track: the write bundle and the read path (take FX manifest scope) both
        // need it, so it is kept separately and does not vanish with write capability.
        let item_track = lookup!(c"GetMediaItem_Track", write::Track);
        let write = match (
            lookup!(c"SetMediaItemInfo_Value", write::SetValue),
            lookup!(c"SetMediaItemTakeInfo_Value", write::SetValue),
            lookup!(c"GetSetMediaItemTakeInfo_String", write::SetString),
            item_track,
            lookup!(c"MoveMediaItemToTrack", write::Move),
            lookup!(c"Undo_BeginBlock2", write::Begin),
            lookup!(c"Undo_EndBlock2", write::End),
            lookup!(c"UpdateItemInProject", write::Update),
            lookup!(c"UpdateArrange", write::Arrange),
        ) {
            (
                Some(set_item),
                Some(set_take),
                Some(set_take_string),
                Some(item_track),
                Some(move_item),
                Some(begin),
                Some(end),
                Some(update),
                Some(arrange),
            ) => Some(write::WriteApi {
                set_item,
                set_take,
                set_take_string,
                item_track,
                move_item,
                begin,
                end,
                update,
                arrange,
            }),
            _ => None,
        };
        let geometry = match (
            validate, item, item_value, take_value, item_guid, take_guid, count, marker, slope,
            change,
        ) {
            (
                Some(validate),
                Some(item),
                Some(item_value),
                Some(take_value),
                Some(item_guid),
                Some(take_guid),
                Some(count),
                Some(marker),
                Some(slope),
                Some(change),
            ) => Some(GeometryApi {
                validate,
                item,
                item_value,
                take_value,
                item_guid,
                take_guid,
                count,
                marker,
                slope,
                change,
            }),
            _ => None,
        };
        // Read-only track folder entries; deliberately not reusing `media::NewTrackApi`'s
        // CountTracks/GetTrack (complete only when track creation is allowed).
        let folder = match (
            lookup!(c"CountTracks", folder::CountTracks),
            lookup!(c"GetTrack", folder::GetTrack),
            lookup!(c"GetMediaTrackInfo_Value", folder::TrackValue),
            lookup!(c"GetSetMediaTrackInfo_String", folder::TrackText),
            lookup!(c"ValidatePtr2", folder::Validate),
            lookup!(c"GetProjectStateChangeCount", folder::ChangeCount),
        ) {
            (Some(count), Some(get), Some(value), Some(text), Some(validate), Some(change)) => {
                Some(folder::FolderApi {
                    count,
                    get,
                    value,
                    text,
                    validate,
                    change,
                })
            }
            _ => None,
        };
        let undo_anchor = lookup!(c"CountTracks", folder::CountTracks)
            .zip(lookup!(c"GetTrack", folder::GetTrack))
            .zip(lookup!(c"GetSetMediaTrackInfo_String", folder::TrackText))
            .map(|((count, get), text)| write::UndoAnchorApi { count, get, text });
        // FX bypass readings: four per chain, none optional (a miss degrades to Unknown). The take
        // side is independently optional: `TakeFX_*` entered hosts later, and binding it to the
        // track side would stop an old host from reading even track FX bypass.
        let track_chain = match (
            lookup!(c"TrackFX_GetCount", fx_state::FxCount),
            lookup!(c"TrackFX_GetEnabled", fx_state::FxEnabled),
            lookup!(c"TrackFX_GetOffline", fx_state::FxOffline),
            lookup!(c"TrackFX_GetFXName", fx_state::FxName),
            lookup!(c"GetMediaTrackInfo_Value", fx_state::TrackValue),
        ) {
            (Some(count), Some(enabled), Some(offline), Some(name), Some(track_value)) => {
                Some(fx_state::TrackChainApi {
                    count,
                    enabled,
                    offline,
                    name,
                    track_value,
                })
            }
            _ => None,
        };
        // The take side needs only four: there is no whole-chain switch for takes (see `fx_state`);
        // reading a nonexistent parameter and trusting the host's 0 once silenced take FX.
        let take_chain = match (
            lookup!(c"TakeFX_GetCount", fx_state::FxCount),
            lookup!(c"TakeFX_GetEnabled", fx_state::FxEnabled),
            lookup!(c"TakeFX_GetOffline", fx_state::FxOffline),
            lookup!(c"TakeFX_GetFXName", fx_state::FxName),
        ) {
            (Some(count), Some(enabled), Some(offline), Some(name)) => {
                Some(fx_state::TakeChainApi {
                    count,
                    enabled,
                    offline,
                    name,
                })
            }
            _ => None,
        };
        let fx_state = track_chain.map(|track| fx_state::FxStateApi {
            track,
            take: take_chain,
        });
        let plugin_register = lookup!(c"plugin_register", PluginRegister);
        // Mount the tick here: `from_context` runs only on the host model/UI thread
        // (`setActive` / init), and `plugin_register` itself needs the host thread.
        let host_timer_held = match plugin_register {
            Some(register) => host_timer::acquire(register),
            None => false,
        };
        Some(Self {
            _interface: interface,
            host_timer_held: std::sync::atomic::AtomicBool::new(host_timer_held),
            host_timer_ok: std::sync::atomic::AtomicBool::new(
                host_timer_held || host_timer::attached(),
            ),
            plugin_register,
            host_timer_retry_at: std::sync::Mutex::new(None),
            host_unreachable_until: std::sync::atomic::AtomicU64::new(0),
            thread: std::thread::current().id(),
            project: std::sync::atomic::AtomicUsize::new(project as usize),
            transport,
            seek_edit_cur,
            geometry,
            write,
            split,
            item_state,
            history,
            media,
            extended_media,
            midi,
            validate,
            fade_axes_v2,
            app_version,
            take_enum,
            folder,
            fx_state,
            placement: std::sync::Mutex::new(placement::PlacementCache::default()),
            placement_reported: std::sync::Mutex::new(None),
            bypass_note: std::sync::Mutex::new(String::new()),
            item_track,
            undo_entry_times: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            undo_anchor,
            undo_ends: std::sync::Mutex::new(Vec::new()),
            undo_cursor: std::sync::Mutex::new(None),
            undo_reading_cache: std::sync::Mutex::new(None),
            kicked_peaks: std::sync::Mutex::new(std::collections::VecDeque::new()),
            auto_fade_intent: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            action_ids: std::sync::Mutex::new(std::collections::BTreeMap::new()),
        })
    }
    /// Fetches a native host entry on demand (error if missing). These entries serve only cold
    /// structural write-back paths, so a miss fails only that path and never decides whether the
    /// adapter can be built.
    pub(super) fn native_api<T: Copy>(
        &self,
        name: &std::ffi::CStr,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<T, String> {
        let pointer = self._interface.0 as *mut c_void;
        // SAFETY: the interface stays valid for this object's lifetime; the function table is
        // read per the `HostVtbl` layout.
        let table = unsafe { &**pointer.cast::<*const HostVtbl>() };
        let function = checked(authorized, || unsafe {
            (table.api)(pointer, name.as_ptr())
        })?;
        if function.is_null() {
            return Err(format!(
                "REAPER API unavailable: {}",
                name.to_string_lossy()
            ));
        }
        Ok(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&function) })
    }

    /// Model value of this item's auto-crossfade: the plugin's own if written this session, else
    /// seeded from the host.
    fn model_auto_fades(&self, item_id: &str, host_in: f64, host_out: f64) -> (f64, f64) {
        let Some((model_in, model_out)) = self
            .auto_fade_intent
            .lock_or_recover()
            .get(item_id)
            .copied()
        else {
            // Cold load: nothing written for this item yet, the host value is the project's truth.
            return (host_in, host_out);
        };
        if (model_in - host_in).abs() > 1e-9 || (model_out - host_out).abs() > 1e-9 {
            // Debug level: it hits on the frame where the host wrote and we did not, a reading and
            // not a fault. The key includes the item so one item's drift cannot swallow another's.
            let key = format!("ara.host-auto-fade-drift:{item_id}");
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Debug,
                &key,
                format_args!(
                    "[ara] host auto-fade drifted from the model (item={item_id}, host={host_in:.3}/{host_out:.3}, model={model_in:.3}/{model_out:.3})"
                ),
            );
        }
        (model_in, model_out)
    }

    /// Records the auto-crossfade the plugin wrote for this item; the next read-back trusts it.
    pub(super) fn remember_auto_fades(&self, item_id: &str, auto_in: f64, auto_out: f64) {
        self.auto_fade_intent
            .lock_or_recover()
            .insert(item_id.to_owned(), (auto_in, auto_out));
    }

    /// After host undo / redo / replay: all remembered auto-fade targets are invalid. They must be
    /// cleared because `model_auto_fades` returns the cached value without reading the host; the
    /// host undo restores `D_FADE*LEN_AUTO`, and the next read-back then seeds from the host.
    pub(crate) fn forget_auto_fade_intents(&self) {
        self.auto_fade_intent.lock_or_recover().clear();
    }
    pub(super) fn peaks_kicked(&self, item_guid: &str) -> bool {
        self.kicked_peaks
            .lock_or_recover()
            .iter()
            .any(|known| known == item_guid)
    }

    /// Remembers that this item's peaks were kicked and drops the oldest entry.
    pub(super) fn remember_peaks_kick(&self, item_guid: &str) {
        let mut known = self.kicked_peaks.lock_or_recover();
        if !known.iter().any(|entry| entry == item_guid) {
            known.push_back(item_guid.to_owned());
        }
        while known.len() > KICKED_PEAKS_MEMORY {
            known.pop_front();
        }
    }

    pub(crate) fn on_host_thread(&self) -> bool {
        std::thread::current().id() == self.thread
    }

    /// Marshals a host call to the host thread and waits for it in place. Entries switch thread
    /// once at the outermost level (`if !on_host_thread() { return self.on_host(|| ...)? }`);
    /// inner calls run inline. The caller blocks until return, so borrowed data is never accessed
    /// concurrently (see `host::marshal::scoped`).
    pub(crate) fn on_host<R: Send>(&self, job: impl FnOnce() -> R) -> Result<R, String> {
        if self.on_host_thread() {
            return Ok(job());
        }
        // Circuit breaker: when the host thread does not pick up tasks every entry would wait
        // 250 ms, and one editor refresh makes a dozen host calls (2.5 s per tick). Remember "no
        // one came" and fail fast for a short window, then retry once the host pumps again.
        let now = unix_millis();
        if now
            < self
                .host_unreachable_until
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err("the host thread is not pumping host calls right now".into());
        }
        match crate::host::marshal::scoped(self.thread, job) {
            Ok(value) => Ok(value),
            Err(error) => {
                if matches!(error, crate::host::marshal::HostThreadError::Unpicked) {
                    self.host_unreachable_until.store(
                        now.saturating_add(HOST_UNREACHABLE_BACKOFF_MS),
                        std::sync::atomic::Ordering::Release,
                    );
                    // Log one dedicated line: the error reaches the frontend as a command failure
                    // (`[cmd] ... failed: host thread did not pick ...`) but really means the host
                    // is not pumping; `pending` and `kind` show who waits for whom.
                    static MARSHAL_TIMEOUTS: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(0);
                    let total =
                        MARSHAL_TIMEOUTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    let callback = crate::host::reentrancy::current_callback();
                    let last_callback = crate::host::reentrancy::last_completed_callback();
                    hifishifter_kernel::log_limiter::emit_limited_key(
                        log::Level::Warn,
                        "host.marshal.timeout",
                        format_args!(
                            "[host] marshal timeout kind={} waited_ms={} pending={} pending_kinds={} host_callback={} age_ms={} last_callback={} last_ms={} total={}",
                            std::thread::current().name().unwrap_or("unnamed"),
                            crate::host::marshal::host_thread_timeout().as_millis(),
                            crate::host::marshal::pending(),
                            crate::host::marshal::pending_summary(),
                            callback.map(|value| value.0).unwrap_or("none"),
                            callback.map(|value| value.1).unwrap_or(0),
                            last_callback.map(|value| value.0).unwrap_or("none"),
                            last_callback.map(|value| value.1).unwrap_or(0),
                            total
                        ),
                    );
                }
                Err(error.message())
            }
        }
    }

    /// The project attaches lazily from the same interface's direct parent only; null is
    /// rejected and the API's "current project" is not borrowed. Once bound it is not rebound on
    /// tab switches; thread and authorization checks still apply.
    fn project(&self, authorized: &impl Fn() -> bool) -> Result<*mut c_void, String> {
        if !self.on_host_thread() {
            // Raw pointers are not `Send`: cross the boundary as `usize` and restore afterwards.
            return self
                .on_host(|| self.project(authorized).map(|pointer| pointer as usize))?
                .map(|pointer| pointer as *mut c_void);
        }
        if std::thread::current().id() != self.thread {
            return Err("REAPER project queried outside its model/UI thread".into());
        }
        let known = self.project.load(std::sync::atomic::Ordering::Acquire);
        if known != 0 {
            return Ok(known as *mut c_void);
        }
        let pointer = self._interface.0 as *mut c_void;
        let table = unsafe { &**pointer.cast::<*const HostVtbl>() };
        let project = checked(authorized, || unsafe { (table.parent)(pointer, 3) })?;
        if project.is_null() {
            return Err("REAPER direct parent project not attached yet".into());
        }
        self.project
            .store(project as usize, std::sync::atomic::Ordering::Release);
        crate::log_line("[reaper-host] direct project attached on model/UI thread");
        Ok(project)
    }
    /// Reads the latency-compensated audible position on the original UI thread; pause keeps the
    /// play position, only a full stop reads the edit cursor.
    pub fn sample(&self, authorized: impl Fn() -> bool) -> Result<(f64, bool), String> {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.sample(authorized))?;
        }
        if std::thread::current().id() != self.thread {
            return Err("REAPER transport queried outside its model/UI thread".into());
        }
        let api = self
            .transport
            .as_ref()
            .ok_or("REAPER transport API unavailable")?;
        let project = self.project(&authorized)?;
        let valid = || -> Result<(), String> {
            if let Some(validate) = self.validate {
                if !checked(&authorized, || unsafe {
                    validate(project, project, c"ReaProject*".as_ptr())
                })? {
                    return Err("invalid REAPER project".into());
                }
            }
            Ok(())
        };
        valid()?;
        let state = checked(&authorized, || unsafe { (api.state)(project) })?;
        if state < 0 {
            return Err("invalid REAPER play state".into());
        }
        valid()?;
        let position = checked(&authorized, || unsafe {
            if state & 3 != 0 {
                (api.position)(project)
            } else {
                (api.cursor)(project)
            }
        })?;
        if !position.is_finite() {
            return Err("invalid REAPER project position".into());
        }
        valid()?;
        Ok((position, state & 1 != 0))
    }

    /// 用 REAPER 原生 `SetEditCurPos2` 把编辑光标移到 `position_sec`。
    ///
    /// 返回 `Ok(true)` = 已调用原生 API；`Ok(false)` = 宿主没提供这个入口，调用方
    /// 应退回 ARA 的 `requestSetPlaybackPosition`。
    ///
    /// 【为什么不能只用 ARA 定位】REAPER 7.85 上 `requestSetPlaybackPosition` 会把
    /// 停止态的传输层拉起来（实测 17.6 → 17.967 → 18.033 …）。`SetEditCurPos2` 的
    /// `seekplay=false` 是官方 API 对「只定位、不播放」的显式语义。
    pub(crate) fn set_edit_cursor(
        &self,
        position_sec: f64,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<bool, String> {
        if !position_sec.is_finite() {
            return Err("invalid REAPER edit cursor position".into());
        }
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.set_edit_cursor(position_sec, authorized))?;
        }
        let Some(set_edit_cur_pos2) = self.seek_edit_cur else {
            return Ok(false);
        };
        let project = self.project(&|| authorized())?;
        checked(authorized, || unsafe {
            set_edit_cur_pos2(project, position_sec, false, false)
        })?;
        Ok(true)
    }

    /// Read-only change token for UI caches; negative / wrapping values are legal, monotonicity is
    /// not assumed, and the counter is not a take lease.
    pub(crate) fn geometry_revision(&self, authorized: impl Fn() -> bool) -> Result<i32, String> {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.geometry_revision(authorized))?;
        }
        if std::thread::current().id() != self.thread {
            return Err("REAPER geometry queried outside its model/UI thread".into());
        }
        let api = self
            .geometry
            .as_ref()
            .ok_or("REAPER geometry API unavailable")?;
        let project = self.project(&authorized)?;
        // SAFETY: the typed API comes from the audited official header; caller authorization is
        // re-checked before and after each query.
        if !checked(&authorized, || unsafe {
            (api.validate)(project, project, c"ReaProject*".as_ptr())
        })? {
            return Err("invalid REAPER project/type ownership".into());
        }
        checked(&authorized, || unsafe { (api.change)(project) })
    }
    /// Accepts only the direct parent(2) take; the single ARA binding is frozen by the caller and
    /// re-checked around every getter.
    pub fn geometry(
        &self,
        authorized: impl Fn() -> bool,
    ) -> Result<super::geometry::HostClipGeometry, String> {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.geometry(authorized))?;
        }
        if std::thread::current().id() != self.thread {
            return Err("REAPER geometry queried outside its model/UI thread".into());
        }
        let pointer = self._interface.0 as *mut c_void;
        let table = unsafe { &**pointer.cast::<*const HostVtbl>() };
        let take = checked(&authorized, || unsafe { (table.parent)(pointer, 2) })?;
        self.geometry_for_take(take, authorized)
    }
    /// Reads a take's direction and SECTION bounds; unreadable gives `None` (forward, no section).
    /// Not an error: direction is extra render input, and failing a whole manifest over it would
    /// make an optional enhancement a hard dependency. `PCM_Source_GetSectionInfo` returning false
    /// means "not a section/reverse block", treated as forward (as `loop_enabled`).
    pub(super) fn take_direction_facts(
        &self,
        take: *mut c_void,
        authorized: &impl Fn() -> bool,
    ) -> Option<TakeDirectionFacts> {
        if !self.on_host_thread() {
            return self
                .on_host(|| self.take_direction_facts(take, authorized))
                .unwrap_or(None);
        }
        let api = self.take_enum.as_ref()?.direction.as_ref()?;
        let geometry = self.geometry.as_ref()?;
        let project = self.project(authorized).ok()?;
        let source = checked(authorized, || unsafe { (api.source)(take) }).ok()?;
        if source.is_null() {
            return None;
        }
        // Same rule as other host reads: validate the source pointer with ValidatePtr2 first.
        if !checked(authorized, || unsafe {
            (geometry.validate)(project, source, c"PCM_source*".as_ptr())
        })
        .ok()?
        {
            return None;
        }
        let mut offset = 0.0_f64;
        let mut length = 0.0_f64;
        let mut reversed = false;
        let ok = checked(authorized, || unsafe {
            (api.section)(source, &mut offset, &mut length, &mut reversed)
        })
        .ok()?;
        if !ok {
            return None;
        }
        // Keep offset/length too: they are the take's addressable source range, the shared solve's
        // input for the mirror axis. An invalid length (non-finite / <= 0) means "no section"; do
        // not guess a default.
        let section = (offset.is_finite() && length.is_finite() && length > 0.0).then_some(
            hifishifter_kernel::take_geometry::SourceSection {
                start_sec: offset,
                length_sec: Some(length),
            },
        );
        Some(TakeDirectionFacts { reversed, section })
    }
    /// Take source total length in seconds (`GetMediaSourceLength`); `None` if unreadable.
    /// Rejected: null / mis-shaped source, length reported in quarter notes (`lengthIsQN`), and
    /// non-finite or non-positive length. (The file-name reader below shares this API bundle.)
    pub(super) fn take_source_length(
        &self,
        take: *mut c_void,
        authorized: &impl Fn() -> bool,
    ) -> Option<f64> {
        if !self.on_host_thread() {
            return self
                .on_host(|| self.take_source_length(take, authorized))
                .unwrap_or(None);
        }
        let api = self.take_enum.as_ref()?.direction.as_ref()?;
        let length_of = api.length?;
        let geometry = self.geometry.as_ref()?;
        let project = self.project(authorized).ok()?;
        let source = checked(authorized, || unsafe { (api.source)(take) }).ok()?;
        if source.is_null() {
            return None;
        }
        if !checked(authorized, || unsafe {
            (geometry.validate)(project, source, c"PCM_source*".as_ptr())
        })
        .ok()?
        {
            return None;
        }
        let mut quarter_notes = false;
        let seconds = checked(authorized, || unsafe {
            length_of(source, &mut quarter_notes)
        })
        .ok()?;
        if quarter_notes || !seconds.is_finite() || seconds <= 0.0 {
            return None;
        }
        Some(seconds)
    }

    pub(super) fn take_source_file_name(
        &self,
        take: *mut c_void,
        authorized: &impl Fn() -> bool,
    ) -> Option<String> {
        if !self.on_host_thread() {
            return self
                .on_host(|| self.take_source_file_name(take, authorized))
                .unwrap_or(None);
        }
        let api = self.take_enum.as_ref()?.direction.as_ref()?;
        let filename = api.filename?;
        let geometry = self.geometry.as_ref()?;
        let project = self.project(authorized).ok()?;
        let source = checked(authorized, || unsafe { (api.source)(take) }).ok()?;
        if source.is_null() {
            return None;
        }
        if !checked(authorized, || unsafe {
            (geometry.validate)(project, source, c"PCM_source*".as_ptr())
        })
        .ok()?
        {
            return None;
        }
        // `GetMediaSourceFileName` reports no required length and silently truncates when the
        // buffer is short; a truncated path would be a plausible but wrong fallback identity.
        // Size the buffer for the Windows extended path limit (32767 wide chars, up to about
        // 128 KiB in UTF-8) and return `None` if no NUL terminator is found.
        let mut buffer = [0u8; 32768];
        checked(authorized, || unsafe {
            filename(source, buffer.as_mut_ptr().cast(), buffer.len() as i32)
        })
        .ok()?;
        let end = buffer.iter().position(|byte| *byte == 0)?;
        if end == 0 {
            return None;
        }
        std::str::from_utf8(&buffer[..end]).ok().map(str::to_owned)
    }
    /// Lenient geometry of a MIDI take: the strict audio criteria do not hold for MIDI takes (no
    /// audio source, empty `D_LENGTH` may be 0, some hosts report `D_PLAYRATE` 0). Only fields a
    /// MIDI item really owns are read, the rest get neutral values, and no field returns `Err`.
    fn geometry_for_midi_take(
        &self,
        take: *mut c_void,
        authorized: &impl Fn() -> bool,
    ) -> Result<super::geometry::HostClipGeometry, String> {
        use super::geometry::HostClipGeometry;
        // The caller (`geometry_for_take`) is on the host thread already; assertion guard only.
        if std::thread::current().id() != self.thread {
            return Err("REAPER geometry queried outside its model/UI thread".into());
        }
        let api = self
            .geometry
            .as_ref()
            .ok_or("REAPER geometry API unavailable")?;
        let project = self.project(authorized)?;
        let valid = |object, kind: &std::ffi::CStr| -> Result<(), String> {
            if checked(authorized, || unsafe {
                (api.validate)(project, object, kind.as_ptr())
            })? {
                Ok(())
            } else {
                Err("invalid REAPER project/type ownership".into())
            }
        };
        valid(project, c"ReaProject*")?;
        if take.is_null() {
            return Err("REAPER direct parent take unavailable".into());
        }
        valid(take, c"MediaItem_Take*")?;
        let item = checked(authorized, || unsafe { (api.item)(take) })?;
        if item.is_null() {
            return Err("REAPER take parent item unavailable".into());
        }
        valid(item, c"MediaItem*")?;
        let guid = |object, getter: Guid| -> Result<String, String> {
            let mut bytes = [0u8; 64];
            if !checked(authorized, || unsafe {
                getter(object, c"GUID".as_ptr(), bytes.as_mut_ptr().cast(), false)
            })? {
                return Err("REAPER GUID unavailable".into());
            }
            if bytes[38] != 0 || bytes[0] != b'{' || bytes[37] != b'}' {
                return Err("invalid REAPER GUID".into());
            }
            Ok(String::from_utf8_lossy(&bytes[..38]).into_owned())
        };
        let item_id = guid(item, api.item_guid)?;
        let take_id = guid(take, api.take_guid)?;
        // Read one field; non-finite / failed reads fall back to a neutral value (MIDI rule).
        let item_kind = c"MediaItem*";
        let take_kind = c"MediaItem_Take*";
        let soft = |object: *mut c_void,
                    kind: &std::ffi::CStr,
                    getter: Value,
                    name: &std::ffi::CStr,
                    fallback: f64|
         -> f64 {
            if !checked(authorized, || unsafe {
                (api.validate)(project, object, kind.as_ptr())
            })
            .unwrap_or(false)
            {
                return fallback;
            }
            match checked(authorized, || unsafe { getter(object, name.as_ptr()) }) {
                Ok(value) if value.is_finite() => value,
                _ => fallback,
            }
        };
        let iv = |name: &std::ffi::CStr, fallback: f64| {
            soft(item, item_kind, api.item_value, name, fallback)
        };
        let tv = |name: &std::ffi::CStr, fallback: f64| {
            soft(take, take_kind, api.take_value, name, fallback)
        };
        let start_sec = iv(c"D_POSITION", 0.0);
        // An empty MIDI take's D_LENGTH may be 0: keep a 1 ms minimum instead of failing.
        let duration_sec = iv(c"D_LENGTH", 0.001).max(0.001);
        let source_start_sec = tv(c"D_STARTOFFS", 0.0);
        let play_rate_signed = tv(c"D_PLAYRATE", 1.0);
        let play_rate_signed = if play_rate_signed == 0.0 || !play_rate_signed.is_finite() {
            1.0
        } else {
            play_rate_signed
        };
        Ok(HostClipGeometry {
            item_id,
            take_id,
            start_sec,
            source_start_sec,
            duration_sec,
            snap_offset_sec: iv(c"D_SNAPOFFSET", 0.0),
            playback_rate: play_rate_signed.abs(),
            play_rate_signed,
            reversed: play_rate_signed < 0.0,
            section: None,
            preserve_pitch: false,
            channel_mode: 0,
            group_id: iv(c"I_GROUPID", 0.0) as i32,
            take_pitch: tv(c"D_PITCH", 0.0),
            item_timebase: 0,
            auto_stretch: false,
            muted: iv(c"B_MUTE", 0.0) != 0.0,
            loop_source: iv(c"B_LOOPSRC", 0.0) != 0.0,
            item_gain: 1.0,
            take_gain: 1.0,
            markers: Vec::new(),
            fade_in_sec: 0.0,
            fade_out_sec: 0.0,
            fade_in_shape: 0.0,
            fade_out_shape: 0.0,
            fade_in_dir: 0.0,
            fade_out_dir: 0.0,
            fade_in_dir_new: 0.0,
            fade_out_dir_new: 0.0,
            fade_in_dir2_new: 0.0,
            fade_out_dir2_new: 0.0,
            fade_axes_v2: self.fade_axes_v2,
            auto_fade_in_sec: 0.0,
            auto_fade_out_sec: 0.0,
            auto_fade_in_sec_host: 0.0,
            auto_fade_out_sec_host: 0.0,
            // A MIDI item has no source file: the normal shape, not a read failure.
            source_file_name: None,
            // A MIDI "source length" is the take's own length.
            source_length_sec: Some(duration_sec),
        })
    }

    /// Takes in the UI manifest must come from enumerating the real parent track, never from a
    /// JS-supplied address.
    fn geometry_for_take(
        &self,
        take: *mut c_void,
        authorized: impl Fn() -> bool,
    ) -> Result<super::geometry::HostClipGeometry, String> {
        // Host calls must run on the host thread; marshal there and wait (see `host::marshal`).
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.geometry_for_take(take, authorized))?;
        }
        use super::geometry::{HostClipGeometry, HostStretchMarker};
        if std::thread::current().id() != self.thread {
            return Err("REAPER geometry queried outside its model/UI thread".into());
        }
        let api = self
            .geometry
            .as_ref()
            .ok_or("REAPER geometry API unavailable")?;
        let project = self.project(&authorized)?;
        let valid = |object, kind: &std::ffi::CStr| -> Result<(), String> {
            if checked(&authorized, || unsafe {
                (api.validate)(project, object, kind.as_ptr())
            })? {
                Ok(())
            } else {
                Err("invalid REAPER project/type ownership".into())
            }
        };
        valid(project, c"ReaProject*")?;
        let before = checked(&authorized, || unsafe { (api.change)(project) })?;
        if take.is_null() {
            return Err("REAPER direct parent take unavailable".into());
        }
        valid(take, c"MediaItem_Take*")?;
        /*
         * MIDI takes use the lenient path: the strict audio criteria (non-zero D_PLAYRATE, finite
         * geometry, SECTION/PPQ bounds) do not hold for them (no audio source, empty D_LENGTH may
         * be 0, some hosts report D_PLAYRATE 0), and one failing field would drop a whole track.
         */
        if self.midi.as_ref().is_some_and(|midi| {
            checked(&authorized, || unsafe { (midi.take_is_midi)(take) }).unwrap_or(false)
        }) {
            return self.geometry_for_midi_take(take, &authorized);
        }
        let item = checked(&authorized, || unsafe { (api.item)(take) })?;
        if item.is_null() {
            return Err("REAPER take parent item unavailable".into());
        }
        valid(item, c"MediaItem*")?;
        let guid = |object, getter: Guid| -> Result<String, String> {
            valid(project, c"ReaProject*")?;
            valid(
                object,
                if object == take {
                    c"MediaItem_Take*"
                } else {
                    c"MediaItem*"
                },
            )?;
            // A GUID string is a fixed 38 characters + NUL; only the GUID is read, no
            // arbitrary-length string / API write is exposed.
            let mut bytes = [0u8; 64];
            if !checked(&authorized, || unsafe {
                getter(object, c"GUID".as_ptr(), bytes.as_mut_ptr().cast(), false)
            })? {
                return Err("REAPER GUID unavailable".into());
            }
            if bytes[38] != 0
                || bytes[0] != b'{'
                || bytes[37] != b'}'
                || !(1..37).all(|i| {
                    if [9, 14, 19, 24].contains(&i) {
                        bytes[i] == b'-'
                    } else {
                        bytes[i].is_ascii_hexdigit()
                    }
                })
            {
                return Err("invalid REAPER GUID".into());
            }
            Ok(std::str::from_utf8(&bytes[..38])
                .map_err(|_| "invalid REAPER GUID")?
                .into())
        };
        let item_id = guid(item, api.item_guid)?;
        let take_id = guid(take, api.take_guid)?;
        let value = |object, getter: Value, name: &std::ffi::CStr| -> Result<f64, String> {
            valid(project, c"ReaProject*")?;
            valid(
                object,
                if object == take {
                    c"MediaItem_Take*"
                } else {
                    c"MediaItem*"
                },
            )?;
            let value = checked(&authorized, || unsafe { getter(object, name.as_ptr()) })?;
            if value.is_finite() {
                Ok(value)
            } else {
                Err(format!("nonfinite REAPER field {}", name.to_string_lossy()))
            }
        };
        let iv = |name| value(item, api.item_value, name);
        let tv = |name| value(take, api.take_value, name);
        let start_sec = iv(c"D_POSITION")?;
        let duration_sec = iv(c"D_LENGTH")?;
        let snap_offset_sec = iv(c"D_SNAPOFFSET")?;
        let source_start_sec = tv(c"D_STARTOFFS")?;
        let mut item_gain = iv(c"D_VOL")?;
        let take_gain = tv(c"D_VOL")?;
        // Whether a negative item volume can express polarity is not yet confirmed on a real host;
        // until then a negative value must not drop the item from the manifest. Degrade to mute
        // with a diagnostic.
        if item_gain < 0. {
            crate::log_line(&format!(
                "[host] negative item D_VOL ({item_gain}) treated as silence; item {}",
                item_id
            ));
            item_gain = 0.0;
        }
        let play_rate_signed = tv(c"D_PLAYRATE")?;
        if duration_sec <= 0. {
            return Err("invalid REAPER length".into());
        }
        // Keep the sign: a negative rate is one of two host sources of reverse (the other is the
        // SECTION `MODE` reverse bit / the `PCM_Source_GetSectionInfo` direction bit); dropping it
        // rendered such takes forward silently. The magnitude is kept separately (`playback_rate`)
        // for direction-independent consumers. Reject 0 and non-finite values (rejecting `<= 0`
        // would drop the whole item from the manifest).
        if play_rate_signed == 0. || !play_rate_signed.is_finite() {
            return Err("invalid REAPER playback rate".into());
        }
        let playback_rate = play_rate_signed.abs();
        let integer = |v: f64| -> Result<i32, String> {
            if v.fract() == 0. && v >= i32::MIN as f64 && v <= i32::MAX as f64 {
                Ok(v as i32)
            } else {
                Err("invalid REAPER integer field".into())
            }
        };
        let boolean = |v: f64| -> Result<bool, String> {
            match v {
                0. => Ok(false),
                1. => Ok(true),
                _ => Err("invalid REAPER boolean field".into()),
            }
        };
        let preserve_pitch = boolean(tv(c"B_PPITCH")?)?;
        let channel_mode = integer(tv(c"I_CHANMODE")?)?;
        let group_id = integer(iv(c"I_GROUPID")?)?;
        let take_pitch = tv(c"D_PITCH")?;
        let item_timebase = integer(iv(c"C_BEATATTACHMODE")?)?;
        let auto_stretch = boolean(iv(c"C_AUTOSTRETCH")?)?;
        let muted = boolean(iv(c"B_MUTE")?)?;
        // A looped source is an item property (same origin as the RPP `LOOP` line), not a take
        // property: read it with `iv` (item value), not `tv` (take value).
        let loop_source = boolean(iv(c"B_LOOPSRC")?)?;
        // Source file path: `None` when unreadable (no fallback identity); do not guess.
        let source_file_name = self.take_source_file_name(take, &authorized);
        // Total source length: the manifest layer's own reading, independent of ARA claims.
        let source_length_sec = self.take_source_length(take, &authorized);
        // Direction and section bounds come from one `PCM_Source_GetSectionInfo` call. Direction is
        // the union of the host direction bit and a negative rate, aligned with the stand-alone
        // app's `play_rate < 0 || section_mode > 0` (see `HostClipGeometry::play_rate_signed`).
        let direction = self.take_direction_facts(take, &authorized);
        let reversed = play_rate_signed < 0.0 || direction.as_ref().is_some_and(|f| f.reversed);
        let section = direction.and_then(|facts| facts.section);
        let length = |name| -> Result<f64, String> {
            let v = iv(name)?;
            if v < 0. {
                Err("invalid REAPER fade length".into())
            } else {
                Ok(v)
            }
        };
        let fade_in_sec = length(c"D_FADEINLEN")?;
        let fade_out_sec = length(c"D_FADEOUTLEN")?;
        // The host pair is a mirror, not user intent: see `HostClipGeometry::auto_fade_in_sec`.
        let auto_fade_in_sec_host = length(c"D_FADEINLEN_AUTO")?;
        let auto_fade_out_sec_host = length(c"D_FADEOUTLEN_AUTO")?;
        let (auto_fade_in_sec, auto_fade_out_sec) =
            self.model_auto_fades(&item_id, auto_fade_in_sec_host, auto_fade_out_sec_host);
        let fade_in_shape = iv(c"C_FADEINSHAPE")?;
        let fade_out_shape = iv(c"C_FADEOUTSHAPE")?;
        let fade_in_dir = iv(c"D_FADEINDIR")?;
        let fade_out_dir = iv(c"D_FADEOUTDIR")?;
        let fade_in_dir_new = iv(c"D_FADEINDIR_NEW")?;
        let fade_out_dir_new = iv(c"D_FADEOUTDIR_NEW")?;
        let fade_in_dir2_new = iv(c"D_FADEINDIR2_NEW")?;
        let fade_out_dir2_new = iv(c"D_FADEOUTDIR2_NEW")?;
        let take_valid = || -> Result<(), String> {
            valid(project, c"ReaProject*")?;
            valid(take, c"MediaItem_Take*")
        };
        take_valid()?;
        let count = checked(&authorized, || unsafe { (api.count)(take) })?;
        if !(0..=MAX_MARKERS).contains(&count) {
            return Err("REAPER marker count exceeds metadata budget".into());
        }
        let mut markers = Vec::with_capacity(count as usize);
        for index in 0..count {
            take_valid()?;
            let mut pos = f64::NAN;
            let mut src = f64::NAN;
            let actual = checked(&authorized, || unsafe {
                (api.marker)(take, index, &mut pos, &mut src)
            })?;
            if actual != index || !pos.is_finite() || !src.is_finite() {
                return Err("invalid REAPER stretch marker".into());
            }
            take_valid()?;
            let slope = checked(&authorized, || unsafe { (api.slope)(take, index) })?;
            if !slope.is_finite() {
                return Err("invalid REAPER stretch marker slope".into());
            }
            markers.push(HostStretchMarker {
                item_position_raw: pos,
                source_position_raw: src,
                slope_raw: slope,
            });
        }
        valid(project, c"ReaProject*")?;
        valid(take, c"MediaItem_Take*")?;
        valid(item, c"MediaItem*")?;
        let after = checked(&authorized, || unsafe { (api.change)(project) })?;
        if before != after {
            return Err("REAPER project changed during geometry snapshot".into());
        }
        Ok(HostClipGeometry {
            item_id,
            take_id,
            start_sec,
            source_start_sec,
            duration_sec,
            snap_offset_sec,
            playback_rate,
            play_rate_signed,
            reversed,
            section,
            preserve_pitch,
            channel_mode,
            group_id,
            take_pitch,
            item_timebase,
            auto_stretch,
            muted,
            loop_source,
            item_gain,
            take_gain,
            markers,
            fade_in_sec,
            fade_out_sec,
            fade_in_shape,
            fade_out_shape,
            fade_in_dir,
            fade_out_dir,
            fade_in_dir_new,
            fade_out_dir_new,
            fade_in_dir2_new,
            fade_out_dir2_new,
            fade_axes_v2: self.fade_axes_v2,
            auto_fade_in_sec,
            auto_fade_out_sec,
            auto_fade_in_sec_host,
            auto_fade_out_sec_host,
            source_file_name,
            source_length_sec,
        })
    }
}
/// Metadata has its own bound; it does not widen the PCM budget nor drop legal markers outside
/// the item window.
const MAX_MARKERS: i32 = 16_384;

/// Host version boundary of the fade-axis generation change. Per the official header
/// `sdk/reaper_plugin_functions.h` (value-key notes of `GetMediaItemInfo_Value`) the two axis
/// sets are complementary ranges:
/// ```text
/// D_FADEINDIR      : ... (v7.80 and earlier)
/// D_FADEINDIR_NEW  : ... (v7.81 and later)
/// D_FADEINDIR2_NEW : ... (v7.81 and later)
/// C_FADEINSHAPE    : ... (v7.80 and earlier, FADEINDIR_NEW/FADEINDIR2_NEW
///                            determine shape in v7.81 and later)
/// ```
/// `(7, 81)` is the officially documented boundary; the pin is in `REAPER-SDK-NOTICE.md`.
const NEW_FADE_AXES_SINCE: (u32, u32) = (7, 81);

/// Compares the integer components of the official version (7.100 must not be misread as 7.10).
/// By version rather than by value: `GetMediaItemInfo_Value` returns `0.0` for unknown keys and a
/// linear fade (curvature=0, S=0) is also `0.0`, so the version is the only discriminator;
/// unreadable gives `None` (read-only, no guessing).
fn new_fade_axes(version: &str) -> Option<bool> {
    let numeric = version.split('/').next()?;
    let (major, minor) = numeric.split_once('.')?;
    let major = major.parse::<u32>().ok()?;
    let minor = minor
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse::<u32>()
        .ok()?;
    Some((major, minor) >= NEW_FADE_AXES_SINCE)
}

#[path = "tests.rs"]
#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(not(test), allow(dead_code))]
mod geometry_tests;
#[cfg(any(test, feature = "test-support"))]
pub use geometry_tests::Fixture as MockHost;

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
