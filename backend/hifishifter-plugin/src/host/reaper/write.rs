//! Main-thread write entry points checked against the official REAPER API; GUIDs come from real
//! direct take bindings, the active project is never guessed.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/write.md
use super::{checked, Guid, HostVtbl, NativeHost};
use crate::host::geometry::HostClipGeometry;
use hifishifter_plugin_core::sync::MutexExt;
use std::ffi::{c_char, c_void, CStr};
use std::sync::Arc;

/// The **verbatim** error when the host refuses to rebuild an item (`SetItemStateChunk` returns
/// false): a host policy for items with an online ARA FX (see [`super::take_env`]), not a bad
/// write. Callers use it to decide whether falling back to host actions is allowed.
pub(crate) const ITEM_STATE_REFUSED: &str = "REAPER rejected the item state";

pub(super) type SetValue = unsafe extern "C" fn(*mut c_void, *const c_char, f64) -> bool;
pub(super) type SetString =
    unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_char, bool) -> bool;
pub(super) type Track = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
pub(super) type Split = unsafe extern "C" fn(*mut c_void, f64) -> *mut c_void;
pub(super) struct SplitApi {
    pub split: Split,
    pub active_take: Track,
}
pub(super) type Move = unsafe extern "C" fn(*mut c_void, *mut c_void) -> bool;
pub(super) type Begin = unsafe extern "C" fn(*mut c_void);
pub(super) type End = unsafe extern "C" fn(*mut c_void, *const c_char, i32);
pub(super) type Update = unsafe extern "C" fn(*mut c_void);
pub(super) type Arrange = unsafe extern "C" fn();
pub(super) type UndoAction = unsafe extern "C" fn(*mut c_void) -> i32;
pub(super) type UndoLabel = unsafe extern "C" fn(*mut c_void) -> *const c_char;
pub(super) type UndoEntry = unsafe extern "C" fn(*mut c_void, i32) -> *const c_char;
pub(super) struct HistoryApi {
    pub undo: UndoAction,
    pub redo: UndoAction,
    pub can_undo: UndoLabel,
    pub can_redo: UndoLabel,
    /// `Undo_GetCurEntry`: current undo entry index (gets **smaller** on undo).
    pub current: UndoAction,
    pub count: UndoAction,
    pub entry: UndoEntry,
}

/// One host undo reading: index + stack depth + the anchor of the current project state. The
/// index is only a seat (reused after undo); the anchor token is the real entry identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UndoReading {
    pub entry: i32,
    pub num_entries: i32,
    /// Anchor token of the current project state; `None` = unreadable (old project / write failed).
    pub anchor: Option<u64>,
}

pub(crate) fn anchor_label(anchor: Option<u64>) -> String {
    match anchor {
        Some(token) => format!("hfs2:{token:016x}"),
        None => "none".to_owned(),
    }
}

pub(super) struct WriteApi {
    pub set_item: SetValue,
    pub set_take: SetValue,
    pub set_take_string: SetString,
    pub item_track: Track,
    pub move_item: Move,
    pub begin: Begin,
    pub end: End,
    pub update: Update,
    pub arrange: Arrange,
}

/// Addresses are used only on the owning UI thread; holding the host interface does not imply
/// item/take lifetime, so every write verifies first.
#[derive(Clone)]
pub(crate) struct HostClipTarget {
    host: Arc<NativeHost>,
    project: usize,
    item: usize,
    take: usize,
    track: usize,
    pub geometry: HostClipGeometry,
}
/// Built only by the verified parent-track enumerator; the take/item GUID and project ownership
/// are checked again.
pub(super) fn inventory_target(
    host: Arc<NativeHost>,
    project: usize,
    track: usize,
    item: usize,
    take: usize,
    geometry: HostClipGeometry,
    authorized: &impl Fn() -> bool,
) -> Result<HostClipTarget, String> {
    let target = HostClipTarget {
        host,
        project,
        track,
        item,
        take,
        geometry,
    };
    target.verify(authorized)?;
    Ok(target)
}
/// `Undo_EndBlock2` label: `HiFiShifter` or `HiFiShifter: <gesture name>`. Sanitised (ASCII
/// alphanumerics and a few separators, at most 40 characters) because it enters the host's own
/// undo stack.
fn undo_label(label: Option<&str>) -> std::ffi::CString {
    const MAX_CHARS: usize = 40;
    let cleaned: String = label
        .unwrap_or_default()
        .chars()
        .filter(|value| value.is_ascii_alphanumeric() || matches!(value, ' ' | '_' | '-'))
        .take(MAX_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    let text = if trimmed.is_empty() {
        "HiFiShifter".to_owned()
    } else {
        format!("HiFiShifter: {trimmed}")
    };
    std::ffi::CString::new(text)
        .unwrap_or_else(|_| std::ffi::CString::new("HiFiShifter").expect("static label"))
}

/// What one take pitch write **actually touched**. The three write paths differ in host cost by
/// an order of magnitude, and callers must call `UpdateItem` only when the item structure
/// changed (see design notes).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TakePitchWriteOutcome {
    /// Whether the item structure changed (chunk rewrite / new envelope / `D_PITCH` write).
    pub changed_item: bool,
    pub created_envelope: bool,
    pub points_written: usize,
}

impl HostClipTarget {
    /// Overwrite the MIDI data of this target's bound take. The caller owns the undo block and
    /// the inventory refresh.
    pub(crate) fn write_midi_take(
        &self,
        data: &hifishifter_kernel::midi_take::MidiTakeData,
        authorized: &impl Fn() -> bool,
    ) -> Result<(), String> {
        self.verify(authorized)?;
        let outcome = self.host.write_midi_take(
            self.take as *mut c_void,
            &self.geometry,
            data,
            authorized,
        )?;
        if outcome.used_empty_fallback {
            log::debug!("[midi] empty take kept alive with the all-notes-off fallback");
        }
        /*
         * 【item 长度跟随内容，但只增不减】take 的 `length_sec` 是**源域**内容长度，
         * item 的 `D_LENGTH` 是**工程域**播放长度，两者相差一个播放速率。把音符画到
         * 片段之外时，若不写 item 长度，超出部分在宿主里不会发声 —— 用户会以为
         * "画上去丢了"。写长度与写事件在同一个 undo block 内，一次撤销一起回退。
         *
         * 【为什么必须封顶在现有长度】长度是**放置**语义，不是**内容**语义：一次
         * 音符编辑不该改变片段在时间轴上的宽度。旧实现无条件写 `length_sec / rate`，
         * 于是删光音符（内容长度退化成 0）会把 item 压到 1 毫秒 —— 用户看到的是
         * "片段被删掉了"。空内容（0 个音符、0 条控制器）在这里**不写** `D_LENGTH`。
         */
        match item_length_for_content(
            self.geometry.duration_sec,
            data.length_sec,
            self.geometry.playback_rate.abs(),
        ) {
            Some(item_length) => self.set_item(c"D_LENGTH", item_length, authorized),
            None => Ok(()),
        }
    }

    /// Read the MIDI snapshot of this target's bound take (CAS check before write-back):
    /// `Ok(None)` = not MIDI, `Ok(Some)` = read (maybe empty), `Err` = MIDI but unreadable (see
    /// `NativeHost::read_midi_take`).
    pub(crate) fn read_midi_take(
        &self,
        authorized: &impl Fn() -> bool,
    ) -> Result<Option<std::sync::Arc<super::midi::MidiTakeSnapshot>>, String> {
        self.verify(authorized)?;
        self.host
            .read_midi_take(self.take as *mut c_void, &self.geometry, authorized)
    }

    /// Record the auto crossfade the plugin wrote for this item (see
    /// `NativeHost::model_auto_fades`); on the target so `host_edit` need not reach into
    /// `NativeHost`.
    pub(super) fn remember_auto_fades(&self, auto_in: f64, auto_out: f64) {
        self.host
            .remember_auto_fades(&self.geometry.item_id, auto_in, auto_out);
    }
    /// Verify project/item/take/GUID before deleting; after deleting, never call UpdateItem on the
    /// now-invalid object.
    pub(crate) fn delete_item(&self, authorized: &impl Fn() -> bool) -> Result<(), String> {
        if std::thread::current().id() != self.host.thread {
            return self.host.on_host(|| self.delete_item(authorized))?;
        }
        self.verify(authorized)?;
        let _call = crate::host::HostCallGuard::enter("item.delete");
        let api = self
            .host
            .media
            .as_ref()
            .ok_or("host item deletion API unavailable")?;
        if !checked(authorized, || unsafe {
            (api.delete_item)(self.track as *mut c_void, self.item as *mut c_void)
        })? {
            return Err("REAPER rejected item deletion".into());
        }
        let write = self.api()?.1;
        checked(authorized, || unsafe { (write.arrange)() })
    }
    /// Copy captures the real item state; a host change or lapsed object lease rejects it, and no
    /// pointer is kept as a clipboard.
    pub(crate) fn capture_item_state(
        &self,
        authorized: &impl Fn() -> bool,
    ) -> Result<String, String> {
        if std::thread::current().id() != self.host.thread {
            return self.host.on_host(|| self.capture_item_state(authorized))?;
        }
        self.verify(authorized)?;
        let api = self
            .host
            .item_state
            .as_ref()
            .ok_or("host item state API unavailable")?;
        let version = self.host.geometry_revision(authorized)?;
        self.verify(authorized)?;
        let text =
            read_complete_item_state(api, self.item as *mut c_void, 16 * 1024, false, authorized)?;
        self.verify(authorized)?;
        if self.host.geometry_revision(authorized)? != version {
            return Err("host item changed during clipboard capture".into());
        }
        Ok(text)
    }

    /// A frozen UI object does not keep the item alive: verify by GUID before writing and re-read
    /// the current geometry.
    pub(crate) fn current(&self, authorized: &impl Fn() -> bool) -> Result<Self, String> {
        if std::thread::current().id() != self.host.thread {
            return self.host.on_host(|| self.current(authorized))?;
        }
        self.verify(authorized)?;
        let mut result = self.clone();
        result.geometry = self
            .host
            .geometry_for_take(self.take as *mut c_void, authorized)?;
        Ok(result)
    }
}

/// Result after a host undo block closed: the `Undo_GetCurEntry` reading (or "no undo API").
/// Shared because the block may close on another thread; the reading is taken at the moment of
/// closing so booking never mistakes a later Ctrl+Z for this block's entry.
pub(crate) struct UndoBlockClose {
    state: std::sync::Mutex<UndoBlockCloseReading>,
}

enum UndoBlockCloseReading {
    Pending,
    /// Block closed; the inner value is the cursor read after closing (`None` = host has no undo
    /// API / not on the host thread).
    Closed(Option<UndoReading>),
}

impl UndoBlockClose {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: std::sync::Mutex::new(UndoBlockCloseReading::Pending),
        })
    }

    pub(crate) fn closed(cursor: Option<UndoReading>) -> Arc<Self> {
        Arc::new(Self {
            state: std::sync::Mutex::new(UndoBlockCloseReading::Closed(cursor)),
        })
    }

    fn mark(&self, cursor: Option<UndoReading>) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) =
            UndoBlockCloseReading::Closed(cursor);
    }

    pub(crate) fn reading(&self) -> Option<Option<UndoReading>> {
        match *self.state.lock().unwrap_or_else(|e| e.into_inner()) {
            UndoBlockCloseReading::Pending => None,
            UndoBlockCloseReading::Closed(cursor) => Some(cursor),
        }
    }
}

/// A real host undo block; closing the view or an error also finishes it. Its destructor never
/// calls the host API on the wrong thread.
pub(crate) struct HostUndoBlock {
    host: Arc<NativeHost>,
    project: usize,
    /// Whether to write a P_EXT anchor before closing (parameter-gesture blocks: the host only
    /// recognises project state changes).
    anchor: bool,
    close: Arc<UndoBlockClose>,
    closed: bool,
    /// Label of this undo record (second argument of `Undo_EndBlock2`); it travels with the block
    /// because `Drop` may run on another thread.
    label: Option<String>,
}

impl HostUndoBlock {
    /// Name of this undo record (read after closing for the journal).
    pub(crate) fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    /// Add the anchor to an already open block (a parameter gesture starting inside the idle
    /// window of a non-parameter edit).
    pub(crate) fn mark_anchor(&mut self) {
        self.anchor = true;
    }

    pub(crate) fn close_state(&self) -> Arc<UndoBlockClose> {
        self.close.clone()
    }
}

impl Drop for HostUndoBlock {
    fn drop(&mut self) {
        // The block must close even off the host thread: `Undo_EndBlock2` is host-thread only
        // and `Drop` can run anywhere; returning silently would leave the block open (later
        // edits merged, synthesis starved). Queue it for the host thread's next tick; never
        // `on_host` in place, which can deadlock on a lock the host thread waits for.
        if self.closed {
            return;
        }
        self.closed = true;
        if std::thread::current().id() != self.host.thread {
            self.host.queue_undo_end(
                self.project,
                self.label.clone(),
                self.anchor,
                self.close.clone(),
            );
            return;
        }
        let cursor = self
            .host
            .end_project_undo(self.project, self.label.as_deref(), self.anchor);
        self.close.mark(cursor);
    }
}

/// Whether we are inside `Undo_EndBlock2` (the host calls `getState` synchronously). A
/// process-level atomic: no object reference links `NativeHost` to `ExtensionOwner::encode_state`.
static UNDO_BLOCK_CLOSING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Number of host `IComponent::getState` callbacks during a close; it separates "our branch did
/// not run" from "the host never came to fetch". Process-level atomic like
/// [`UNDO_BLOCK_CLOSING`].
pub(crate) fn note_undo_get_state() {
    UNDO_GET_STATE_CALLS.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
}

static UNDO_GET_STATE_CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn take_undo_get_state() -> u32 {
    UNDO_GET_STATE_CALLS.swap(0, std::sync::atomic::Ordering::AcqRel)
}

pub(crate) fn undo_block_is_closing() -> bool {
    UNDO_BLOCK_CLOSING.load(std::sync::atomic::Ordering::Acquire)
}

struct UndoBlockClosing;

impl UndoBlockClosing {
    fn enter() -> Self {
        UNDO_BLOCK_CLOSING.store(true, std::sync::atomic::Ordering::Release);
        Self
    }
}

impl Drop for UndoBlockClosing {
    fn drop(&mut self) {
        UNDO_BLOCK_CLOSING.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// The three entry points needed to write the host undo anchor (CountTracks / GetTrack /
/// GetSetMediaTrackInfo_String): a separate bundle so "the only entry that writes track text"
/// is type-visible.
pub(super) struct UndoAnchorApi {
    pub count: super::folder::CountTracks,
    pub get: super::folder::GetTrack,
    pub text: super::folder::TrackText,
}

const UNDO_ANCHOR_KEY: &std::ffi::CStr = c"P_EXT:HiFiShifterUndoAnchor";
/// Anchor token text prefix; old prefix-less decimal counters are ignored.
const UNDO_ANCHOR_PREFIX: &str = "hfs2:";
const UNDO_ANCHOR_TEXT_BUDGET: usize = 8192;

fn mix_anchor_bits(mut value: u64) -> u64 {
    value ^= value >> 30;
    value = value.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

/// Derive a 64-bit anchor token from (nanosecond time, pid, in-process counter). A counter
/// starting at 1 would collide with anchors saved in old projects across sessions.
fn anchor_from_entropy(time_nanos: u128, pid: u32, counter: u64) -> u64 {
    let low = time_nanos as u64;
    let high = (time_nanos >> 64) as u64;
    let seed = low
        ^ high.rotate_left(17)
        ^ ((pid as u64) << 32)
        ^ counter.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    mix_anchor_bits(seed)
}

fn next_undo_anchor() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    anchor_from_entropy(
        nanos,
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed),
    )
}

fn format_undo_anchor(token: u64) -> String {
    format!("{UNDO_ANCHOR_PREFIX}{token:016x}")
}

fn parse_undo_anchor(text: &str) -> Option<u64> {
    let hex = text.strip_prefix(UNDO_ANCHOR_PREFIX)?;
    if hex.len() != 16 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    u64::from_str_radix(hex, 16).ok()
}

impl NativeHost {
    /// Write a random `P_EXT:HiFiShifterUndoAnchor` token on the first track. REAPER only creates
    /// an undo entry on a project state change, and the token is also the identity that tells
    /// entries on the same index seat apart (see [`UndoReading`]). Returns the token, or `None`
    /// on write failure / off the host thread.
    pub(crate) fn set_undo_anchor(&self, project: *mut c_void) -> Option<u64> {
        if !self.on_host_thread() {
            return None;
        }
        let api = self.undo_anchor.as_ref()?;
        let count = unsafe { (api.count)(project) };
        if count <= 0 {
            return None;
        }
        let track = unsafe { (api.get)(project, 0) };
        if track.is_null() {
            return None;
        }
        let token = next_undo_anchor();
        let mut buffer = format_undo_anchor(token).into_bytes();
        buffer.push(0);
        let written = unsafe {
            (api.text)(
                track,
                UNDO_ANCHOR_KEY.as_ptr(),
                buffer.as_mut_ptr() as *mut c_char,
                true,
            )
        };
        written.then_some(token)
    }

    /// Read back the anchor token in the current project state, scanning track by track (the
    /// first track can change); the first value parseable as `hfs2:<16hex>` wins, the old plain
    /// decimal format is ignored.
    pub(crate) fn read_undo_anchor(
        &self,
        project: *mut c_void,
        gate: &impl Fn() -> bool,
    ) -> Option<u64> {
        if !self.on_host_thread() {
            return None;
        }
        let api = self.undo_anchor.as_ref()?;
        let count = unsafe { (api.count)(project) };
        if count <= 0 {
            return None;
        }
        let mut buffer = vec![0_u8; UNDO_ANCHOR_TEXT_BUDGET];
        for index in 0..count {
            let track = unsafe { (api.get)(project, index) };
            if track.is_null() {
                continue;
            }
            buffer.fill(0);
            let found = checked(gate, || unsafe {
                (api.text)(
                    track,
                    UNDO_ANCHOR_KEY.as_ptr(),
                    buffer.as_mut_ptr() as *mut c_char,
                    false,
                )
            })
            .unwrap_or(false);
            if !found {
                continue;
            }
            let end = buffer
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(buffer.len());
            if let Ok(text) = std::str::from_utf8(&buffer[..end]) {
                if let Some(token) = parse_undo_anchor(text) {
                    return Some(token);
                }
            }
        }
        None
    }

    pub(crate) fn can_edit_clips(&self) -> bool {
        self.write.is_some() && self.geometry.is_some()
    }
    pub(crate) fn can_split_clips(&self) -> bool {
        self.can_edit_clips() && self.split.is_some()
    }
    pub(crate) fn has_project_history(&self) -> bool {
        self.history.is_some() && self.can_edit_clips()
    }
    /// Whether the take **play direction** (reverse) can be written back. It needs `item_state`
    /// (chunk rewrite and the host toggle fallback both rely on that API family) but not
    /// `geometry`.
    pub(crate) fn can_reverse_clips(&self) -> bool {
        self.item_state.is_some()
    }
    /// Whether the take **pitch envelope** (PITCHENV) can be read and written. Same criterion as
    /// reverse: both paths stand or fall with `Get/SetItemStateChunk`.
    pub(crate) fn can_bridge_take_pitch(&self) -> bool {
        self.can_edit_clips() && self.item_state.is_some()
    }
    /// Parameters and geometry share the owning project's history; an undo can also open for the
    /// first import / parameter edit when there is no item.
    pub(crate) fn begin_project_undo(
        self: &Arc<Self>,
        authorized: &impl Fn() -> bool,
        label: Option<String>,
        anchor: bool,
    ) -> Result<HostUndoBlock, String> {
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.begin_project_undo(authorized, label.clone(), anchor))?;
        }
        if !self.has_project_history() {
            return Err("REAPER project history API unavailable".into());
        }
        let project = self.project(authorized)?;
        if !checked(authorized, || unsafe {
            (self.geometry.as_ref().unwrap().validate)(project, project, c"ReaProject*".as_ptr())
        })? {
            return Err("invalid undo project".into());
        }
        let block = HostUndoBlock {
            host: self.clone(),
            project: project as usize,
            label,
            anchor,
            close: UndoBlockClose::new(),
            closed: false,
        };
        checked(authorized, || unsafe {
            (self.write.as_ref().unwrap().begin)(project)
        })?;
        Ok(block)
    }
    /// Queue an undo block that must end on the host thread (a queue, not a blocking post: see
    /// [`HostUndoBlock::drop`]); drained by [`Self::drain_undo_ends`].
    pub(crate) fn queue_undo_end(
        &self,
        project: usize,
        label: Option<String>,
        anchor: bool,
        close: Arc<UndoBlockClose>,
    ) {
        let mut queued = self.undo_ends.lock_or_recover();
        // One entry per project (a block ends once); keep the first non-empty label, which is
        // the block's real one.
        if let Some(entry) = queued.iter_mut().find(|(known, _, _, _)| *known == project) {
            if entry.1.is_none() {
                entry.1 = label;
            }
            entry.2 = entry.2 || anchor;
            return;
        }
        queued.push((project, label, anchor, close));
    }

    /// Drain the pending undo blocks on the host thread. **Does nothing off the host thread**
    /// (left for the next call).
    pub(crate) fn drain_undo_ends(&self) {
        if !self.on_host_thread() {
            return;
        }
        let queued = std::mem::take(&mut *self.undo_ends.lock_or_recover());
        if queued.is_empty() {
            return;
        }
        // Dirty-marking before closing lives in `end_project_undo`, the only call site of
        // `(write.end)`; both the queue and in-place paths pass through it.
        for (project, label, anchor, close) in queued {
            let cursor = self.end_project_undo(project, label.as_deref(), anchor);
            close.mark(cursor);
        }
    }

    /// End an opened host undo block (**host thread only**). A method so that
    /// [`HostUndoBlock::drop`] can close the block from another thread by posting this call.
    pub(crate) fn end_project_undo(
        &self,
        project: usize,
        label: Option<&str>,
        anchor: bool,
    ) -> Option<UndoReading> {
        let Some(api) = &self.geometry else {
            return None;
        };
        let Some(write) = &self.write else {
            return None;
        };
        let project = project as *mut c_void;
        if !unsafe { (api.validate)(project, project, c"ReaProject*".as_ptr()) } {
            return None;
        }
        // The label is a brand name, not copy: the backend holds no UI copy (see `model.rs`) and
        // the host shows it in its own UI. `HiFiShifter: <gesture name>` lets the host history
        // answer "what was this step"; only ASCII alphanumerics and spaces are kept from the
        // gesture name.
        let name = undo_label(label);
        // Read the cursor once before the block: it answers whether the host fetched our state
        // (`get_state > 0`), whether it added an entry (`before != after`), or created none (the
        // plugin must keep the curves). This reading must exist before any behaviour change (see
        // the A/B branches of `ParamHistory`).
        let cursor_before = self.undo_reading_gated(&|| true, true);
        // Clear the counter before closing so all `getState` callbacks fall in this one close.
        let _ = take_undo_get_state();
        let cursor_after = {
            let _closing = UndoBlockClosing::enter();
            // `setDirty` is no longer flushed here: the host does not fetch state at
            // `Undo_EndBlock2` (the project dirty mark is declared after publishing by
            // `DocumentSession::note_project_dirty()`, independent of closing).
            //
            // Anchor: an empty block creates no entry in REAPER 7.85, so a private P_EXT string
            // on the first track is the minimal reversible state change. It stores one
            // monotonic counter and **carries no curve data**.
            if anchor && self.set_undo_anchor(project).is_none() {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "undo.anchor.failed",
                    format_args!(
                        "[undo] anchor failed: could not write P_EXT:HiFiShifterUndoAnchor (label={:?})",
                        label.unwrap_or_default()
                    ),
                );
            }
            // `closing` must cover this whole stretch: `Undo_EndBlock2` calls `getState`
            // synchronously and the payload must be the document-level snapshot (see
            // `ExtensionOwner::encode_state`).
            unsafe { (write.end)(project, name.as_ptr(), -1) };
            let get_state = take_undo_get_state();
            let cursor_after = self.undo_reading_gated(&|| true, true);
            log::info!(
                "[undo] host entry {:?} -> {:?} anchor={} num={} label={:?} get_state={get_state}",
                cursor_before.map(|reading| reading.entry),
                cursor_after.map(|reading| reading.entry),
                anchor_label(cursor_after.and_then(|reading| reading.anchor)),
                cursor_after.map_or(-1, |reading| reading.num_entries),
                label.unwrap_or_default()
            );
            cursor_after
        };
        // After `Undo_EndBlock2` the new entry is the current one: record its wall-clock time
        // (a display cache; unreadable is fine). The reading above is reused to save one
        // `Undo_GetCurEntry`.
        if let Some(reading) = cursor_after {
            if reading.entry >= 0 {
                self.note_undo_entry_time(reading.entry);
            }
        }
        cursor_after
    }
    /// Read the host undo cursor once and answer "did it just move **back**": the only provable
    /// way to tell a host undo replay from a repeated delivery of the same payload.
    ///
    /// Returns `None` when the host has no undo API or we are off the host thread (the caller
    /// falls back to comparing with the live state); `Some(true)` = moved back. The first
    /// observation always counts as "did not move back". The `anchor` tells whether an entry is
    /// still the original one (new entries reuse old indexes). Host thread only; this path
    /// never posts and waits (250 ms budget).
    pub(crate) fn undo_cursor(&self, authorized: &impl Fn() -> bool) -> Option<UndoReading> {
        self.undo_reading_gated(authorized, false)
    }

    /// Read one host undo reading; `fresh = true` skips the cache and re-reads the anchor.
    ///
    /// The gate is a parameter: the diagnostic around closing a block passes `&|| true`, so a
    /// reading is never lost to our own reentry revoking authorisation. Cached while `entry`
    /// and `num_entries` are unchanged (53 instances read once per heartbeat); the close path
    /// uses `fresh`.
    fn undo_reading_gated(&self, gate: &impl Fn() -> bool, fresh: bool) -> Option<UndoReading> {
        if !self.on_host_thread() {
            return None;
        }
        let history = self.history.as_ref()?;
        let project = self.project(gate).ok()?;
        let entry = checked(gate, || unsafe { (history.current)(project) }).ok()?;
        let num_entries = checked(gate, || unsafe { (history.count)(project) }).ok()?;
        if !fresh {
            if let Some(cached) = *self.undo_reading_cache.lock_or_recover() {
                if cached.entry == entry && cached.num_entries == num_entries {
                    return Some(cached);
                }
            }
        }
        let anchor = self.read_undo_anchor(project, gate);
        let reading = UndoReading {
            entry,
            num_entries,
            anchor,
        };
        *self.undo_reading_cache.lock_or_recover() = Some(reading);
        Some(reading)
    }

    pub(crate) fn undo_cursor_moved_back(&self, authorized: &impl Fn() -> bool) -> Option<bool> {
        if !self.on_host_thread() {
            return None;
        }
        let reading = self.undo_cursor(authorized)?;
        let mut cursor = self.undo_cursor.lock_or_recover();
        let moved_back = cursor.is_some_and(|previous| reading.entry < previous.entry);
        *cursor = Some(reading);
        Some(moved_back)
    }
    /// Record the wall-clock time (Unix milliseconds) of an undo entry created by this plugin.
    /// Records above `index` are dropped first: the host stack truncates at the rewind point and
    /// new entries replace old ones. Bounded by the 10000 host entry cap (see
    /// [`Self::project_history`]) and dropped with the document on `close`.
    pub(crate) fn note_undo_entry_time(&self, index: i32) {
        let mut times = self.undo_entry_times.lock_or_recover();
        times.retain(|known, _| *known < index);
        times.insert(index, hifishifter_kernel::state::now_unix_ms());
    }
    pub(crate) fn project_history(
        &self,
        authorized: &impl Fn() -> bool,
    ) -> Result<serde_json::Value, String> {
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.project_history(authorized))?;
        }
        let token = self.history_token(authorized)?;
        let project = self.project(authorized)?;
        let history = self.history.as_ref().ok_or("REAPER history unavailable")?;
        let read = |pointer: *const c_char| -> Result<Option<String>, String> {
            if pointer.is_null() {
                return Ok(None);
            }
            let value = unsafe { CStr::from_ptr(pointer) }
                .to_str()
                .map_err(|_| "host undo label is not UTF-8")?;
            if value.len() > 8192 {
                return Err("host undo label budget exceeded".into());
            }
            Ok(Some(value.to_owned()))
        };
        let position = checked(authorized, || unsafe { (history.current)(project) })?;
        let count = checked(authorized, || unsafe { (history.count)(project) })?;
        if !(0..=10000).contains(&count) {
            return Err("host undo entry budget exceeded".into());
        }
        let mut records = Vec::new();
        // The host may return an empty string past the end, so null cannot end the enumeration.
        for index in 0..count {
            let pointer = checked(authorized, || unsafe { (history.entry)(project, index) })?;
            let label = read(pointer)?.ok_or("host undo changed while reading")?;
            // REAPER gives no time; only entries **created by this plugin** have one (see
            // `HostUndoBlock::drop`). Unknown is always `null`, never 0 (it would show 1970).
            let at = self
                .undo_entry_times
                .lock_or_recover()
                .get(&index)
                .copied()
                .map(serde_json::Value::from)
                .unwrap_or(serde_json::Value::Null);
            records.push(serde_json::json!({"label":label,"atMs":at}));
        }
        let position = if position < 0 && records.is_empty() {
            0
        } else {
            usize::try_from(position).map_err(|_| "invalid host undo index")?
        };
        if !records.is_empty() && position >= records.len() {
            return Err("host undo changed while reading".into());
        }
        if token != self.history_token(authorized)? {
            return Err("host undo changed while reading".into());
        }
        Ok(
            serde_json::json!({"ok":true,"backend":"host","position":position,"undoDepth":position,
            "redoDepth":records.len().saturating_sub(position+1),"records":records}),
        )
    }
    pub(crate) fn history_token(
        &self,
        authorized: &impl Fn() -> bool,
    ) -> Result<(i32, i32), String> {
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.history_token(authorized))?;
        }
        let change = self.geometry_revision(authorized)?;
        let project = self.project(authorized)?;
        let history = self.history.as_ref().ok_or("REAPER history unavailable")?;
        Ok((
            change,
            checked(authorized, || unsafe { (history.current)(project) })?,
        ))
    }
    pub(crate) fn history_jump(
        &self,
        redo: bool,
        authorized: &impl Fn() -> bool,
    ) -> Result<bool, String> {
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.history_jump(redo, authorized))?;
        }
        self.history_token(authorized)?;
        let project = self.project(authorized)?;
        let history = self.history.as_ref().ok_or("REAPER history unavailable")?;
        let can = checked(authorized, || unsafe {
            if redo {
                (history.can_redo)(project)
            } else {
                (history.can_undo)(project)
            }
        })?;
        if can.is_null() {
            return Ok(false);
        }
        // Wrap undo/redo in the reentrancy guard: the host rolls back ARA region changes and
        // `beginEditing`/`endEditing` synchronously in this call, which would otherwise wait on
        // a prepare worker that needs the host thread.
        let _call = crate::host::HostCallGuard::enter("history.jump");
        let done = checked(authorized, || unsafe {
            if redo {
                (history.redo)(project)
            } else {
                (history.undo)(project)
            }
        })?;
        if done != 0 {
            // Host undo/redo restored the item's D_FADE*LEN_AUTO from its own record, so this
            // session's cache of "what the plugin wrote" is no longer authoritative (see
            // forget_auto_fade_intents).
            self.forget_auto_fade_intents();
        }
        Ok(done != 0)
    }
    pub(crate) fn history_jump_to(
        &self,
        target: i32,
        authorized: &impl Fn() -> bool,
    ) -> Result<(), String> {
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.history_jump_to(target, authorized))?;
        }
        if !(0..10000).contains(&target) {
            return Err("host history position out of range".into());
        }
        let project = self.project(authorized)?;
        let history = self.history.as_ref().ok_or("REAPER history unavailable")?;
        if target >= checked(authorized, || unsafe { (history.count)(project) })? {
            return Err("host history position does not exist".into());
        }
        // Converge by the **real distance**, not a constant bound: the host only offers
        // undo/redo by one step, so every step must make the distance strictly smaller or it
        // errors out at once (a stuck host repeated ten thousand times caused the field
        // `history.jump` stalls).
        let _call = crate::host::HostCallGuard::enter("history.jump_to");
        let mut remaining = (target - self.history_token(authorized)?.1).unsigned_abs();
        let mut jumps = 0u32;
        while remaining > 0 {
            let current = self.history_token(authorized)?.1;
            if current == target {
                break;
            }
            if !self.history_jump(current < target, authorized)? {
                return Err("host history jump stopped before target".into());
            }
            jumps += 1;
            let now = self.history_token(authorized)?.1;
            let distance = (target - now).unsigned_abs();
            // No progress means stop, or the loop replays the same undo for a whole round.
            if distance >= remaining {
                return Err(format!(
                    "host history jump did not advance: {} -> {} (target {target})",
                    current, now
                ));
            }
            remaining = distance;
        }
        log::info!("[undo] host seek target={target} jumps={jumps}");
        Ok(())
    }
    pub(crate) fn clip_target(
        self: &Arc<Self>,
        authorized: impl Fn() -> bool,
    ) -> Result<HostClipTarget, String> {
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.clip_target(authorized))?;
        }
        if !self.can_edit_clips() {
            return Err("REAPER clip write API unavailable".into());
        }
        let geometry = self.geometry(&authorized)?;
        let project = self.project(&authorized)?;
        let pointer = self._interface.0 as *mut c_void;
        let table = unsafe { &**pointer.cast::<*const HostVtbl>() };
        let take = checked(&authorized, || unsafe { (table.parent)(pointer, 2) })?;
        let api = self.geometry.as_ref().unwrap();
        let item = checked(&authorized, || unsafe { (api.item)(take) })?;
        let track = checked(&authorized, || unsafe {
            (self.write.as_ref().unwrap().item_track)(item)
        })?;
        let target = HostClipTarget {
            host: self.clone(),
            project: project as usize,
            item: item as usize,
            take: take as usize,
            track: track as usize,
            geometry,
        };
        target.verify(&authorized)?;
        Ok(target)
    }
}

/// Read an item state until **one complete** chunk is obtained. "The host said the read
/// succeeded" does not mean "everything was read" (the host may fill the prefix and still
/// return true), so the only criterion is structure: whether it parses into one `<ITEM>` block
/// (see `take_chunk`). Both failures are retried with a larger buffer.
fn read_complete_item_state(
    api: &super::item_chunk::ItemStateApi,
    item: *mut c_void,
    initial_capacity: usize,
    is_undo: bool,
    authorized: &(impl Fn() -> bool + ?Sized),
) -> Result<String, String> {
    let mut capacity = initial_capacity.max(1024);
    let mut observed: Option<String> = None;
    loop {
        let mut buffer = vec![0_u8; capacity];
        let ok = checked(authorized, || unsafe {
            (api.get)(item, buffer.as_mut_ptr().cast(), capacity as i32, is_undo)
        })?;
        if ok {
            // The host writes the chunk as a NUL-terminated C string; no NUL means no boundary.
            if let Some(end) = buffer.iter().position(|byte| *byte == 0) {
                if end > 0 {
                    if let Ok(text) = std::str::from_utf8(&buffer[..end]) {
                        // Structure is the only criterion: no "spare room before the NUL means
                        // complete" heuristic, which would bet on the host never truncating.
                        if super::take_chunk::is_complete_item_state(text) {
                            return Ok(text.to_owned());
                        }
                        observed = Some(text.to_owned());
                    }
                }
            }
        }
        if capacity >= super::item_chunk::MAX_ITEM_CHUNK_BYTES {
            break;
        }
        capacity = (capacity * 2).min(super::item_chunk::MAX_ITEM_CHUNK_BYTES);
    }
    // On failure log the shape, not just a sentence: truncation, a changed host writing style and
    // a stale pointer can only be told apart by what was obtained. Rate-limited per key.
    if let Some(text) = observed {
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "ara.item-chunk",
            format_args!(
                "[ara] the host item state is unusable: {}",
                super::take_chunk::describe_shape(&text)
            ),
        );
    }
    Err("host item state is not a complete item chunk within the supported budget".into())
}

impl HostClipTarget {
    /// Split the verified item at an absolute project time in seconds; returns the two real GUIDs
    /// and geometries, never guessing the new clip identity.
    pub(crate) fn split_at(
        &self,
        position: f64,
        authorized: &impl Fn() -> bool,
    ) -> Result<(HostClipGeometry, HostClipGeometry), String> {
        if std::thread::current().id() != self.host.thread {
            return self.host.on_host(|| self.split_at(position, authorized))?;
        }
        let current = self.current(authorized)?;
        let api = self
            .host
            .split
            .as_ref()
            .ok_or("REAPER split API unavailable")?;
        if !position.is_finite()
            || position <= current.geometry.start_sec + 1e-6
            || position >= current.geometry.start_sec + current.geometry.duration_sec - 1e-6
        {
            return Err("split position must be inside the item".into());
        }
        let right = checked(authorized, || unsafe {
            (api.split)(self.item as *mut c_void, position)
        })?;
        if right.is_null() {
            return Err("REAPER rejected item split".into());
        }
        current.valid(right as usize, c"MediaItem*", authorized)?;
        let take = self.split_right_take(right, position, authorized)?;
        let right_geometry = self.host.geometry_for_take(take, authorized)?;
        let right_target = HostClipTarget {
            host: self.host.clone(),
            project: self.project,
            item: right as usize,
            take: take as usize,
            track: self.track,
            geometry: right_geometry,
        };
        right_target.verify(authorized)?;
        current.update(authorized)?;
        right_target.update(authorized)?;
        Ok((
            current.current(authorized)?.geometry,
            right_target.current(authorized)?.geometry,
        ))
    }
    /// The right half's take after a split, resolved by "same ordinal + continuous source start"
    /// (not the host's active take, which may belong to another take FX). A write happens only
    /// when both match; otherwise it is refused, since guessing a take edits someone else's audio.
    fn split_right_take(
        &self,
        right: *mut c_void,
        position: f64,
        authorized: &impl Fn() -> bool,
    ) -> Result<*mut c_void, String> {
        let left = self.current(authorized)?;
        let delta = position - left.geometry.start_sec;
        let Some(api) = self.host.take_enum() else {
            return self.single_take_after_split(right, authorized);
        };
        let count = checked(authorized, || unsafe {
            (api.count)(left.item as *mut c_void)
        })?;
        if !(0..=1024).contains(&count) {
            return Err("split item has an implausible take count".into());
        }
        let mut index = None;
        for slot in 0..count {
            let candidate = checked(authorized, || unsafe {
                (api.at)(left.item as *mut c_void, slot)
            })?;
            if candidate as usize == left.take {
                index = Some(slot);
                break;
            }
        }
        let Some(index) = index else {
            return Err("split item no longer holds the bound take".into());
        };
        let candidate = checked(authorized, || unsafe { (api.at)(right, index) })?;
        if candidate.is_null() {
            return Err("split item has no take at the bound index".into());
        }
        // Source start continuity: the right SOFFS must equal left SOFFS + displacement x playback
        // rate; the host computes it, so editing the wrong take will not match.
        let rate = if left.geometry.play_rate_signed.is_finite() {
            left.geometry.play_rate_signed
        } else {
            1.0
        };
        let expected = left.geometry.source_start_sec + delta * rate;
        let actual = self.read_take_start_offs(candidate, authorized)?;
        if (actual - expected).abs() > 1e-3 {
            return Err("split take sequence does not match the bound take".into());
        }
        Ok(candidate)
    }

    fn read_take_start_offs(
        &self,
        take: *mut c_void,
        authorized: &impl Fn() -> bool,
    ) -> Result<f64, String> {
        let geometry = self
            .host
            .geometry
            .as_ref()
            .ok_or("REAPER geometry API unavailable")?;
        let value = checked(authorized, || unsafe {
            (geometry.take_value)(take, c"D_STARTOFFS".as_ptr())
        })?;
        if !value.is_finite() {
            return Err("host take start offset is not finite".into());
        }
        Ok(value)
    }

    /// Without a multi-take enumeration interface: fall back to the previous behaviour (the
    /// active take), limiting the change to hosts that provide the interface.
    fn single_take_after_split(
        &self,
        right: *mut c_void,
        authorized: &impl Fn() -> bool,
    ) -> Result<*mut c_void, String> {
        let api = self
            .host
            .split
            .as_ref()
            .ok_or("REAPER split API unavailable")?;
        let take = checked(authorized, || unsafe { (api.active_take)(right) })?;
        if take.is_null() {
            return Err("split item has no active take; host Undo remains available".into());
        }
        Ok(take)
    }

    /// All objects of one batch must come from the same project, never inferred from the
    /// "current active project" or equal track names.
    pub(crate) fn same_project(&self, other: &Self) -> bool {
        self.project == other.project
    }
    /// Whether this target's host can write back the take direction (a host-level capability,
    /// hence delegated to the host).
    pub(crate) fn can_reverse_clips(&self) -> bool {
        self.host.can_reverse_clips()
    }
    pub(crate) fn same_item(&self, other: &Self) -> bool {
        self.project == other.project && self.item == other.item
    }
    pub(crate) fn import_target(
        &self,
        authorized: &impl Fn() -> bool,
    ) -> Result<super::HostTrackTarget, String> {
        if std::thread::current().id() != self.host.thread {
            return self.host.on_host(|| self.import_target(authorized))?;
        }
        self.verify(authorized)?;
        self.host.track_target(self.project, self.track, authorized)
    }
    /// The write capability bundle. Returns `Result`, never `unwrap`: `geometry` and `write` are
    /// two independent `Option`s and a panic here would take the whole DAW session with it.
    fn api(&self) -> Result<(&super::GeometryApi, &WriteApi), String> {
        Ok((
            self.host
                .geometry
                .as_ref()
                .ok_or("REAPER geometry API unavailable")?,
            self.host
                .write
                .as_ref()
                .ok_or("REAPER write API unavailable")?,
        ))
    }
    fn valid(
        &self,
        pointer: usize,
        kind: &CStr,
        authorized: &impl Fn() -> bool,
    ) -> Result<(), String> {
        if pointer == 0 {
            return Err("missing host edit object".into());
        }
        let api = self.api()?;
        if !checked(authorized, || unsafe {
            (api.0.validate)(
                self.project as *mut c_void,
                pointer as *mut c_void,
                kind.as_ptr(),
            )
        })? {
            return Err("host edit object no longer belongs to project".into());
        }
        Ok(())
    }
    fn guid(
        &self,
        pointer: usize,
        getter: Guid,
        expected: &str,
        authorized: &impl Fn() -> bool,
    ) -> Result<(), String> {
        if expected.len() != 38 {
            return Err("invalid captured host GUID".into());
        }
        let mut bytes = [0_u8; 64];
        if !checked(authorized, || unsafe {
            getter(
                pointer as *mut c_void,
                c"GUID".as_ptr(),
                bytes.as_mut_ptr().cast(),
                false,
            )
        })? || bytes[..expected.len()] != *expected.as_bytes()
            || bytes[expected.len()] != 0
        {
            return Err("host item/take identity changed before write".into());
        }
        Ok(())
    }
    /// A reused address must never write to a new object. An ARA model generation advance caused
    /// by our own setter does not mean the lease lapsed.
    pub(crate) fn verify(&self, authorized: &impl Fn() -> bool) -> Result<(), String> {
        if std::thread::current().id() != self.host.thread {
            return self.host.on_host(|| self.verify(authorized))?;
        }
        if std::thread::current().id() != self.host.thread {
            return Err("host edit off UI thread".into());
        }
        self.valid(self.project, c"ReaProject*", authorized)?;
        self.valid(self.item, c"MediaItem*", authorized)?;
        self.valid(self.take, c"MediaItem_Take*", authorized)?;
        let api = self.api()?.0;
        if checked(authorized, || unsafe {
            (api.item)(self.take as *mut c_void)
        })? as usize
            != self.item
        {
            return Err("host take parent changed".into());
        }
        self.guid(self.item, api.item_guid, &self.geometry.item_id, authorized)?;
        self.guid(self.take, api.take_guid, &self.geometry.take_id, authorized)
    }
    /// Called before a batch starts; rejects cross-project / invalid objects and never calls the
    /// undo API inside the document lock.
    pub(crate) fn begin_undo(
        &self,
        authorized: &impl Fn() -> bool,
    ) -> Result<HostUndoBlock, String> {
        if std::thread::current().id() != self.host.thread {
            return self.host.on_host(|| self.begin_undo(authorized))?;
        }
        self.verify(authorized)?;
        let block = HostUndoBlock {
            host: self.host.clone(),
            project: self.project,
            label: None,
            anchor: false,
            close: UndoBlockClose::new(),
            closed: false,
        };
        let api = self.api()?;
        checked(authorized, || unsafe {
            (api.1.begin)(self.project as *mut c_void)
        })?;
        Ok(block)
    }
    /// Only whitelisted numeric fields are writable; after a reentry revokes the lease the
    /// remaining setters stop.
    pub(crate) fn set_item(
        &self,
        name: &CStr,
        value: f64,
        authorized: &impl Fn() -> bool,
    ) -> Result<(), String> {
        if std::thread::current().id() != self.host.thread {
            return self
                .host
                .on_host(|| self.set_item(name, value, authorized))?;
        }
        self.verify(authorized)?;
        if !matches!(
            name.to_bytes(),
            b"D_POSITION"
                | b"D_LENGTH"
                | b"D_VOL"
                | b"B_MUTE"
                | b"B_LOOPSRC"
                | b"I_GROUPID"
                | b"D_SNAPOFFSET"
                | b"D_FADEINLEN"
                | b"D_FADEOUTLEN"
                | b"D_FADEINLEN_AUTO"
                | b"D_FADEOUTLEN_AUTO"
                | b"C_FADEINSHAPE"
                | b"C_FADEOUTSHAPE"
                | b"D_FADEINDIR"
                | b"D_FADEOUTDIR"
                | b"D_FADEINDIR_NEW"
                | b"D_FADEOUTDIR_NEW"
                | b"D_FADEINDIR2_NEW"
                | b"D_FADEOUTDIR2_NEW"
        ) {
            return Err("unsupported host item field".into());
        }
        if !value.is_finite() {
            return Err("nonfinite host item edit".into());
        }
        if name == c"D_VOL" && value < 0. {
            return Err("negative item volume is not supported".into());
        }
        let _call = crate::host::HostCallGuard::enter("item.set");
        let api = self.api()?;
        if !checked(authorized, || unsafe {
            (api.1.set_item)(self.item as *mut c_void, name.as_ptr(), value)
        })? {
            return Err(format!(
                "REAPER rejected item field {}",
                name.to_string_lossy()
            ));
        }
        Ok(())
    }
    pub(crate) fn set_take(
        &self,
        name: &CStr,
        value: f64,
        authorized: &impl Fn() -> bool,
    ) -> Result<(), String> {
        if std::thread::current().id() != self.host.thread {
            return self
                .host
                .on_host(|| self.set_take(name, value, authorized))?;
        }
        self.verify(authorized)?;
        if !matches!(
            name.to_bytes(),
            // A take's `D_VOL` must be whitelisted: take-level gain is a second knob and the
            // timeline's inline edit sends exactly that key (else "snaps back after editing").
            b"D_STARTOFFS" | b"D_PLAYRATE" | b"B_PPITCH" | b"I_CHANMODE" | b"D_PITCH" | b"D_VOL"
        ) {
            return Err("unsupported host take field".into());
        }
        if !value.is_finite() {
            return Err("nonfinite host take edit".into());
        }
        // `D_PITCH` has a bound because zeroing the host side is a write: +/-240 semitones (20
        // octaves) is beyond any musical use yet catches an order-of-magnitude (unit) error.
        if name == c"D_PITCH" && value.abs() > 240. {
            return Err("take pitch outside the supported range -240..240 semitones".into());
        }
        // Same criterion as the item's `D_VOL`: negative gain is meaningless (inversion is take
        // polarity); the host would silently take the absolute value or reject it.
        if name == c"D_VOL" && value < 0. {
            return Err("negative take volume is not supported".into());
        }
        let _call = crate::host::HostCallGuard::enter("take.set");
        let api = self.api()?;
        if !checked(authorized, || unsafe {
            (api.1.set_take)(self.take as *mut c_void, name.as_ptr(), value)
        })? {
            return Err(format!(
                "REAPER rejected take field {}",
                name.to_string_lossy()
            ));
        }
        Ok(())
    }
    /// Read the item's full state chunk (the original text must be obtained on the host thread
    /// before writing structure back). On the target because its pointer is frozen and verified.
    pub(crate) fn item_state_chunk(
        &self,
        authorized: &impl Fn() -> bool,
    ) -> Result<String, String> {
        if std::thread::current().id() != self.host.thread {
            return self.host.on_host(|| self.item_state_chunk(authorized))?;
        }
        self.verify(authorized)?;
        let api = self
            .host
            .item_state
            .as_ref()
            .ok_or("REAPER item state API unavailable")?;
        read_complete_item_state(api, self.item as *mut c_void, 64 * 1024, true, authorized)
    }
    /// Hand the rewritten state chunk back to the host. Paired with `item_state_chunk`: write
    /// only when a change is really needed, since `SetItemStateChunk` makes the host rebuild the
    /// item (selection state and undo points are affected).
    pub(crate) fn set_item_state_chunk(
        &self,
        chunk: &str,
        authorized: &impl Fn() -> bool,
    ) -> Result<(), String> {
        if std::thread::current().id() != self.host.thread {
            return self
                .host
                .on_host(|| self.set_item_state_chunk(chunk, authorized))?;
        }
        self.verify(authorized)?;
        if chunk.is_empty()
            || chunk.len() > super::item_chunk::MAX_ITEM_CHUNK_BYTES
            || chunk.contains('\0')
        {
            return Err("invalid item state to write".into());
        }
        let api = self
            .host
            .item_state
            .as_ref()
            .ok_or("REAPER item state API unavailable")?;
        let text = std::ffi::CString::new(chunk).map_err(|_| "item state contains NUL")?;
        // Must be wrapped: the rebuild synchronously calls back ARA region creation/destruction,
        // a heavier reentry than `UpdateItem`.
        let _call = crate::host::HostCallGuard::enter("item.state");
        if !checked(authorized, || unsafe {
            (api.set)(self.item as *mut c_void, text.as_ptr(), true)
        })? {
            return Err(ITEM_STATE_REFUSED.into());
        }
        Ok(())
    }
    /// Read the take's pitch envelope, preferring the envelope object: under take FX the item
    /// chunk holds the whole plugin state (hundreds of KB) and may be rejected on write-back.
    pub(crate) fn take_pitch_points(
        &self,
        authorized: &impl Fn() -> bool,
    ) -> Result<super::take_pitch::TakePitch, String> {
        if let Some(envelope) = self
            .host
            .take_pitch_envelope(self.take as *mut c_void, authorized)?
        {
            let text = self.host.envelope_state_chunk(envelope, authorized)?;
            return super::take_pitch::read_block(&text);
        }
        let chunk = self.item_state_chunk(authorized)?;
        super::take_pitch::read_take_pitch(&chunk, &self.geometry.take_id)
    }
    /// Replace the take's pitch envelope with `points` as a whole (empty list = delete).
    ///
    /// Three paths, least disturbing first: 1. the envelope object exists: `SetEnvelopeStateChunk`
    /// (no item rebuild); 2. no envelope: create one through a host action
    /// ([`super::host_action`]) then path 1; 3. action unavailable: byte-level item chunk rewrite
    /// (historical, the only creation that needs no host action). The failing chunk path is only
    /// the last fallback (see design notes).
    pub(crate) fn write_take_pitch_points(
        &self,
        points: &[hifishifter_kernel::pitch_bridge::EnvelopePoint],
        authorized: &impl Fn() -> bool,
    ) -> Result<TakePitchWriteOutcome, String> {
        let take = self.take as *mut c_void;
        if let Some(envelope) = self.host.take_pitch_envelope(take, authorized)? {
            // Envelope only: `SetEnvelopeStateChunk` is enough, **no** `UpdateItem` (it rebuilds
            // the item and calls back ARA, the main part of the 4 s stall in a batch write).
            self.host.set_envelope_state_chunk(
                envelope,
                &super::take_pitch::block_text(points),
                authorized,
            )?;
            return Ok(TakePitchWriteOutcome {
                changed_item: false,
                created_envelope: false,
                points_written: points.len(),
            });
        }
        if points.is_empty() {
            // No envelope means nothing to delete: not even the item chunk is read.
            return Ok(TakePitchWriteOutcome::default());
        }
        let created =
            self.host
                .create_take_pitch_envelope(self.item as *mut c_void, take, authorized);
        match created {
            Ok(envelope) => {
                self.host.set_envelope_state_chunk(
                    envelope,
                    &super::take_pitch::block_text(points),
                    authorized,
                )?;
                Ok(TakePitchWriteOutcome {
                    changed_item: true,
                    created_envelope: true,
                    points_written: points.len(),
                })
            }
            Err(action_error) => {
                let chunk = self.item_state_chunk(authorized).and_then(|chunk| {
                    let rewritten = super::take_pitch::rewrite_take_pitch(
                        &chunk,
                        &self.geometry.take_id,
                        points,
                    )?;
                    if rewritten == chunk {
                        return Ok(false);
                    }
                    self.set_item_state_chunk(&rewritten, authorized)?;
                    Ok(true)
                });
                match chunk {
                    Ok(changed) => Ok(TakePitchWriteOutcome {
                        changed_item: changed,
                        created_envelope: changed,
                        points_written: points.len(),
                    }),
                    Err(chunk_error) => Err(format!("{action_error}; {chunk_error}")),
                }
            }
        }
    }
    /// The direction bit the host reports now (`PCM_Source_GetSectionInfo`); after a write, a
    /// write-read-compare self-check must use it (SECTION MODE values belong to the host).
    pub(crate) fn reversed_now(&self, authorized: &impl Fn() -> bool) -> Result<bool, String> {
        if std::thread::current().id() != self.host.thread {
            return self.host.on_host(|| self.reversed_now(authorized))?;
        }
        self.verify(authorized)?;
        // An unreadable direction bit means forward play, not an error: the call returns false
        // for a take without a SECTION/REVERSE wrapper (same discipline as the geometry read
        // side). The direction is the bit (if any) **or** a negative rate (see
        // `HostClipGeometry::play_rate_signed`).
        if let Some(facts) = self
            .host
            .take_direction_facts(self.take as *mut c_void, authorized)
        {
            return Ok(facts.reversed);
        }
        let geometry = self
            .host
            .geometry
            .as_ref()
            .ok_or("REAPER geometry API unavailable")?;
        let rate = checked(authorized, || unsafe {
            (geometry.take_value)(self.take as *mut c_void, c"D_PLAYRATE".as_ptr())
        })?;
        Ok(rate.is_finite() && rate < 0.0)
    }
    /// Whether this item is **the one this instance hangs on** (always so under take FX): the
    /// criterion for "the item chunk cannot be written" (REAPER 7.85, see [`super::take_env`]).
    /// It reads the placement cache; `Unbound` gives `false` and the historical path then falls
    /// back to the action.
    pub(crate) fn hosts_this_instance(&self) -> bool {
        self.host.placement().item() == Some(self.item)
    }

    /// Switch this take's **play direction** to `reversed` through a host action (nothing happens
    /// when it already is): reverse has no setter, and the host's `Toggle take reverse` writes a
    /// structure identical to ours (see [`super::source_direction`]). Compare first, since the
    /// action is a toggle that would flip back what the user just set.
    pub(crate) fn apply_take_direction(
        &self,
        reversed: bool,
        authorized: &impl Fn() -> bool,
    ) -> Result<(), String> {
        if self.reversed_now(authorized)? == reversed {
            return Ok(());
        }
        self.host.run_item_action(
            self.item as *mut c_void,
            self.take as *mut c_void,
            &super::host_action::TAKE_REVERSE,
            authorized,
        )
    }

    /// Open this item in the host's own MIDI editor. No project data is touched, so no undo block
    /// and no timeline refresh; the regular inventory polling brings the new notes back.
    pub(crate) fn open_host_midi_editor(
        &self,
        authorized: &impl Fn() -> bool,
    ) -> Result<(), String> {
        self.host.run_item_action(
            self.item as *mut c_void,
            self.take as *mut c_void,
            &super::host_action::OPEN_MIDI_EDITOR,
            authorized,
        )
    }

    /// Resolve another take's pointer on the **same item** by take GUID (for per-take
    /// write-back). Resolved at write time because the inventory keeps no pointers; no unique
    /// match is an error (guessing the wrong take corrupts the project).
    pub(crate) fn take_pointer_by_guid(
        &self,
        guid: &str,
        authorized: &impl Fn() -> bool,
    ) -> Result<usize, String> {
        if std::thread::current().id() != self.host.thread {
            let guid = guid.to_owned();
            return self
                .host
                .on_host(move || self.take_pointer_by_guid(&guid, authorized))?;
        }
        self.valid(self.project, c"ReaProject*", authorized)?;
        self.valid(self.item, c"MediaItem*", authorized)?;
        let enum_api = self
            .host
            .take_enum()
            .ok_or("REAPER take enumeration API unavailable")?;
        let count = checked(authorized, || unsafe {
            (enum_api.count)(self.item as *mut c_void)
        })?;
        if !(0..=super::ui_inventory::MAX_TAKES).contains(&count) {
            return Err("take inventory budget exceeded".into());
        }
        let geometry = self
            .host
            .geometry
            .as_ref()
            .ok_or("REAPER geometry API unavailable")?;
        if guid.len() != 38 {
            return Err("invalid captured host take GUID".into());
        }
        for slot in 0..count {
            let take = checked(authorized, || unsafe {
                (enum_api.at)(self.item as *mut c_void, slot)
            })?;
            if take.is_null() {
                continue;
            }
            let mut bytes = [0_u8; 64];
            let matched = checked(authorized, || unsafe {
                (geometry.take_guid)(take, c"GUID".as_ptr(), bytes.as_mut_ptr().cast(), false)
            })? && bytes[..guid.len()] == *guid.as_bytes()
                && bytes[guid.len()] == 0;
            if matched {
                return Ok(take as usize);
            }
        }
        Err("the requested take is gone from the host item".to_string())
    }

    /// Write whitelisted numeric fields on **any take** (by pointer). Differs from
    /// [`Self::set_take`] only by target (that one is the bound take); the pointer is claimed by
    /// GUID through [`Self::take_pointer_by_guid`] just before use.
    pub(crate) fn set_take_pointer_value(
        &self,
        take: usize,
        name: &CStr,
        value: f64,
        authorized: &impl Fn() -> bool,
    ) -> Result<(), String> {
        if std::thread::current().id() != self.host.thread {
            let name = name.to_owned();
            return self
                .host
                .on_host(move || self.set_take_pointer_value(take, &name, value, authorized))?;
        }
        self.valid(self.project, c"ReaProject*", authorized)?;
        self.valid(self.item, c"MediaItem*", authorized)?;
        self.valid(take, c"MediaItem_Take*", authorized)?;
        if !matches!(name.to_bytes(), b"I_CHANMODE" | b"D_STARTOFFS") {
            return Err("unsupported host take field".into());
        }
        if !value.is_finite() {
            return Err("nonfinite host take edit".into());
        }
        let api = self.api()?;
        if !checked(authorized, || unsafe {
            (api.1.set_take)(take as *mut c_void, name.as_ptr(), value)
        })? {
            return Err(format!(
                "REAPER rejected take field {}",
                name.to_string_lossy()
            ));
        }
        Ok(())
    }

    /// Read the direction of **any take** now (self-check of per-take reverse); same criterion as
    /// [`Self::reversed_now`]: an unreadable direction bit means forward.
    pub(crate) fn take_reversed_now(
        &self,
        take: usize,
        authorized: &impl Fn() -> bool,
    ) -> Result<bool, String> {
        if std::thread::current().id() != self.host.thread {
            return self
                .host
                .on_host(move || self.take_reversed_now(take, authorized))?;
        }
        self.valid(take, c"MediaItem_Take*", authorized)?;
        if let Some(facts) = self
            .host
            .take_direction_facts(take as *mut c_void, authorized)
        {
            return Ok(facts.reversed);
        }
        let geometry = self
            .host
            .geometry
            .as_ref()
            .ok_or("REAPER geometry API unavailable")?;
        let rate = checked(authorized, || unsafe {
            (geometry.take_value)(take as *mut c_void, c"D_PLAYRATE".as_ptr())
        })?;
        Ok(rate.is_finite() && rate < 0.0)
    }

    /// Switch the direction of **any take** to `reversed` through a host action (nothing happens
    /// when it already is). The host action acts on the item's active take, so the entry switches
    /// `I_CURTAKE` to the target and back (the discipline of
    /// [`super::host_action::NativeHost::run_item_action`]).
    pub(crate) fn apply_take_direction_on(
        &self,
        take: usize,
        reversed: bool,
        authorized: &impl Fn() -> bool,
    ) -> Result<(), String> {
        if self.take_reversed_now(take, authorized)? == reversed {
            return Ok(());
        }
        self.host.run_item_action(
            self.item as *mut c_void,
            take as *mut c_void,
            &super::host_action::TAKE_REVERSE,
            authorized,
        )
    }

    /// Host geometry API read bundle (SOFFS/LENGTH/PLAYRATE/I_CHANMODE of sibling takes). Not
    /// `api()`, which also needs the write API: reads work on read-only hosts too.
    pub(crate) fn host_geometry_api(&self) -> Option<&super::GeometryApi> {
        self.host.geometry.as_ref()
    }

    pub(crate) fn host_take_direction_facts(
        &self,
        take: *mut c_void,
        authorized: &impl Fn() -> bool,
    ) -> Option<super::TakeDirectionFacts> {
        self.host.take_direction_facts(take, authorized)
    }

    pub(crate) fn host_take_source_length(
        &self,
        take: *mut c_void,
        authorized: &impl Fn() -> bool,
    ) -> Option<f64> {
        self.host.take_source_length(take, authorized)
    }

    pub(crate) fn bound_take(&self) -> usize {
        self.take
    }

    /// Whether the host can write take fields (pre-check for per-take channel mode; same
    /// semantics as `NativeHost::can_edit_clips`).
    pub(crate) fn host_can_write_take_fields(&self) -> bool {
        self.host.can_edit_clips()
    }

    /// Rename only the real current active take; the string goes through REAPER's official
    /// setter and no isolated HFS name is changed.
    pub(crate) fn set_take_name(
        &self,
        name: &str,
        authorized: &impl Fn() -> bool,
    ) -> Result<(), String> {
        if std::thread::current().id() != self.host.thread {
            return self.host.on_host(|| self.set_take_name(name, authorized))?;
        }
        self.verify(authorized)?;
        if name.len() > 8192 || name.contains('\0') {
            return Err("take name budget or NUL rejected".into());
        }
        let mut bytes = std::ffi::CString::new(name)
            .map_err(|_| "take name contains NUL")?
            .into_bytes_with_nul();
        let api = self.api()?;
        if !checked(authorized, || unsafe {
            (api.1.set_take_string)(
                self.take as *mut c_void,
                c"P_NAME".as_ptr(),
                bytes.as_mut_ptr().cast(),
                true,
            )
        })? {
            return Err("REAPER rejected take name".into());
        }
        Ok(())
    }
    /// The target track is proven by another real region's direct binding; arbitrary JS pointers
    /// or track numbers are not accepted.
    pub(crate) fn move_to(
        &self,
        destination: &Self,
        authorized: &impl Fn() -> bool,
    ) -> Result<(), String> {
        if std::thread::current().id() != self.host.thread {
            return self
                .host
                .on_host(|| self.move_to(destination, authorized))?;
        }
        self.verify(authorized)?;
        destination.verify(authorized)?;
        if !self.same_project(destination) {
            return Err("cannot move item across host projects".into());
        }
        self.valid(destination.track, c"MediaTrack*", authorized)?;
        // A cross-track move changes the item's parent track, so the host's ARA graph changes
        // too (callbacks inside the same call).
        let _call = crate::host::HostCallGuard::enter("item.move");
        let api = self.api()?;
        if !checked(authorized, || unsafe {
            (api.1.move_item)(self.item as *mut c_void, destination.track as *mut c_void)
        })? {
            return Err("REAPER rejected item track move".into());
        }
        Ok(())
    }
    pub(crate) fn update(&self, authorized: &impl Fn() -> bool) -> Result<(), String> {
        if std::thread::current().id() != self.host.thread {
            return self.host.on_host(|| self.update(authorized))?;
        }
        self.verify(authorized)?;
        // This pair must sit inside the reentrancy guard: `UpdateItem` + `UpdateArrange` call
        // back ARA synchronously, and the guard makes that callback only mark dirty and queue
        // instead of waiting for the prepare worker (the field `AppHangB1` lacked this layer).
        let _call = crate::host::HostCallGuard::enter("item.update");
        let api = self.api()?;
        checked(authorized, || unsafe {
            (api.1.update)(self.item as *mut c_void)
        })?;
        checked(authorized, || unsafe { (api.1.arrange)() })
    }
    /// Refresh a single item only and **do not** touch the arrange view: `UpdateArrange` is a
    /// global redraw, so a batch of N writes should call `UpdateItem` per item and
    /// `UpdateArrange` once for the whole batch.
    pub(crate) fn update_item_only(&self, authorized: &impl Fn() -> bool) -> Result<(), String> {
        if std::thread::current().id() != self.host.thread {
            return self.host.on_host(|| self.update_item_only(authorized))?;
        }
        self.verify(authorized)?;
        let _call = crate::host::HostCallGuard::enter("item.update");
        let api = self.api()?;
        checked(authorized, || unsafe {
            (api.1.update)(self.item as *mut c_void)
        })?;
        Ok(())
    }
    pub(crate) fn update_arrange(&self, authorized: &impl Fn() -> bool) -> Result<(), String> {
        if std::thread::current().id() != self.host.thread {
            return self.host.on_host(|| self.update_arrange(authorized))?;
        }
        let _call = crate::host::HostCallGuard::enter("arrange.update");
        let api = self.api()?;
        checked(authorized, || unsafe { (api.1.arrange)() })?;
        Ok(())
    }
}

/// What `D_LENGTH` should be after writing MIDI content; `None` = do not write.
///
/// Criteria: `content_sec` is the **source-domain** length while `D_LENGTH` is the
/// **project-domain** length (they differ by the rate); only grow, never shrink (length is
/// placement semantics); no write when unchanged. A pure function so the invariant "an edit
/// must not change the width" can be tested without a host.
fn item_length_for_content(current_sec: f64, content_sec: f64, rate: f64) -> Option<f64> {
    // Do not write when the rate is unknown (NaN) or near 0: dividing would blow the length up,
    // and "unreadable" is not "1".
    if rate.is_nan() || rate <= 1e-9 {
        return None;
    }
    let current = if current_sec.is_finite() {
        current_sec.max(0.001)
    } else {
        0.001
    };
    let desired = (content_sec / rate).max(0.001);
    let item_length = desired.max(current);
    (item_length > current).then_some(item_length)
}

#[cfg(test)]
mod length_tests {
    use super::item_length_for_content;

    /// E3: deleting all notes does not shorten the clip (the old code wrote
    /// `length_sec / rate` unconditionally and squashed the item to 1 ms).
    #[test]
    fn an_empty_take_never_shrinks_the_item() {
        assert_eq!(item_length_for_content(96.5, 0.0, 1.0), None);
        assert_eq!(item_length_for_content(96.5, 12.0, 1.0), None);
        // Shorter content is not written either: width is placement semantics.
        assert_eq!(item_length_for_content(8.0, 2.0, 1.0), None);
    }

    #[test]
    fn drawing_past_the_end_grows_the_item() {
        assert_eq!(item_length_for_content(8.0, 12.0, 1.0), Some(12.0));
        // At 2x, 12 s of source takes 6 s of project time, shorter than the existing 8 s: no write.
        assert_eq!(item_length_for_content(8.0, 12.0, 2.0), None);
        assert_eq!(item_length_for_content(2.0, 12.0, 2.0), Some(6.0));
    }

    /// A bad rate (0 / non-finite) writes nothing: better no width change than a non-finite value.
    #[test]
    fn a_broken_rate_skips_the_write() {
        assert_eq!(item_length_for_content(4.0, 8.0, 0.0), None);
        assert_eq!(item_length_for_content(4.0, 8.0, f64::NAN), None);
    }

    #[test]
    fn a_broken_current_length_falls_back_to_one_millisecond() {
        assert_eq!(item_length_for_content(f64::NAN, 4.0, 1.0), Some(4.0));
        assert_eq!(item_length_for_content(0.0, 0.0, 1.0), None);
    }
}

#[cfg(test)]
mod label_tests {
    use super::undo_label;

    /// The undo label keeps only ASCII alphanumerics and a few separators and has a length cap:
    /// it goes straight into the host's own undo stack.
    #[test]
    fn undo_labels_stay_ascii_and_bounded() {
        assert_eq!(undo_label(None).to_str().unwrap(), "HiFiShifter");
        assert_eq!(
            undo_label(Some("param_curve")).to_str().unwrap(),
            "HiFiShifter: param_curve"
        );
        assert_eq!(
            undo_label(Some("   ")).to_str().unwrap(),
            "HiFiShifter",
            "空白标签不得留下一个空的冒号后缀"
        );
        assert_eq!(
            undo_label(Some("音高")).to_str().unwrap(),
            "HiFiShifter",
            "非 ASCII 字符必须被过滤掉"
        );
        let long = undo_label(Some(&"x".repeat(200)));
        assert!(
            long.to_str().unwrap().len() <= "HiFiShifter: ".len() + 40,
            "标签必须有长度上限"
        );
    }
}

#[cfg(test)]
mod anchor_tests {
    use super::{anchor_from_entropy, format_undo_anchor, next_undo_anchor, parse_undo_anchor};
    use std::collections::BTreeSet;

    #[test]
    fn the_anchor_text_round_trips_and_rejects_legacy_decimal() {
        let token = 0x0123_4567_89ab_cdefu64;
        assert_eq!(format_undo_anchor(token), "hfs2:0123456789abcdef");
        assert_eq!(parse_undo_anchor("hfs2:0123456789abcdef"), Some(token));
        assert_eq!(
            parse_undo_anchor("12"),
            None,
            "legacy decimal tokens are not identities"
        );
        assert_eq!(parse_undo_anchor("hfs2:1234"), None);
        assert_eq!(parse_undo_anchor("hfs2:0123456789ABCDEF"), None);
        assert_eq!(parse_undo_anchor(""), None);
    }

    #[test]
    fn generated_anchors_do_not_repeat_across_restarts_or_within_a_process() {
        let mut seen = BTreeSet::new();
        for counter in 0..10_000u64 {
            assert!(seen.insert(anchor_from_entropy(
                1_700_000_000_000_000_000,
                4242,
                counter
            )));
        }
        // A restart (time or pid changed) must give a different token stream.
        assert_ne!(
            anchor_from_entropy(1_700_000_000_000_000_000, 4242, 0),
            anchor_from_entropy(1_700_000_000_000_000_001, 4242, 0)
        );
        assert_ne!(
            anchor_from_entropy(1_700_000_000_000_000_000, 4242, 0),
            anchor_from_entropy(1_700_000_000_000_000_000, 4243, 0)
        );
        let live: BTreeSet<u64> = (0..1_000).map(|_| next_undo_anchor()).collect();
        assert_eq!(
            live.len(),
            1_000,
            "the live generator must be collision-free"
        );
    }
}
