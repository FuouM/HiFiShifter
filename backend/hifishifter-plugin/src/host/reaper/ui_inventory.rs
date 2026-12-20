//! Host GUI inventory, kept apart from ARA playback assignment: enumerates the FX's real parent
//! track (plus all descendants when it is a folder); muted items and empty tracks stay.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/ui_inventory.md
use super::*;
use std::ffi::CStr;
use std::sync::Arc;

/// Upper bound on takes per item (guards against malformed `GetMediaItemNumTakes` values).
/// `pub(super)`: the per-take write-back in `write.rs` shares this budget.
pub(super) const MAX_TAKES: i32 = 1024;

#[derive(Clone)]
pub(crate) struct UiTake {
    pub geometry: super::super::geometry::HostClipGeometry,
    pub name: String,
    /// The one `GetActiveTake` points at; exactly one per item.
    pub active: bool,
    /// Direction reported by the host; `false` (**play forward**) when unreadable.
    pub reversed: bool,
    /// Read-only MIDI take snapshot; `None` = audio take / no host MIDI API / this read failed.
    /// Comparisons derive from the snapshot (`UiTake::midi_content` / `UiTake::midi_token`).
    pub midi: Option<Arc<MidiTakeSnapshot>>,
    /// Whether the host reports this take as MIDI (true for an empty MIDI take, whose
    /// snapshot is still `Some`).
    pub midi_is_midi: bool,
    /// Reason for a degraded host read (`Some` = some field of this take was unreadable); the
    /// item stays in the inventory.
    pub degraded: Option<String>,
}

#[derive(Clone)]
pub(crate) struct UiItem {
    /// Geometry of **the take this instance writes**: the active take under track FX, the
    /// `parent(2)` take under take FX.
    pub geometry: super::super::geometry::HostClipGeometry,
    pub name: String,
    pub target: HostClipTarget,
    /// All takes (including the active one); exactly one element when the host has no
    /// enumeration interface.
    pub takes: Vec<UiTake>,
    /// GUID of the take this instance is **bound** to; `None` = same as the active take. Kept
    /// separate from `active` (the host's choice): they differ under take FX.
    pub bound_take: Option<String>,
}
#[derive(Clone)]
pub(crate) struct UiTrack {
    pub guid: String,
    pub id: String,
    pub name: String,
    pub order: i32,
    pub items: Vec<UiItem>,
    /// GUID of the owning folder track (`None` = root level): the **host's** parent/child
    /// relation (rebuilt from `I_FOLDERDEPTH`). It only decides the parameter root, not
    /// REAPER's audio routing.
    pub parent_guid: Option<String>,
    /// Whether the track has a VSTi (`TrackFX_GetInstrument >= 0`); with one, the HFS sine
    /// audition defaults to off to avoid doubling the host instrument.
    pub has_instrument: bool,
    // Host change generation, snapshotted with the `UiTrack` (currently has no reader).
    #[allow(dead_code)]
    pub change: i32,
    pub target: HostTrackTarget,
    /// Number of items **skipped** this round (`0` = complete); lets callers tell "incomplete"
    /// from "really changed" (see design notes).
    pub omitted_items: usize,
}

impl UiTrack {
    /// Compare content with another enumeration (excluding pointer targets and dead fields).
    fn content_matches(&self, other: &Self) -> bool {
        self.guid == other.guid
            && self.id == other.id
            && self.name == other.name
            && self.order == other.order
            && self.parent_guid == other.parent_guid
            && self.has_instrument == other.has_instrument
            && self.items.len() == other.items.len()
            && self
                .items
                .iter()
                .zip(other.items.iter())
                .all(|(a, b)| a.content_matches(b))
    }
}

impl UiItem {
    fn content_matches(&self, other: &Self) -> bool {
        self.geometry == other.geometry
            && self.name == other.name
            && self.bound_take == other.bound_take
            && self.takes.len() == other.takes.len()
            && self
                .takes
                .iter()
                .zip(other.takes.iter())
                .all(|(a, b)| a.content_matches(b))
    }
}

impl UiTake {
    /// Canonical content hash (blake3): the **primary** "did the content change" criterion.
    fn midi_content(&self) -> Option<&str> {
        self.midi
            .as_ref()
            .map(|snapshot| snapshot.data.content_hash.as_str())
    }

    /// Host change token: the **secondary** criterion. Both are compared because the canonical
    /// hash misses unmodelled edits (e.g. text/sysex events).
    fn midi_token(&self) -> Option<&str> {
        self.midi
            .as_ref()
            .and_then(|snapshot| snapshot.host_token.as_deref())
    }

    fn content_matches(&self, other: &Self) -> bool {
        self.geometry == other.geometry
            && self.name == other.name
            && self.active == other.active
            && self.reversed == other.reversed
            // MIDI content must be compared, or editing a note in REAPER's MIDI editor would
            // never publish a new inventory. A snapshot appearing/disappearing and `degraded`
            // changes also count as content changes.
            && self.midi_content() == other.midi_content()
            && self.midi_token() == other.midi_token()
            && self.midi.is_some() == other.midi.is_some()
            && self.midi_is_midi == other.midi_is_midi
            && self.degraded == other.degraded
    }
}

/// Result of one inventory-scope enumeration: track table plus **whether this round is
/// complete**. I11: every replacement of `ui_tracks` must come from a complete enumeration;
/// when incomplete, keep the previous one.
pub(crate) struct UiScope {
    pub tracks: Vec<UiTrack>,
    /// `false` = at least one track / item in scope was not read this round.
    pub complete: bool,
    /// First incompleteness reason (diagnostics).
    pub reason: Option<String>,
}

impl UiScope {
    fn incomplete(reason: String) -> Self {
        Self {
            tracks: Vec::new(),
            complete: false,
            reason: Some(reason),
        }
    }

    /// Derive completeness from the tracks: any track with a skipped item makes it incomplete.
    fn from_tracks(tracks: Vec<UiTrack>, reason: Option<String>) -> Self {
        let omitted: usize = tracks.iter().map(|track| track.omitted_items).sum();
        if omitted == 0 {
            return Self {
                tracks,
                complete: true,
                reason: None,
            };
        }
        Self {
            tracks,
            complete: false,
            reason: reason.or_else(|| Some(format!("{omitted} item(s) were not readable"))),
        }
    }
}

/// Whether two inventory enumerations have identical **content**. The host project state
/// counter is only a hint (selection and zoom advance it), so the enumeration is the truth.
/// `target` and `change` are deliberately excluded; **add any new render-related field here**.
pub(crate) fn inventory_content_matches(
    published: &std::collections::BTreeMap<String, UiTrack>,
    enumerated: &std::collections::BTreeMap<String, UiTrack>,
) -> bool {
    published.len() == enumerated.len()
        && published.iter().zip(enumerated.iter()).all(
            |((published_guid, published_track), (enumerated_guid, enumerated_track))| {
                published_guid == enumerated_guid
                    && published_track.content_matches(enumerated_track)
            },
        )
}

impl NativeHost {
    /// All queries run on the owning UI thread with per-call authorisation; having no region
    /// does not mean the track or item was deleted.
    pub(crate) fn ui_track(
        self: &Arc<Self>,
        authorized: &impl Fn() -> bool,
    ) -> Result<UiTrack, String> {
        // Host calls must run on the host thread; otherwise post there and wait (`host::marshal`).
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.ui_track(authorized))?;
        }
        if std::thread::current().id() != self.thread {
            return Err("UI inventory queried outside host thread".into());
        }
        let project = self.project(authorized)?;
        let pointer = self._interface.0 as *mut c_void;
        let table = unsafe { &**pointer.cast::<*const HostVtbl>() };
        let track = checked(authorized, || unsafe { (table.parent)(pointer, 1) })?;
        self.ui_track_at(project, track, None, None, authorized)
    }

    /// The take (pointer) this instance is **bound** to on this item; `None` for track FX or
    /// another item. Pointer equality is the only criterion (the GUID would cost a host query).
    fn bound_take_for(&self, item: *mut c_void) -> Option<usize> {
        match self.placement() {
            HostPlacement::TakeFx {
                item: bound_item,
                take,
                ..
            } if bound_item == item as usize => Some(take),
            _ => None,
        }
    }

    /// This instance's inventory scope: for track FX, this track + folder descendants + tracks
    /// it created; for take FX, **only** the item of its bound take. Falls back to track
    /// semantics when the position is unreadable (`Unbound`).
    pub(crate) fn ui_scope(
        self: &Arc<Self>,
        authorized: &impl Fn() -> bool,
        adopted: &[String],
    ) -> Result<UiScope, String> {
        let placement = self.placement();
        if let HostPlacement::TakeFx { item, track, .. } = placement {
            if !self.on_host_thread() {
                return self.on_host(|| self.ui_scope(authorized, adopted))?;
            }
            let project = self.project(authorized)?;
            let track =
                self.ui_track_at(project, track as *mut c_void, None, Some(item), authorized)?;
            return Ok(UiScope::from_tracks(vec![track], None));
        }
        self.ui_folder_tracks(authorized, adopted)
    }

    /// The FX's track plus (when it is a folder) all descendant tracks, so a folder FX does not
    /// make its group "invisible". Falls back to the single track when the folder structure is
    /// unreadable. `adopted` are GUIDs of tracks **this instance created itself** (see
    /// `DocumentSession::adopt_track`), which the folder range alone would miss.
    pub(crate) fn ui_folder_tracks(
        self: &Arc<Self>,
        authorized: &impl Fn() -> bool,
        adopted: &[String],
    ) -> Result<UiScope, String> {
        // Host calls must run on the host thread; otherwise post there and wait (`host::marshal`).
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.ui_folder_tracks(authorized, adopted))?;
        }
        let own = self.ui_track(authorized)?;
        let project = self.project(authorized)?;
        let own_guid = own.guid.clone();
        let tree = match self.folder_tree(authorized) {
            Ok(tree) => tree,
            Err(error) => {
                // Fall back to the single track: an optional enhancement must not bring down the
                // whole inventory.
                crate::log_line(&format!(
                    "[reaper-folder] track group unavailable ({error}); showing the FX track only"
                ));
                // Single-track fallback means this round is incomplete (not "the folder has one
                // track"); discard the round and retry.
                return Ok(UiScope::incomplete(format!(
                    "folder structure unavailable ({error})"
                )));
            }
        };
        let mut tracks = vec![own];
        // First incompleteness reason (I11): any unread track / item bars this round from
        // replacing the published inventory; only the first reason is kept.
        let mut incomplete: Option<String> = None;
        for node in tree.descendant_nodes(&own_guid) {
            // Parent comes from the rebuilt tree, or nested folders would flatten.
            let parent_guid = tree.parent_of(&node.guid).flatten();
            match self.ui_track_at(
                project,
                node.track as *mut c_void,
                parent_guid,
                None,
                authorized,
            ) {
                Ok(track) => tracks.push(track),
                // One unreadable descendant must not make the group vanish: record it and go on.
                Err(error) => {
                    crate::log_line(&format!(
                        "[reaper-folder] descendant {} unavailable: {error}",
                        node.guid
                    ));
                    incomplete = Some(format!("descendant {} unavailable: {error}", node.guid));
                }
            }
        }
        // Self-created tracks are not folder descendants and are added separately; a missing
        // one is skipped (the user may have deleted it), never a failure.
        for guid in adopted {
            if tracks.iter().any(|track| &track.guid == guid) {
                continue;
            }
            let Some(node) = tree.node(guid) else {
                continue;
            };
            let parent_guid = tree.parent_of(guid).flatten();
            match self.ui_track_at(
                project,
                node.track as *mut c_void,
                parent_guid,
                None,
                authorized,
            ) {
                Ok(track) => tracks.push(track),
                Err(error) => {
                    crate::log_line(&format!(
                        "[reaper-folder] adopted track {guid} unavailable: {error}"
                    ));
                    incomplete = incomplete
                        .or_else(|| Some(format!("adopted track {guid} unavailable: {error}")));
                }
            }
        }
        Ok(UiScope::from_tracks(tracks, incomplete))
    }

    /// `IP_TRACKNUMBER` of the lowest host track this instance can see (project order, hence
    /// the maximum, not the last list element); the anchor for "insert the new track after
    /// it". `None` when unreadable: the caller falls back to the project end.
    pub(crate) fn folder_anchor_order(
        self: &Arc<Self>,
        authorized: &impl Fn() -> bool,
        adopted: &[String],
    ) -> Option<i32> {
        if !self.on_host_thread() {
            return self
                .on_host(|| self.folder_anchor_order(authorized, adopted))
                .unwrap_or(None);
        }
        self.ui_folder_tracks(authorized, adopted)
            .ok()?
            .tracks
            .iter()
            .map(|track| track.order)
            .max()
    }

    /// Enumerate one track and its items; project / track come from the caller (no thread or
    /// ownership inference here).
    pub(crate) fn ui_track_at(
        self: &Arc<Self>,
        project: *mut c_void,
        track: *mut c_void,
        parent_guid: Option<String>,
        only_item: Option<usize>,
        authorized: &impl Fn() -> bool,
    ) -> Result<UiTrack, String> {
        // Host calls must run on the host thread; otherwise post there and wait (`host::marshal`).
        if std::thread::current().id() != self.thread {
            return self.on_host(|| {
                self.ui_track_at(project, track, parent_guid, only_item, authorized)
            })?;
        }
        let pointer = self._interface.0 as *mut c_void;
        let table = unsafe { &**pointer.cast::<*const HostVtbl>() };
        macro_rules! api {
            ($name:expr,$ty:ty) => {{
                let p = checked(authorized, || unsafe {
                    (table.api)(pointer, $name.as_ptr())
                })?;
                if p.is_null() {
                    return Err("REAPER UI inventory API unavailable".into());
                }
                unsafe { std::mem::transmute::<*mut c_void, $ty>(p) }
            }};
        }
        let item_count = api!(
            c"CountTrackMediaItems",
            unsafe extern "C" fn(*mut c_void) -> i32
        );
        let get_item = api!(
            c"GetTrackMediaItem",
            unsafe extern "C" fn(*mut c_void, i32) -> *mut c_void
        );
        let active_take = api!(
            c"GetActiveTake",
            unsafe extern "C" fn(*mut c_void) -> *mut c_void
        );
        let take_name = api!(
            c"GetTakeName",
            unsafe extern "C" fn(*mut c_void) -> *const c_char
        );
        let track_value = api!(c"GetMediaTrackInfo_Value", Value);
        let track_string = api!(c"GetSetMediaTrackInfo_String", Guid);
        let geometry = self.geometry.as_ref().ok_or("host geometry unavailable")?;
        let valid = |p: *mut c_void, kind: &CStr| -> Result<(), String> {
            if p.is_null()
                || !checked(authorized, || unsafe {
                    (geometry.validate)(project, p, kind.as_ptr())
                })?
            {
                return Err("invalid UI inventory object".into());
            }
            Ok(())
        };
        valid(project, c"ReaProject*")?;
        valid(track, c"MediaTrack*")?;
        let change = checked(authorized, || unsafe { (geometry.change)(project) })?;
        let read = |field: &CStr| -> Result<String, String> {
            let mut bytes = vec![0_u8; 8192];
            valid(track, c"MediaTrack*")?;
            if !checked(authorized, || unsafe {
                track_string(track, field.as_ptr(), bytes.as_mut_ptr().cast(), false)
            })? {
                return Err("track identity/name unavailable".into());
            }
            let end = bytes
                .iter()
                .position(|b| *b == 0)
                .ok_or("host track text budget exceeded")?;
            String::from_utf8(bytes[..end].to_vec()).map_err(|_| "invalid host track UTF-8".into())
        };
        let guid = read(c"GUID")?;
        if guid.len() != 38 {
            return Err("invalid host track GUID".into());
        }
        let name = read(c"P_NAME")?;
        let number = checked(authorized, || unsafe {
            track_value(track, c"IP_TRACKNUMBER".as_ptr())
        })?;
        if !number.is_finite() || number.fract() != 0. || !(0.0..=10000.0).contains(&number) {
            return Err("invalid host track number".into());
        }
        let order = number as i32;
        let count = checked(authorized, || unsafe { item_count(track) })?;
        if !(0..=10000).contains(&count) {
            return Err("UI item inventory budget exceeded".into());
        }
        let mut items = Vec::new();
        // Items skipped this round: see `UiTrack::omitted_items`.
        let mut omitted_items = 0_usize;
        for index in 0..count {
            valid(track, c"MediaTrack*")?;
            let item = checked(authorized, || unsafe { get_item(track, index) })?;
            valid(item, c"MediaItem*")?;
            // Take-FX scope: only the item bound to this instance; other items are not even read.
            if only_item.is_some_and(|only| only != item as usize) {
                continue;
            }
            // The active take is the only one that may hold ARA PCM; other takes only get metadata.
            let active = checked(authorized, || unsafe { active_take(item) })?;
            if active.is_null() {
                continue;
            }
            valid(active, c"MediaItem_Take*")?;
            let read_name = |take: *mut c_void| -> Result<String, String> {
                let p = checked(authorized, || unsafe { take_name(take) })?;
                if p.is_null() {
                    return Ok(String::new());
                }
                let value = unsafe { CStr::from_ptr(p) };
                if value.to_bytes().len() > 8192 {
                    return Err("take name budget exceeded".into());
                }
                Ok(value.to_str().map_err(|_| "invalid take UTF-8")?.to_owned())
            };
            // Not a `Result`: an unreadable geometry means this take does not exist (skipped,
            // logged, the item stays); an unreadable name degrades to an empty string plus a
            // `degraded` reason. MIDI take geometry has a lenient path
            // (`geometry_for_midi_take`).
            let read_take = |take: *mut c_void, is_active: bool| -> Option<UiTake> {
                let geometry = match self.geometry_for_take(take, authorized) {
                    Ok(geometry) => geometry,
                    // Rate-limited: revoked authorisation mid-enumeration is normal.
                    Err(reason) => {
                        hifishifter_kernel::log_limiter::emit_limited_key(
                            log::Level::Warn,
                            "reaper.inventory.take-unreadable",
                            format_args!("[host] take skipped from UI inventory: {reason}"),
                        );
                        return None;
                    }
                };
                let midi_is_midi = self.midi.as_ref().is_some_and(|api| {
                    checked(authorized, || unsafe { (api.take_is_midi)(take) }).unwrap_or(false)
                });
                // A failed MIDI read is "degraded", not "not MIDI": content keeps the last round
                // (never write back empty content as truth) and the reason goes into `degraded`.
                let (midi, midi_degraded) = match self.read_midi_take(take, &geometry, authorized) {
                    Ok(snapshot) => (snapshot, None),
                    Err(reason) => {
                        hifishifter_kernel::log_limiter::emit_limited_key(
                            log::Level::Debug,
                            "reaper.inventory.take-midi-degraded",
                            format_args!("[host] take MIDI degraded in UI inventory: {reason}"),
                        );
                        (None, Some(format!("midi: {reason}")))
                    }
                };
                // The fallback read (notes only) must announce it: controller lanes are read-only.
                if let Some(snapshot) = midi
                    .as_ref()
                    .filter(|snapshot| snapshot.read_path.write_is_lossy())
                {
                    log::debug!(
                        "[host] take MIDI read path={} (notes only): controller lanes are read-only",
                        snapshot.read_path.as_str()
                    );
                }
                let (name, name_degraded) = match read_name(take) {
                    Ok(name) => (name, None),
                    Err(reason) => {
                        hifishifter_kernel::log_limiter::emit_limited_key(
                            log::Level::Debug,
                            "reaper.inventory.take-name-degraded",
                            format_args!("[host] take name degraded in UI inventory: {reason}"),
                        );
                        (String::new(), Some(reason))
                    }
                };
                // Keep both degrade reasons: the MIDI one is handled differently (content stays
                // as last round + hint) and must not be hidden by the name one.
                let degraded = match (name_degraded, midi_degraded) {
                    (None, None) => None,
                    (Some(name), None) => Some(name),
                    (None, Some(midi)) => Some(midi),
                    (Some(name), Some(midi)) => Some(format!("{name}; {midi}")),
                };
                Some(UiTake {
                    name,
                    // Direction was already read in `geometry_for_take`; reuse it.
                    reversed: geometry.reversed,
                    geometry,
                    active: is_active,
                    midi,
                    midi_is_midi,
                    degraded,
                })
            };
            // Enumerate first, then add the active take: the host list and the active pointer
            // are not atomic, and `active_take_id` must point at a take in the set.
            let mut takes = match self.take_enum() {
                Some(api) => {
                    let total = checked(authorized, || unsafe { (api.count)(item) })?;
                    if !(0..=MAX_TAKES).contains(&total) {
                        return Err("take inventory budget exceeded".into());
                    }
                    let mut takes = Vec::with_capacity(total as usize);
                    for slot in 0..total {
                        valid(item, c"MediaItem*")?;
                        let take = checked(authorized, || unsafe { (api.at)(item, slot) })?;
                        if take.is_null() {
                            continue;
                        }
                        valid(take, c"MediaItem_Take*")?;
                        if let Some(entry) = read_take(take, take == active) {
                            takes.push((entry, take as usize));
                        }
                    }
                    takes
                }
                None => Vec::new(),
            };
            if !takes.iter().any(|(take, _)| take.active) {
                if let Some(entry) = read_take(active, true) {
                    takes.insert(0, (entry, active as usize));
                }
            }
            // The take bound to this instance: `parent(2)` under take FX; none under track FX
            // (write-back keeps using the active take).
            let bound = self.bound_take_for(item);
            let bound_index = match bound {
                Some(bound) => {
                    // Without a host enumeration interface the bound take may be missing: read it
                    // directly, never fall back to active (that targets someone else's take).
                    let position = takes.iter().position(|(_, pointer)| *pointer == bound);
                    match position {
                        Some(position) => position,
                        None => {
                            let Some(entry) = read_take(bound as *mut c_void, false) else {
                                continue;
                            };
                            takes.insert(0, (entry, bound));
                            0
                        }
                    }
                }
                None => takes.iter().position(|(take, _)| take.active).unwrap_or(0),
            };
            // Check for an empty table again: `read_take` returns `None` when unreadable, and
            // authorisation can lapse mid-enumeration, so the loop may collect no take at all.
            // Skip this item instead of failing the round (I4: enumeration never panics).
            if takes.is_empty() {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "reaper.inventory.no-take",
                    format_args!(
                        "[host] item #{index} produced no readable take this round; it is \
                         omitted from the UI inventory (host authorization changed mid-enumeration)"
                    ),
                );
                omitted_items += 1;
                continue;
            }
            // The empty table was rejected above; this is an executable invariant statement.
            debug_assert!(!takes.is_empty(), "empty take table must be skipped above");
            let Some((take_entry, take_pointer)) = takes.get(bound_index) else {
                // `bound_index` can only come from this table; out of range means contradictory
                // data this round. Skip instead of panic (I4).
                omitted_items += 1;
                continue;
            };
            let g = take_entry.geometry.clone();
            let name = take_entry.name.clone();
            let bound_take = (bound.is_some()).then(|| g.take_id.clone());
            let target = super::write::inventory_target(
                self.clone(),
                project as usize,
                track as usize,
                item as usize,
                *take_pointer,
                g.clone(),
                authorized,
            )?;
            items.push(UiItem {
                geometry: g,
                name,
                target,
                takes: takes.into_iter().map(|(take, _)| take).collect(),
                bound_take,
            });
        }
        if change != checked(authorized, || unsafe { (geometry.change)(project) })? {
            return Err("host changed during UI inventory".into());
        }
        // A count mismatch means this round is incomplete (the missing items left no trace), not
        // "the user deleted them". Take-FX scope is exempt: it enumerates only its own item.
        let readable = items.len() + omitted_items;
        // `count` is the host's i32 (the budget check above guarantees 0..=10000).
        let expected = count.max(0) as usize;
        if only_item.is_none() && readable != expected {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "reaper.inventory.count-mismatch",
                format_args!(
                    "[host] track {guid} reported {count} item(s) but only {readable} were \
                     readable; this round is published as incomplete instead of as a deletion"
                ),
            );
            omitted_items += expected.saturating_sub(readable);
        }
        let target = self.track_target(project as usize, track as usize, authorized)?;
        let has_instrument = self.track_has_instrument(track, authorized);
        let name = if name.is_empty() {
            format!("Track {order}")
        } else {
            name
        };
        Ok(UiTrack {
            id: format!("host-track-{guid}"),
            guid,
            name,
            order,
            items,
            parent_guid,
            has_instrument,
            change,
            target,
            omitted_items,
        })
    }
}

#[cfg(test)]
mod tests;
