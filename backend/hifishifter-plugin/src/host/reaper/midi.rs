//! Native REAPER MIDI item/take read and write.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/midi.md
use super::midi_time::HostMidiTimeMap;
use super::{checked, NativeHost};
use crate::host::geometry::HostClipGeometry;
use hifishifter_kernel::midi_event_table::{expression_message, MidiEvent, MidiEventTable};
use hifishifter_kernel::midi_import::MidiNoteEvent;
use hifishifter_kernel::midi_take::{ExpressionRoundTrip, MidiTakeData};
use std::ffi::{c_char, c_void};
use std::sync::Arc;

pub(super) type ActiveTake = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
pub(super) type TakeIsMidi = unsafe extern "C" fn(*mut c_void) -> bool;
pub(super) type MidiCountEvts =
    unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32, *mut i32) -> bool;
pub(super) type MidiGetNote = unsafe extern "C" fn(
    *mut c_void,
    i32,
    *mut bool,
    *mut bool,
    *mut f64,
    *mut f64,
    *mut i32,
    *mut i32,
    *mut i32,
) -> bool;
pub(super) type MidiGetAllEvts = unsafe extern "C" fn(*mut c_void, *mut c_char, *mut i32) -> bool;
pub(super) type MidiSetAllEvts = unsafe extern "C" fn(*mut c_void, *const c_char, i32) -> bool;
pub(super) type MidiGetHash = unsafe extern "C" fn(*mut c_void, bool, *mut c_char, i32) -> bool;
pub(super) type MidiProjTimeFromPpq = unsafe extern "C" fn(*mut c_void, f64) -> f64;
pub(super) type MidiPpqFromProjTime = unsafe extern "C" fn(*mut c_void, f64) -> f64;
pub(super) type MidiSort = unsafe extern "C" fn(*mut c_void);
pub(super) type CreateMidiItem =
    unsafe extern "C" fn(*mut c_void, f64, f64, *const bool) -> *mut c_void;
pub(super) type TrackFxInstrument = unsafe extern "C" fn(*mut c_void) -> i32;

/// Result of reading one host MIDI take. Two hashes with different uses (the key contract of
/// this module): `host_token` is the host's change token, `data.content_hash` is the canonical
/// blake3 CAS token; never mix them (see docs page).
pub(crate) struct MidiTakeSnapshot {
    /// Host change token; `None` = not provided (empty take / host version). Absence only
    /// disables the fast path; it does not mean "no content" (that is answered by `data`).
    pub host_token: Option<String>,
    /// Normalized content; `content_hash` is always the canonical hash (`build_midi_snapshot`).
    pub data: MidiTakeData,
    /// Which path produced this content. Decides the capability bits, not the content.
    pub read_path: MidiReadPath,
}

/// How a take's content was read. A value, not a log line: it decides whether controller lanes
/// are writable (`NotesOnly` read no CC / PB / SysEx / Meta, so a whole-table write-back would
/// delete them) and the capability bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MidiReadPath {
    /// Host event table (`MIDI_GetAllEvts`): byte-complete, lossless write-back.
    EventTable,
    /// `MIDI_GetNote` fallback: notes only, controller surface read-only (see I710).
    NotesOnly,
}

impl MidiReadPath {
    /// Whether controller events can be written back losslessly on this read path.
    pub(crate) fn expression_round_trip(self) -> ExpressionRoundTrip {
        match self {
            // Event-table write-back is byte-level: SysEx / Meta / unknown status keep via `Raw`.
            Self::EventTable => ExpressionRoundTrip::Full,
            // The fallback read no CC, so write-back writes notes only: lossy for controllers.
            Self::NotesOnly => ExpressionRoundTrip::NotesAndControllersOnly,
        }
    }

    /// Whether a whole-table write-back on this path would drop content the user cannot see.
    pub(crate) fn write_is_lossy(self) -> bool {
        matches!(self, Self::NotesOnly)
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::EventTable => "EventTable",
            Self::NotesOnly => "NotesOnly",
        }
    }
}

/// Builds a snapshot from raw reads. Pure function; the only place implementing the "two hash
/// spaces" contract. In fixed order: `normalize()` (sort / drop bad events / fix length),
/// `refresh_hash()` (always recomputed: the only source of the CAS base), `host_token` kept
/// as is and never written into `data.content_hash`.
fn build_midi_snapshot(
    mut data: MidiTakeData,
    host_token: Option<String>,
    read_path: MidiReadPath,
) -> Arc<MidiTakeSnapshot> {
    data.normalize();
    data.refresh_hash();
    Arc::new(MidiTakeSnapshot {
        host_token,
        data,
        read_path,
    })
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct MidiWriteOutcome {
    /// Empty content first writes 0 bytes; the 12-byte all-notes-off only after the host loses
    /// MIDI identity.
    pub used_empty_fallback: bool,
}

pub(super) struct MidiApi {
    pub active_take: Option<ActiveTake>,
    pub take_is_midi: TakeIsMidi,
    pub count: MidiCountEvts,
    pub get_note: MidiGetNote,
    pub get_all: MidiGetAllEvts,
    pub set_all: Option<MidiSetAllEvts>,
    pub hash: Option<MidiGetHash>,
    pub proj_time_from_ppq: MidiProjTimeFromPpq,
    pub ppq_from_proj_time: Option<MidiPpqFromProjTime>,
    pub sort: Option<MidiSort>,
    pub create_item: Option<CreateMidiItem>,
    pub track_fx_instrument: Option<TrackFxInstrument>,
}

impl MidiApi {
    pub(super) fn has_read(&self) -> bool {
        true
    }
    pub(super) fn has_write(&self) -> bool {
        self.set_all.is_some() && self.sort.is_some() && self.ppq_from_proj_time.is_some()
    }
    pub(super) fn has_create(&self) -> bool {
        self.create_item.is_some()
            && self.set_all.is_some()
            && self.sort.is_some()
            && self.active_take.is_some()
            && self.ppq_from_proj_time.is_some()
    }
}

impl NativeHost {
    /// Creates a host MIDI item and writes the take data into it. Returns the item GUID.
    pub(super) fn create_midi_item(
        self: &Arc<Self>,
        track: *mut c_void,
        start_sec: f64,
        length_sec: f64,
        data: &MidiTakeData,
        name: &str,
        authorized: &impl Fn() -> bool,
    ) -> Result<String, String> {
        if std::thread::current().id() != self.thread {
            return self.on_host(|| {
                self.create_midi_item(track, start_sec, length_sec, data, name, authorized)
            })?;
        }
        let api = self.midi.as_ref().ok_or("host MIDI API unavailable")?;
        let create = api
            .create_item
            .ok_or("host MIDI item creation unavailable")?;
        if !start_sec.is_finite() || !length_sec.is_finite() || length_sec <= 0.0 {
            return Err("invalid MIDI item geometry".into());
        }
        let item = checked(authorized, || unsafe {
            create(track, start_sec, start_sec + length_sec, std::ptr::null())
        })?;
        if item.is_null() {
            return Err("REAPER rejected MIDI item creation".into());
        }
        let active_take = api.active_take.ok_or("host active-take API unavailable")?;
        let take = checked(authorized, || unsafe { active_take(item) })?;
        if take.is_null() {
            return Err("new MIDI item has no active take".into());
        }
        // A new item's time base is the creation initial condition: shared start, rate 1.
        let map = HostMidiTimeMap::for_new_item(start_sec);
        let events = encode_events(data, &map, api, take, authorized)?;
        let _ = apply_event_table(api, take, &events, authorized)?;
        let write = self
            .write
            .as_ref()
            .ok_or("host item write API unavailable")?;
        let _ = checked(authorized, || unsafe {
            (write.set_item)(item, c"D_POSITION".as_ptr(), start_sec)
        });
        let _ = checked(authorized, || unsafe {
            (write.set_item)(item, c"D_LENGTH".as_ptr(), length_sec)
        });
        if !name.is_empty() {
            let mut bytes = name.as_bytes().to_vec();
            bytes.push(0);
            let _ = checked(authorized, || unsafe {
                (write.set_take_string)(take, c"P_NAME".as_ptr(), bytes.as_mut_ptr().cast(), true)
            });
        }
        item_guid(self, item, authorized)
    }

    /// Overwrites an existing take's MIDI data; the caller owns undo block and manifest refresh.
    pub(super) fn write_midi_take(
        &self,
        take: *mut c_void,
        geometry: &HostClipGeometry,
        data: &MidiTakeData,
        authorized: &impl Fn() -> bool,
    ) -> Result<MidiWriteOutcome, String> {
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.write_midi_take(take, geometry, data, authorized))?;
        }
        let api = self.midi.as_ref().ok_or("host MIDI API unavailable")?;
        let map = HostMidiTimeMap::for_take(geometry);
        let events = encode_events(data, &map, api, take, authorized)?;
        apply_event_table(api, take, &events, authorized)
    }
}

/// Writes the event table, sorts, and checks the take is still a MIDI take. Empty content writes
/// 0 bytes first; the 12-byte fallback only when the host really loses MIDI identity (and it is
/// read back and checked).
fn apply_event_table(
    api: &MidiApi,
    take: *mut c_void,
    events: &[u8],
    authorized: &impl Fn() -> bool,
) -> Result<MidiWriteOutcome, String> {
    let set_all = api.set_all.ok_or("host MIDI write unavailable")?;
    let sort = api.sort.ok_or("host MIDI sort unavailable")?;
    let mut used_empty_fallback = false;
    let mut accepted = checked(authorized, || unsafe {
        set_all(take, events.as_ptr().cast(), events.len() as i32)
    })?;
    if !accepted && events.is_empty() {
        let fallback = all_notes_off_table();
        accepted = checked(authorized, || unsafe {
            set_all(take, fallback.as_ptr().cast(), fallback.len() as i32)
        })?;
        used_empty_fallback = true;
    }
    if !accepted {
        return Err("REAPER rejected MIDI event write".into());
    }
    checked(authorized, || unsafe { sort(take) })?;
    if checked(authorized, || unsafe { (api.take_is_midi)(take) }).unwrap_or(false) {
        return Ok(MidiWriteOutcome {
            used_empty_fallback,
        });
    }
    if events.is_empty() && !used_empty_fallback {
        let fallback = all_notes_off_table();
        if checked(authorized, || unsafe {
            set_all(take, fallback.as_ptr().cast(), fallback.len() as i32)
        })? {
            checked(authorized, || unsafe { sort(take) })?;
            if checked(authorized, || unsafe { (api.take_is_midi)(take) }).unwrap_or(false) {
                log::warn!(
                    "[midi] empty take lost its MIDI identity; kept it alive with the 12-byte fallback"
                );
                return Ok(MidiWriteOutcome {
                    used_empty_fallback: true,
                });
            }
        }
    }
    Err(if events.is_empty() {
        "midi_take_lost_after_empty_write".into()
    } else {
        "midi_take_lost_after_write".into()
    })
}

/// Minimal valid 12-byte event table: an all-notes-off at tick 0.
fn all_notes_off_table() -> Vec<u8> {
    let mut out = Vec::with_capacity(12);
    out.extend_from_slice(&0i32.to_le_bytes());
    out.push(0);
    out.extend_from_slice(&3i32.to_le_bytes());
    out.extend_from_slice(&[0xB0, 123, 0]);
    out
}

/// Encodes a take's content as a `MIDI_SetAllEvts` event table. `map` is the single place that
/// converts time; this function only calls the host for "project seconds -> take tick" and never
/// multiplies or divides by a constant (see `midi_time`).
fn encode_events(
    data: &MidiTakeData,
    map: &HostMidiTimeMap,
    api: &MidiApi,
    take: *mut c_void,
    authorized: &impl Fn() -> bool,
) -> Result<Vec<u8>, String> {
    let ppq = api
        .ppq_from_proj_time
        .ok_or("host MIDI time conversion unavailable")?;
    let mut events = Vec::new();
    let tick_for = |time_sec: f64| -> i64 {
        let project = map.project_sec(time_sec);
        let absolute = checked(authorized, || unsafe { ppq(take, project) }).unwrap_or(0.0);
        absolute.round().max(0.0) as i64
    };
    for note in &data.notes {
        if note.velocity == 0 || note.end_sec <= note.start_sec {
            continue;
        }
        let channel = note.channel.min(15);
        let key = note.note.round().clamp(0.0, 127.0) as u8;
        // Mute is flags bit 2. Muted notes must stay in the table or unmuting cannot find them.
        let flags = if note.muted { 2 } else { 0 };
        events.push(MidiEvent::new(
            tick_for(note.start_sec),
            flags,
            vec![0x90 | channel, key, note.velocity.min(127)],
        ));
        events.push(MidiEvent::new(
            tick_for(note.end_sec),
            flags,
            vec![0x80 | channel, key, note.release_velocity.min(127)],
        ));
    }
    for event in &data.expression {
        let Some(message) = expression_message(&event.kind) else {
            continue;
        };
        if message.is_empty() {
            continue;
        }
        events.push(MidiEvent::new(tick_for(event.time_sec), 0, message));
    }
    MidiEventTable::new(events).encode()
}

fn item_guid(
    host: &NativeHost,
    item: *mut c_void,
    authorized: &impl Fn() -> bool,
) -> Result<String, String> {
    let geometry = host.geometry.as_ref().ok_or("host geometry unavailable")?;
    let mut bytes = [0u8; 64];
    if !checked(authorized, || unsafe {
        (geometry.item_guid)(item, c"GUID".as_ptr(), bytes.as_mut_ptr().cast(), false)
    })? {
        return Err("REAPER item GUID unavailable".into());
    }
    if bytes[38] != 0 || bytes[0] != b'{' || bytes[37] != b'}' {
        return Err("invalid REAPER item GUID".into());
    }
    Ok(String::from_utf8_lossy(&bytes[..38]).into_owned())
}

impl NativeHost {
    /// Reads a take's MIDI content: `Ok(None)` = not MIDI / no host MIDI API (the only legal
    /// absence); `Ok(Some(_))` = read, possibly empty; `Err` = the host says MIDI but the read
    /// failed. Empty is a value, not a failure (`workspace` treats `None` as "keep last content").
    pub(super) fn read_midi_take(
        &self,
        take: *mut c_void,
        geometry: &HostClipGeometry,
        authorized: &impl Fn() -> bool,
    ) -> Result<Option<Arc<MidiTakeSnapshot>>, String> {
        if std::thread::current().id() != self.thread {
            return self.on_host(|| self.read_midi_take(take, geometry, authorized))?;
        }
        let Some(api) = self.midi.as_ref() else {
            // Host without the MIDI extension: this take is not MIDI for us. Not an error.
            return Ok(None);
        };
        if take.is_null()
            || !checked(authorized, || unsafe { (api.take_is_midi)(take) }).unwrap_or(false)
        {
            return Ok(None);
        }
        // Read and write share one time-base type: a take has a single conversion.
        let map = HostMidiTimeMap::for_take(geometry);
        let tick_to_sec = |tick: i64| -> Option<f64> {
            let project = checked(authorized, || unsafe {
                (api.proj_time_from_ppq)(take, tick as f64)
            })
            .ok()?;
            let source = map.source_sec(project);
            (source.is_finite() && source >= 0.0).then_some(source)
        };
        /*
         * 【事件表是唯一权威】`MIDI_CountEvts` 对空 take 会返回 false，而同一
         * take 在 ReaScript 里返回 true/n=0。拿它当“空/非空”的判据，就会把
         * “空”读成“坏”。这里先读事件表；只有事件表**被宿主拒绝**时才用 count
         * 做交叉校验，而且只有 count 明确说“有内容”时才降级。
         */
        let (data, read_path) = match read_all_events(api, take, authorized)? {
            EventTableRead::Table(bytes) => {
                if bytes.is_empty() {
                    // Empty is a value (D10) but must agree with the count: an empty table with
                    // events counted is a real fault, not empty, or the next write-back deletes
                    // content the user cannot see.
                    ensure_the_empty_table_is_trustworthy(read_counts(api, take, authorized))?;
                }
                let mut table = MidiEventTable::decode(&bytes)?;
                strip_host_all_notes_off(&mut table);
                log::debug!(
                    "[midi] event table read path={} bytes={} events={}",
                    MidiReadPath::EventTable.as_str(),
                    bytes.len(),
                    table.events.len(),
                );
                (
                    midi_take_data(
                        table.notes(tick_to_sec),
                        table.expression(tick_to_sec),
                        geometry,
                    ),
                    MidiReadPath::EventTable,
                )
            }
            EventTableRead::Rejected(reason) => {
                let counts = read_counts(api, take, authorized);
                match degrade_without_an_event_table(counts) {
                    DegradeWithoutTable::Empty => {
                        // Count unreadable or explicitly empty: empty is the only answer.
                        log::debug!("[midi] event table rejected ({reason}); treating as empty");
                        (
                            midi_take_data(Vec::new(), Vec::new(), geometry),
                            MidiReadPath::EventTable,
                        )
                    }
                    DegradeWithoutTable::NotesOnly => {
                        /*
                         * 【兜底必须自报家门】`MIDI_GetNote` 只给音符：CC / PB /
                         * SysEx / Meta 一条都读不到。此时能力位必须降级（I710），
                         * 否则前端会以为控制器行可写，而整表写回会把它们删掉。
                         */
                        let notes = counts.map(|counts| counts.notes).unwrap_or(0);
                        log::debug!(
                            "[midi] event table rejected ({reason}); falling back to MIDI_GetNote ({notes} notes, controller lanes read-only)"
                        );
                        (
                            midi_take_data(
                                read_notes_from_count(api, take, &map, notes, authorized)?,
                                Vec::new(),
                                geometry,
                            ),
                            MidiReadPath::NotesOnly,
                        )
                    }
                }
            }
        };
        let host_token = read_hash(api, take, authorized);
        Ok(Some(build_midi_snapshot(data, host_token, read_path)))
    }

    pub(crate) fn can_read_midi(&self) -> bool {
        self.midi.as_ref().is_some_and(MidiApi::has_read)
    }

    pub(crate) fn can_create_midi(&self) -> bool {
        self.midi.as_ref().is_some_and(MidiApi::has_create)
    }

    pub(crate) fn can_write_midi(&self) -> bool {
        self.midi.as_ref().is_some_and(MidiApi::has_write)
    }

    /// Whether the track has a VSTi; decides the default audition switch of a new MIDI take.
    #[allow(dead_code)]
    pub(super) fn track_has_instrument(
        &self,
        track: *mut c_void,
        authorized: &impl Fn() -> bool,
    ) -> bool {
        let Some(api) = self.midi.as_ref() else {
            return false;
        };
        let Some(fx) = api.track_fx_instrument else {
            return false;
        };
        checked(authorized, || unsafe { fx(track) >= 0 }).unwrap_or(false)
    }
}

fn read_hash(api: &MidiApi, take: *mut c_void, authorized: &impl Fn() -> bool) -> Option<String> {
    let hash = api.hash?;
    let mut buf = vec![0u8; 256];
    let ok = checked(authorized, || unsafe {
        hash(take, true, buf.as_mut_ptr().cast(), buf.len() as i32)
    })
    .unwrap_or(false);
    if !ok {
        return None;
    }
    let end = buf.iter().position(|byte| *byte == 0).unwrap_or(buf.len());
    Some(String::from_utf8_lossy(&buf[..end]).into_owned())
}

/// Bytes requested on the first event-table read: 64 KiB is about 5000 three-byte events;
/// larger takes grow once (cap: `MAX_EVENT_TABLE_BYTES`).
const INITIAL_EVENT_TABLE_BYTES: usize = 64 * 1024;

/// Hard cap of the event table; above it the host's number cannot be real (an out-of-bounds copy
/// would crash).
const MAX_EVENT_TABLE_BYTES: usize = 16 * 1024 * 1024;

/// Outcome of one event-table read: "host gave bytes" (possibly 0, a truly empty table) versus
/// "host rejected the read" (needs the fallback); a single `Err` would make an empty take a fault.
#[derive(Debug)]
enum EventTableRead {
    Table(Vec<u8>),
    /// The host rejected the read (not this take's MIDI source, or the buffer is still too small).
    Rejected(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MidiEventCounts {
    notes: i32,
    controllers: i32,
    text: i32,
}

impl MidiEventCounts {
    fn is_empty(self) -> bool {
        self.notes == 0 && self.controllers == 0 && self.text == 0
    }
}

fn read_counts(
    api: &MidiApi,
    take: *mut c_void,
    authorized: &impl Fn() -> bool,
) -> Option<MidiEventCounts> {
    let mut notes = 0i32;
    let mut controllers = 0i32;
    let mut text = 0i32;
    let ok = checked(authorized, || unsafe {
        (api.count)(take, &mut notes, &mut controllers, &mut text)
    })
    .unwrap_or(false);
    ok.then_some(MidiEventCounts {
        notes,
        controllers,
        text,
    })
}

/// An empty table must agree with the count (pure function). Worth one host call: without it
/// "read empty" and "read broken" are indistinguishable and a silent failure would show an empty
/// canvas, then the next write-back would delete the user's hidden notes forever.
fn ensure_the_empty_table_is_trustworthy(counts: Option<MidiEventCounts>) -> Result<(), String> {
    let Some(counts) = counts else {
        // Count unreadable: empty is the only answer (D10). That is the shape of an empty take:
        // `MIDI_CountEvts` returns false and the event table returns 0 bytes.
        return Ok(());
    };
    if counts.is_empty() {
        return Ok(());
    }
    Err(format!(
        "host_midi_events_empty_but_counted: event table is empty but MIDI_CountEvts reports {} notes / {} controllers / {} text events",
        counts.notes, counts.controllers, counts.text
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DegradeWithoutTable {
    /// No evidence of content => empty is the answer; capability bits unchanged.
    Empty,
    /// The count says notes exist => read notes only; controller surface read-only (I710).
    NotesOnly,
}

/// Verdict without an event table (pure function). An unreadable count counts as empty because
/// REAPER returns false for `MIDI_CountEvts` on an empty take; calling it a fault makes a take
/// impossible to empty.
fn degrade_without_an_event_table(counts: Option<MidiEventCounts>) -> DegradeWithoutTable {
    match counts {
        Some(counts) if !counts.is_empty() => DegradeWithoutTable::NotesOnly,
        _ => DegradeWithoutTable::Empty,
    }
}

/// Reads a take's event table. Never issue a NULL size query: `MIDI_GetAllEvts(take, NULL,
/// &size)` returns false by design (see docs page); pass a buffer and grow it to the size the
/// host writes back to `*bufsz` (cap `MAX_EVENT_TABLE_BYTES`).
fn read_all_events(
    api: &MidiApi,
    take: *mut c_void,
    authorized: &impl Fn() -> bool,
) -> Result<EventTableRead, String> {
    let get = api.get_all;
    let mut capacity = INITIAL_EVENT_TABLE_BYTES;
    loop {
        let mut buf = vec![0u8; capacity];
        let mut written = capacity as i32;
        let ok = checked(authorized, || unsafe {
            get(take, buf.as_mut_ptr().cast(), &mut written)
        })?;
        if ok {
            if written < 0 {
                return Err(format!("host MIDI event table wrote {written} bytes"));
            }
            let written = written as usize;
            if written > capacity {
                // The host says "success" but claims more bytes than the buffer: using it as
                // content would overrun.
                return Err(format!("host MIDI event table wrote {written} bytes"));
            }
            buf.truncate(written);
            return Ok(EventTableRead::Table(buf));
        }
        // Host rejected: either the buffer is too small or this take has no event table.
        let needed = written.max(0) as usize;
        if needed > capacity {
            if needed > MAX_EVENT_TABLE_BYTES {
                return Err(format!(
                    "host MIDI event table needs {needed} bytes (limit {MAX_EVENT_TABLE_BYTES})"
                ));
            }
            capacity = needed;
            continue;
        }
        return Ok(EventTableRead::Rejected(format!(
            "host MIDI event table rejected the read (needed {needed} of {capacity} bytes)"
        )));
    }
}

/// Reads notes via `MIDI_GetNote`; only the cross-check path when the event table is unreadable.
fn read_notes_from_count(
    api: &MidiApi,
    take: *mut c_void,
    map: &HostMidiTimeMap,
    notes_budget: i32,
    authorized: &impl Fn() -> bool,
) -> Result<Vec<MidiNoteEvent>, String> {
    if !(0..=500_000).contains(&notes_budget) {
        return Err(format!(
            "host MIDI event budget exceeded: {notes_budget} notes"
        ));
    }
    let mut notes = Vec::with_capacity(notes_budget as usize);
    let mut diagnostics = Vec::new();
    for index in 0..notes_budget {
        let mut selected = false;
        let mut muted = false;
        let mut start_ppq = 0.0;
        let mut end_ppq = 0.0;
        let mut channel = 0i32;
        let mut pitch = 0i32;
        let mut velocity = 0i32;
        let ok = checked(authorized, || unsafe {
            (api.get_note)(
                take,
                index,
                &mut selected,
                &mut muted,
                &mut start_ppq,
                &mut end_ppq,
                &mut channel,
                &mut pitch,
                &mut velocity,
            )
        })
        .unwrap_or(false);
        if !ok {
            diagnostics.push(format!("note {index} unreadable"));
            continue;
        }
        let project_start = checked(authorized, || unsafe {
            (api.proj_time_from_ppq)(take, start_ppq)
        })
        .unwrap_or(0.0);
        let project_end = checked(authorized, || unsafe {
            (api.proj_time_from_ppq)(take, end_ppq)
        })
        .unwrap_or(project_start);
        let start_sec = map.source_sec(project_start);
        let end_sec = map.source_sec(project_end);
        if end_sec <= start_sec || !start_sec.is_finite() || !end_sec.is_finite() {
            continue;
        }
        notes.push(MidiNoteEvent {
            start_sec,
            end_sec,
            note: pitch.clamp(0, 127) as f32,
            velocity: velocity.clamp(0, 127) as u8,
            channel: channel.clamp(0, 15) as u8,
            muted,
            release_velocity: 0,
        });
    }
    if !diagnostics.is_empty() {
        log::debug!("[midi] host take diagnostics: {:?}", diagnostics);
    }
    Ok(notes)
}

/// Drops the all-notes-off REAPER appends to every MIDI source (only the last one; see docs page).
fn strip_host_all_notes_off(table: &mut MidiEventTable) {
    let is_host_marker = table.events.last().is_some_and(|event| {
        event.message.len() == 3
            && event.message[0] & 0xF0 == 0xB0
            && event.message[1] == 123
            && event.message[2] == 0
    });
    if is_host_marker {
        table.events.pop();
    }
}

fn midi_take_data(
    notes: Vec<MidiNoteEvent>,
    expression: Vec<hifishifter_kernel::midi_take::MidiExpressionEvent>,
    geometry: &HostClipGeometry,
) -> MidiTakeData {
    MidiTakeData {
        pitch_source: hifishifter_kernel::midi_take::PitchSourceState::default(),
        pitch_target: hifishifter_kernel::midi_take::PitchSourceTarget::default(),
        legacy_role: None,
        legacy_pitch_reference: None,
        notes,
        expression,
        // Source length may be 0 (REAPER often reports 0 for MIDI sources), which makes the
        // content length 0 (unknown loop period, meaningless crop window). Fall back to the
        // source-domain length the item consumes (duration x rate).
        length_sec: geometry
            .source_length_sec
            .filter(|length| length.is_finite() && *length > 0.0)
            .unwrap_or_else(|| geometry.duration_sec * geometry.play_rate_signed.abs().max(1e-6))
            .max(0.0),
        source_bpm: 0.0,
        ticks_per_beat: 0,
        pitch_bend_ranges: hifishifter_kernel::midi_take::default_pitch_bend_ranges(),
        tempo_map: Vec::new(),
        time_signatures: Vec::new(),
        key_signatures: Vec::new(),
        name: String::new(),
        source_path: String::new(),
        content_hash: String::new(),
        preview: Default::default(),
    }
}

#[cfg(test)]
mod snapshot_tests;

/// The host-appended all-notes-off is not user content. Regression: the old read path projected
/// the trailing `B0 7B 00` as `ControlChange { controller: 123 }`, so an emptied take kept a
/// controller point nobody drew.
#[test]
fn the_hosts_trailing_all_notes_off_is_not_user_content() {
    let mut table = MidiEventTable::new(vec![
        MidiEvent::new(0, 0, vec![0x90, 60, 100]),
        MidiEvent::new(960, 0, vec![0x80, 60, 0]),
        MidiEvent::new(960, 0, vec![0xB0, 123, 0]),
    ]);
    strip_host_all_notes_off(&mut table);
    assert_eq!(table.events.len(), 2);
    assert!(table
        .expression(|tick| Some(tick as f64 / 960.0))
        .is_empty());
}

/// A CC123 the user wrote in the middle must be kept (only the trailing one is the host marker).
#[test]
fn a_user_cc123_in_the_middle_survives() {
    let mut table = MidiEventTable::new(vec![
        MidiEvent::new(100, 0, vec![0xB0, 123, 0]),
        MidiEvent::new(960, 0, vec![0x80, 60, 0]),
    ]);
    strip_host_all_notes_off(&mut table);
    assert_eq!(table.events.len(), 2);
}

#[test]
fn stripping_an_empty_table_is_a_no_op() {
    let mut table = MidiEventTable::new(Vec::new());
    strip_host_all_notes_off(&mut table);
    assert!(table.is_empty());
}

#[cfg(test)]
mod encode_tests;

#[cfg(test)]
mod read_tests;
