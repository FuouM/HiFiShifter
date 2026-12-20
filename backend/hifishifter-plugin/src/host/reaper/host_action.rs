//! Entry point for invoking the host's own actions (main-section commands).
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/host_action.md

use super::checked;
use hifishifter_plugin_core::sync::MutexExt;
use std::ffi::{c_char, c_void, CStr};

/// Unique id of the main action section (`SectionFromUniqueID(0)`); measured on a real host
/// to enumerate 4390 actions.
const MAIN_SECTION: i32 = 0;

/// Action table size cap (REAPER 7.85 ships about 4400; doubled for headroom).
const MAX_ACTIONS: i32 = 20_000;

/// Cap on the selected items restored around one action; above it the selection is left alone
/// and an error is returned. Bounded by selection, not project size (see `run_item_action`).
const MAX_SELECTION_ITEMS: usize = 20_000;

/// `int kbd_enumerateActions(KbdSectionInfo*, int idx, const char** nameOut)`.
///
/// Signature copied verbatim from the reaper.exe API registry: the out parameter is a pointer
/// to the name (`const char**`), not a caller-provided character buffer.
type EnumerateActions = unsafe extern "C" fn(*mut c_void, i32, *mut *const c_char) -> i32;
/// `KbdSectionInfo* SectionFromUniqueID(int uniqueID)`.
type SectionFromUniqueId = unsafe extern "C" fn(i32) -> *mut c_void;
/// `const char* kbd_getTextFromCmd(int cmd, KbdSectionInfo* section)`.
type ActionText = unsafe extern "C" fn(i32, *mut c_void) -> *const c_char;
/// `void Main_OnCommandEx(int command, int flag, ReaProject* proj)`.
type RunCommandEx = unsafe extern "C" fn(i32, i32, *mut c_void);
/// `void Main_OnCommand(int command, int flag)` (old hosts).
type RunCommand = unsafe extern "C" fn(i32, i32);
/// `CountSelectedMediaItems(ReaProject*)` / `MediaItem* GetSelectedMediaItem(ReaProject*, int)`.
type CountSelected = unsafe extern "C" fn(*mut c_void) -> i32;
type GetSelected = unsafe extern "C" fn(*mut c_void, i32) -> *mut c_void;
/// `void SelectAllMediaItems(ReaProject*, bool)`.
type SelectAll = unsafe extern "C" fn(*mut c_void, bool);
/// `void SetMediaItemSelected(MediaItem*, bool)` / `bool IsMediaItemSelected(MediaItem*)`.
type SetSelected = unsafe extern "C" fn(*mut c_void, bool);
type IsSelected = unsafe extern "C" fn(*mut c_void) -> bool;
type CountTakes = unsafe extern "C" fn(*mut c_void) -> i32;
type GetTake = unsafe extern "C" fn(*mut c_void, i32) -> *mut c_void;
type ItemValue = unsafe extern "C" fn(*mut c_void, *const c_char) -> f64;
type ItemWrite = unsafe extern "C" fn(*mut c_void, *const c_char, f64) -> bool;

/// Identity of a host action: its public name plus a fallback command id for when the name
/// does not resolve.
pub(super) struct HostAction {
    /// Name in the action table (the host's own identifier, English original).
    pub name: &'static CStr,
    /// Command id used when the name does not match (localized/modified table); measured on 7.85.
    pub fallback_id: i32,
}

/// `Take: Toggle take pitch envelope`: creates/removes a take's Pitch envelope.
pub(super) const TAKE_PITCH_ENVELOPE: HostAction = HostAction {
    name: c"Take: Toggle take pitch envelope",
    fallback_id: 41_612,
};

/// `Item properties: Toggle take reverse`: flips the take playback direction (SECTION MODE 3).
pub(super) const TAKE_REVERSE: HostAction = HostAction {
    name: c"Item properties: Toggle take reverse",
    fallback_id: 41_051,
};

/// `Item: Open in built-in MIDI editor`: opens the item in the host's own MIDI editor, as the
/// "edit in the host" exit for MIDI semantics outside our model. It also runs with only the
/// target selected, since the editor opens the selected item's active take.
pub(super) const OPEN_MIDI_EDITOR: HostAction = HostAction {
    name: c"Item: Open in built-in MIDI editor",
    fallback_id: 40_153,
};

/// `Item: Build peaks for selected items`: asks the host to build peaks. Only a fallback for
/// hosts lacking `PCM_Source_BuildPeaks` (it temporarily changes the selection); the preferred
/// path is `super::media::HostTrackTarget::kick_peaks`.
pub(super) const BUILD_PEAKS: HostAction = HostAction {
    name: c"Item: Build peaks for selected items",
    fallback_id: 40_047,
};

/// Whether the action-table name is `wanted`. A description may be `localized |||||| English`;
/// only the part after the separator is language-independent, so only that is compared (the
/// whole string when there is no separator).
fn action_matches(text: &CStr, wanted: &CStr) -> bool {
    let text = text.to_string_lossy();
    let text = text.rsplit("||||||").next().unwrap_or(&text).trim();
    text.eq_ignore_ascii_case(wanted.to_string_lossy().trim())
}

impl super::NativeHost {
    /// Runs a host action with only this item selected and its active take set to this take.
    ///
    /// Selection and active take are restored on success or failure (rules 2/3 in the docs
    /// page). The caller must verify the effect: the command id is untrusted input.
    pub(super) fn run_item_action(
        &self,
        item: *mut c_void,
        take: *mut c_void,
        action: &HostAction,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<(), String> {
        if !self.on_host_thread() {
            // Raw pointers are not `Send`: convert to `usize` first (as `NativeHost::project`).
            let (item, take) = (item as usize, take as usize);
            return self.on_host(|| {
                self.run_item_action(item as *mut c_void, take as *mut c_void, action, authorized)
            })?;
        }
        if item.is_null() || take.is_null() {
            return Err("the host item/take is gone".into());
        }
        let command = self.action_command(action, authorized)?;
        // Move only the previously selected items: snapshot them, clear once with
        // `SelectAllMediaItems(false)`, select the target, and restore afterwards. Cost does not
        // depend on project size (per-item selection over the project froze the host for 2 s).
        let selection = self.selected_items(authorized)?;
        if selection.len() > MAX_SELECTION_ITEMS {
            return Err("too many selected items to safely change the selection".into());
        }
        let target_selected = self.item_selected(item, authorized)?;
        let active = self.active_take_index(item, take, authorized)?;
        let result = (|| -> Result<(), String> {
            self.clear_selection(authorized)?;
            self.set_item_selected(item, true, authorized)?;
            if let Some((index, current)) = active {
                if index != current {
                    self.set_item_f64(item, c"I_CURTAKE", index as f64, authorized)?;
                }
            }
            self.run_command(command, authorized)
        })();
        // Restore on success and failure alike, or the user's selection would be left changed.
        let mut restore_error = None;
        if let Some((_, current)) = active {
            if let Err(error) = self.set_item_f64(item, c"I_CURTAKE", current as f64, authorized) {
                restore_error.get_or_insert(error);
            }
        }
        let restore = (|| -> Result<(), String> {
            self.clear_selection(authorized)?;
            if target_selected {
                self.set_item_selected(item, true, authorized)?;
            }
            for pointer in &selection {
                if *pointer != item {
                    self.set_item_selected(*pointer, true, authorized)?;
                }
            }
            Ok(())
        })();
        if let Err(error) = restore {
            restore_error.get_or_insert(error);
        }
        result?;
        if let Some(error) = restore_error {
            return Err(format!("the item selection could not be restored: {error}"));
        }
        Ok(())
    }

    fn action_command(
        &self,
        action: &HostAction,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<i32, String> {
        if let Some(command) = self
            .action_ids
            .lock_or_recover()
            .get(&action.fallback_id)
            .copied()
        {
            return Ok(command);
        }
        let command = self.resolve_action(action, authorized)?;
        self.action_ids
            .lock_or_recover()
            .insert(action.fallback_id, command);
        Ok(command)
    }

    /// Finds the command id by name in the main section; falls back to the registered one.
    fn resolve_action(
        &self,
        action: &HostAction,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<i32, String> {
        let section = self.main_section(authorized)?;
        let mut scanned = 0;
        if let Ok(enumerate) =
            self.native_api::<EnumerateActions>(c"kbd_enumerateActions", authorized)
        {
            for index in 0..MAX_ACTIONS {
                scanned = index;
                let mut name: *const c_char = std::ptr::null();
                let command = checked(authorized, || unsafe {
                    enumerate(section, index, &mut name)
                })?;
                if command == 0 {
                    break;
                }
                if !name.is_null() && action_matches(unsafe { CStr::from_ptr(name) }, action.name) {
                    // Keep this log line: it is the only way to tell "name did not match" from
                    // "action ran without effect" in a bug report.
                    log::warn!(
                        "[ara] host action resolved by name: {:?} -> command {command} \
                         ({} actions scanned)",
                        action.name.to_string_lossy(),
                        scanned + 1
                    );
                    return Ok(command);
                }
            }
        }
        // Fallback for an unmatched name: use the registered id, but only if the host knows it;
        // otherwise error out and never run a number that may be another action.
        if self
            .action_text(action.fallback_id, section, authorized)?
            .is_some()
        {
            log::warn!(
                "[ara] host action {:?} is not in the main action table; \
                 using the documented command {}",
                action.name.to_string_lossy(),
                action.fallback_id
            );
            return Ok(action.fallback_id);
        }
        log::warn!(
            "[ara] host action {:?} is not available ({} actions scanned; \
             no documented command {})",
            action.name.to_string_lossy(),
            scanned + 1,
            action.fallback_id
        );
        Err(format!(
            "the host does not offer the action {:?}; enable it once by hand and retry",
            action.name.to_string_lossy()
        ))
    }

    fn main_section(
        &self,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<*mut c_void, String> {
        let section: SectionFromUniqueId = self.native_api(c"SectionFromUniqueID", authorized)?;
        let pointer = checked(authorized, || unsafe { section(MAIN_SECTION) })?;
        if pointer.is_null() {
            return Err("the host has no main action section".into());
        }
        Ok(pointer)
    }

    /// Display text of a command in the main section; `None` if the host does not know it.
    fn action_text(
        &self,
        command: i32,
        section: *mut c_void,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<Option<String>, String> {
        let text: ActionText = self.native_api(c"kbd_getTextFromCmd", authorized)?;
        let pointer = checked(authorized, || unsafe { text(command, section) })?;
        if pointer.is_null() {
            return Ok(None);
        }
        Ok(Some(
            unsafe { CStr::from_ptr(pointer) }
                .to_string_lossy()
                .into_owned(),
        ))
    }

    /// Runs a main-section command (project-scoped when possible, global entry on old hosts).
    fn run_command(
        &self,
        command: i32,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<(), String> {
        let project = self.project(&|| authorized())?;
        if let Ok(run) = self.native_api::<RunCommandEx>(c"Main_OnCommandEx", authorized) {
            return checked(authorized, || unsafe { run(command, 0, project) });
        }
        let run: RunCommand = self.native_api(c"Main_OnCommand", authorized)?;
        checked(authorized, || unsafe { run(command, 0) })
    }

    /// The items currently selected in the project. Uses `CountSelectedMediaItems` +
    /// `GetSelectedMediaItem` (cost proportional to the selection); the host warns the pair is
    /// unsafe if items change between calls, but here they run back to back with no edit between.
    fn selected_items(
        &self,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<Vec<*mut c_void>, String> {
        let count: CountSelected = self.native_api(c"CountSelectedMediaItems", authorized)?;
        let at: GetSelected = self.native_api(c"GetSelectedMediaItem", authorized)?;
        let project = self.project(&|| authorized())?;
        let total = checked(authorized, || unsafe { count(project) })?;
        if !(0..=MAX_SELECTION_ITEMS as i32).contains(&total) {
            return Err("the host reported an implausible selection size".into());
        }
        let mut items = Vec::with_capacity(total as usize);
        for index in 0..total {
            let item = checked(authorized, || unsafe { at(project, index) })?;
            if !item.is_null() {
                items.push(item);
            }
        }
        Ok(items)
    }

    fn item_selected(
        &self,
        item: *mut c_void,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<bool, String> {
        let is_selected: IsSelected = self.native_api(c"IsMediaItemSelected", authorized)?;
        checked(authorized, || unsafe { is_selected(item) })
    }

    /// Clears the whole selection (one host call, independent of project size).
    fn clear_selection(&self, authorized: &(impl Fn() -> bool + ?Sized)) -> Result<(), String> {
        let select_all: SelectAll = self.native_api(c"SelectAllMediaItems", authorized)?;
        let project = self.project(&|| authorized())?;
        checked(authorized, || unsafe { select_all(project, false) })
    }

    fn set_item_selected(
        &self,
        item: *mut c_void,
        selected: bool,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<(), String> {
        let write: SetSelected = self.native_api(c"SetMediaItemSelected", authorized)?;
        checked(authorized, || unsafe { write(item, selected) })
    }

    /// Index of the target take on the item and the host's current active index.
    ///
    /// `None` when the multi-take enumeration entry is unavailable (single-take items need
    /// no switch).
    fn active_take_index(
        &self,
        item: *mut c_void,
        take: *mut c_void,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<Option<(i32, i32)>, String> {
        let Ok(count) = self.native_api::<CountTakes>(c"GetMediaItemNumTakes", authorized) else {
            return Ok(None);
        };
        let Ok(at) = self.native_api::<GetTake>(c"GetMediaItemTake", authorized) else {
            return Ok(None);
        };
        let total = checked(authorized, || unsafe { count(item) })?;
        if !(0..=64).contains(&total) {
            return Err("the host reported an implausible take count".into());
        }
        let mut index = None;
        for slot in 0..total {
            let pointer = checked(authorized, || unsafe { at(item, slot) })?;
            if pointer == take {
                index = Some(slot);
                break;
            }
        }
        // Not found is an error: with the full API but no bound pointer the take was deleted or
        // rebuilt. Returning `None` would let the toggle action (reverse / pitch envelope, both
        // on the item's current active take) flip a sibling take, which only host undo can
        // revert. `None` is kept for hosts without a take enumeration API, where a single-take
        // item's action lands on the bound take.
        let Some(index) = index else {
            return Err("the bound take is no longer one of the item's takes".into());
        };
        let current = self.item_f64(item, c"I_CURTAKE", authorized)?.round() as i32;
        Ok(Some((index, current)))
    }

    fn item_f64(
        &self,
        item: *mut c_void,
        name: &CStr,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<f64, String> {
        let read: ItemValue = self.native_api(c"GetMediaItemInfo_Value", authorized)?;
        checked(authorized, || unsafe { read(item, name.as_ptr()) })
    }

    fn set_item_f64(
        &self,
        item: *mut c_void,
        name: &CStr,
        value: f64,
        authorized: &(impl Fn() -> bool + ?Sized),
    ) -> Result<(), String> {
        let write: ItemWrite = self.native_api(c"SetMediaItemInfo_Value", authorized)?;
        if !checked(authorized, || unsafe { write(item, name.as_ptr(), value) })? {
            return Err(format!(
                "REAPER rejected the item field {}",
                name.to_string_lossy()
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    fn cs(value: &str) -> CString {
        CString::new(value).unwrap()
    }

    #[test]
    fn an_exact_name_matches() {
        assert!(action_matches(
            &cs("Take: Toggle take pitch envelope"),
            TAKE_PITCH_ENVELOPE.name
        ));
    }

    /// The `localized |||||| English` form compares only the part after the separator; whole
    /// string comparison would make every action on a localized host "missing".
    #[test]
    fn a_localized_name_matches_on_its_english_tail() {
        let localized = cs("项目：切换 take 音高包络 |||||| Take: Toggle take pitch envelope");
        assert!(action_matches(&localized, TAKE_PITCH_ENVELOPE.name));
        assert!(!action_matches(&localized, TAKE_REVERSE.name));
    }

    /// A completely different name must not match: a wrong id runs the wrong action.
    #[test]
    fn a_different_name_never_matches() {
        assert!(!action_matches(
            &cs("Take: Toggle take volume envelope"),
            TAKE_PITCH_ENVELOPE.name
        ));
    }
}
