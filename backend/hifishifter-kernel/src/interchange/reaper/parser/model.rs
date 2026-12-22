//! RPP intermediate data model: projects, tracks, items, takes, sources, envelopes, tempo
//! envelopes and stretch markers, plus the take-envelope `u` domain conversion.

use std::path::Path;

// ─── data structures ───

#[derive(Debug, Clone, Default)]
pub struct ReaperData {
    pub tracks: Vec<ReaperTrack>,
    pub is_track_data: bool,
    pub tempo_envelope: Option<ReaperTempoEnvelope>,
    /// Project BPM and time signature (parsed from the TEMPO line).
    pub tempo: Option<ReaperTempo>,
    /// Track offset of each track relative to the first track (accumulated from TRACKSKIP).
    /// Same length as tracks; tracks[0] is always 0.
    pub track_offsets: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct ReaperTempo {
    /// Project BPM value
    pub bpm: f64,
    /// Beats per bar (time signature numerator)
    pub beats_per_bar: u32,
    /// Base note (4 = quarter note, 8 = eighth note, ...)
    pub beat_note: u32,
}

#[derive(Debug, Clone)]
pub struct ReaperTrack {
    pub items: Vec<ReaperItem>,
    pub name: String,
    pub vol_pan: Vec<f64>,   // [vol, pan, ...]
    pub mute_solo: Vec<i32>, // [mute, solo, ...]
    pub iphase: bool,
    pub envelopes: Vec<ReaperEnvelope>,
    /// ISBUS parameters: [type, delta]; delta is the depth change of the next track (for example
    /// ISBUS 1 1: next track depth +1, a child track; ISBUS 2 -1: -1).
    pub isbus: Vec<i32>,
}

impl Default for ReaperTrack {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            name: String::new(),
            vol_pan: vec![1.0, 0.0, -1.0, -1.0, 1.0],
            mute_solo: vec![0, 0, 0],
            iphase: false,
            envelopes: Vec::new(),
            isbus: vec![0, 0],
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReaperItem {
    pub position: f64,
    pub snap_offs: f64,
    pub length: f64,
    pub is_loop: bool,
    /// Whether the ITEM block explicitly writes a `LOOP n` line. When missing (very old versions /
    /// third-party generators) the importer falls back to the "enable loop for new audio blocks"
    /// setting instead of hard-coding false.
    pub has_loop_token: bool,
    pub all_takes: bool,
    pub fade_in: Vec<f64>,
    pub fade_out: Vec<f64>,
    pub mute: Vec<i32>,
    pub selected: bool,
    pub takes: Vec<ReaperTake>,
    // Properties of the first take (the item is an implicit take). ITEM-level envelope blocks
    // (PITCHENV/VOLENV/...) belong to the default take and go to `default_take.envelopes`.
    pub default_take: ReaperTake,
    pub stretch_markers: Vec<ReaperStretchMarker>,
    pub group_id: Option<i32>,
    /// Dual time base QN values (the native clipboard writes `POSITION <sec> <qn>` /
    /// `LENGTH <sec> <qn>`, QN by tempo map integral). None = single-value form (fallback when QN
    /// is unknown; REAPER still parses seconds).
    pub position_qn: Option<f64>,
    pub length_qn: Option<f64>,
}

impl Default for ReaperItem {
    fn default() -> Self {
        Self {
            position: 0.0,
            snap_offs: 0.0,
            length: 0.0,
            is_loop: false,
            has_loop_token: false,
            all_takes: false,
            fade_in: vec![0.0; 7],
            fade_out: vec![0.0; 7],
            mute: vec![0, 0],
            selected: false,
            takes: Vec::new(),
            default_take: ReaperTake::default(),
            stretch_markers: Vec::new(),
            group_id: None,
            position_qn: None,
            length_qn: None,
        }
    }
}

impl ReaperItem {
    /// Returns the active take: the default take when there is no explicit take; otherwise the
    /// selected one first, else the default take if it has a source, else the first explicit take.
    pub fn active_take(&self) -> &ReaperTake {
        for take in &self.takes {
            if take.selected {
                return take;
            }
        }
        if self.default_take.source.is_some() {
            return &self.default_take;
        }
        // Fallback matches reaper_active_take_index: without a source on the default take prefer
        // the first explicit take with a source, then the first explicit take.
        if let Some(first_sourced) = self.takes.iter().find(|t| t.source.is_some()) {
            return first_sourced;
        }
        if let Some(first_take) = self.takes.first() {
            return first_take;
        }
        &self.default_take
    }

    /// Returns the active take's envelope list, with the same selection rule as `active_take()`.
    pub fn active_take_envelopes(&self) -> &[ReaperEnvelope] {
        self.active_take().envelopes.as_slice()
    }
}

#[derive(Debug, Clone)]
pub struct ReaperTake {
    pub selected: bool,
    pub name: String,
    pub vol_pan: Vec<f64>, // [vol, pan, gainTrim, ...]
    pub fade_in: Vec<f64>,
    pub fade_out: Vec<f64>,
    pub s_offs: f64,
    pub play_rate: Vec<f64>, // [rate, preserve, pitch, method, ...]
    pub chan_mode: i32,
    pub source: Option<ReaperSource>,
    /// Envelopes of this take (PITCHENV / VOLENV / PANENV / MUTEENV), always stored on the take
    /// they belong to (ITEM-level blocks belong to the default take).
    pub envelopes: Vec<ReaperEnvelope>,
}

impl Default for ReaperTake {
    fn default() -> Self {
        Self {
            selected: false,
            name: String::new(),
            vol_pan: vec![1.0, 0.0, 1.0, -1.0],
            fade_in: vec![0.0; 7],
            fade_out: vec![0.0; 7],
            s_offs: 0.0,
            play_rate: vec![1.0, 1.0, 0.0, -1.0, 0.0, 0.0025],
            chan_mode: 0,
            source: None,
            envelopes: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ReaperSource {
    pub source_type: String,
    pub file_path: String,
    /// `MODE` value of a REAPER SECTION SOURCE: a bit field (bit 0 = section bounds invalid, bit 1
    /// = reverse; `MODE 1` is a forward whole-media section). To judge the direction use
    /// `crate::take_geometry::section_mode_reversed`.
    pub section_mode: i32,
    /// Start of the REAPER SECTION SOURCE (seconds).
    pub section_start_sec: Option<f64>,
    /// Length of the REAPER SECTION SOURCE (seconds).
    pub section_length_sec: Option<f64>,
    file_path_full: Option<String>,
    /// MIDI source data (filled only when source_type == "MIDI")
    pub midi_source: Option<ReaperMidiSourceData>,
}

impl ReaperSource {
    /// Empty source; equal to `Default` (every field empty, zero or `None`).
    pub fn new() -> Self {
        Self::default()
    }

    pub fn resolved_path(&self) -> &str {
        if let Some(ref full) = self.file_path_full {
            if Path::new(full).exists() {
                return full;
            }
        }
        &self.file_path
    }

    pub fn update_full_path(&mut self, folder: &Path) {
        if self.file_path.is_empty() {
            return;
        }
        let joined = folder.join(&self.file_path);
        if joined.exists() {
            self.file_path_full = Some(joined.to_string_lossy().to_string());
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReaperMidiEvent {
    pub tick_offset: u64,
    pub status: u8,
    pub data1: u8,
    pub data2: u8,
}

#[derive(Debug, Clone)]
pub struct ReaperIgnTempo {
    /// true = use its own BPM instead of the project BPM
    pub ignore_project: bool,
    pub tempo: f64,
    pub beats: u32,
    pub beat_note: u32,
}

#[derive(Debug, Clone)]
pub struct ReaperMidiSourceData {
    pub ticks_per_qn: u32,
    pub events: Vec<ReaperMidiEvent>,
    pub igntempo: Option<ReaperIgnTempo>,
}

#[derive(Debug, Clone)]
pub struct ReaperStretchMarker {
    pub offset: f64,
    pub position: f64,
    pub velocity_change: f64,
}

#[derive(Debug, Clone)]
pub struct ReaperStretchSegment {
    /// Segment start, take media time (item time x take play rate, item start is 0).
    pub offset_start: f64,
    /// Segment end, take media time.
    pub offset_end: f64,
    /// Source media position at the segment start (original media coordinates, start <= end; a
    /// reversed take is already mirrored, so the source position decreases from end to start).
    pub src_start: f64,
    /// Source media position at the segment end (original media coordinates).
    pub src_end: f64,
    pub velocity_start: f64,
    pub velocity_end: f64,
}

impl ReaperStretchSegment {
    pub fn offset_length(&self) -> f64 {
        self.offset_end - self.offset_start
    }

    pub fn velocity_average(&self) -> f64 {
        (self.velocity_start + self.velocity_end) / 2.0
    }
}

/// Expands REAPER stretch markers into segment source mappings covering the whole item window.
///
/// All markers (inside the window or not) are mapping anchors; reversed takes mirror each
/// segment's source window with `media_length_sec`. Returns an empty table when there are no
/// markers, the item length is not positive, or a reversed take lacks the media duration; the
/// caller then falls back to the single clip path. See the design notes.
pub fn stretch_segments_full_cover(
    markers: &[ReaperStretchMarker],
    s_offs: f64,
    play_rate: f64,
    item_length: f64,
    media_length_sec: Option<f64>,
    reversed: bool,
) -> Vec<ReaperStretchSegment> {
    if markers.is_empty() {
        return Vec::new();
    }
    let u_end = item_length * play_rate;
    if !u_end.is_finite() || u_end <= 1e-9 {
        return Vec::new();
    }

    // Mirroring the source window of a reversed take (s to length - s) needs the media length.
    let media_length_sec = if reversed {
        match media_length_sec {
            Some(len) if len.is_finite() && len > 0.0 => Some(len),
            _ => return Vec::new(),
        }
    } else {
        None
    };

    // Anchors (take media time, take source position, rate change coefficient) sorted by time;
    // markers outside the window are kept. All geometry is computed in the take source coordinate
    // system (monotonic in u) and mirrored only on output.
    let mut ordered: Vec<&ReaperStretchMarker> = markers.iter().collect();
    ordered.sort_by(|a, b| {
        a.offset
            .partial_cmp(&b.offset)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut anchors: Vec<(f64, f64, f64)> = Vec::with_capacity(ordered.len() + 1);
    for marker in ordered {
        if !marker.offset.is_finite() || !marker.position.is_finite() {
            continue;
        }
        if anchors
            .last()
            .is_some_and(|last: &(f64, f64, f64)| (last.0 - marker.offset).abs() <= 1e-9)
        {
            continue;
        }
        anchors.push((marker.offset, marker.position, marker.velocity_change));
    }
    if anchors.is_empty() {
        return Vec::new();
    }

    // Implicit anchor at the item start: only when the first marker is after the window start.
    if anchors[0].0 > 1e-9 {
        anchors.insert(0, (0.0, s_offs, 0.0));
    }

    // Output: forward takes use stored coordinates; reversed takes mirror the segment source window
    // back to original media coordinates. The rate ramp is coordinate independent.
    let emit = |offset_start: f64,
                offset_end: f64,
                s_lo: f64,
                s_hi: f64,
                velocity_start: f64,
                velocity_end: f64| {
        if !reversed {
            ReaperStretchSegment {
                offset_start,
                offset_end,
                src_start: s_lo,
                src_end: s_hi,
                velocity_start,
                velocity_end,
            }
        } else {
            let len = media_length_sec.unwrap_or(0.0);
            ReaperStretchSegment {
                offset_start,
                offset_end,
                src_start: len - s_hi,
                src_end: len - s_lo,
                velocity_start,
                velocity_end,
            }
        }
    };

    let mut segments = Vec::with_capacity(anchors.len());
    for pair in anchors.windows(2) {
        let (u_a, s_a, vc_a) = pair[0];
        let (u_b, s_b, _) = pair[1];
        let du = u_b - u_a;
        if du <= 1e-9 {
            continue;
        }
        let lo = u_a.max(0.0);
        let hi = u_b.min(u_end);
        if hi - lo <= 1e-9 {
            continue;
        }
        let rate = (s_b - s_a) / du;
        if !rate.is_finite() {
            continue;
        }
        let s_lo = s_a + rate * (lo - u_a);
        let s_hi = s_a + rate * (hi - u_a);
        segments.push(emit(
            lo,
            hi,
            s_lo,
            s_hi,
            rate * (1.0 - vc_a),
            rate * (1.0 + vc_a),
        ));
    }

    // After the last anchor and before the window end: base rate (slope 1) extrapolation.
    let last = anchors[anchors.len() - 1];
    if u_end - last.0 > 1e-9 {
        let lo = last.0.max(0.0);
        let s_lo = last.1 + (lo - last.0);
        let s_hi = last.1 + (u_end - last.0);
        segments.push(emit(lo, u_end, s_lo, s_hi, 1.0, 1.0));
    }

    segments
}

#[derive(Debug, Clone)]
pub struct ReaperEnvelope {
    pub env_type: String,
    pub act: Vec<i32>,
    pub seg_range: Option<Vec<f64>>,
    pub points: Vec<Vec<f64>>,
    /// `DEFSHAPE <shape> <pitchEnvRange> <snap>` original values (kept on parse, written back on
    /// export). For PITCHENV field 2 is the display range (default -1 = follow the global
    /// preference); export writes a larger range from the real maximum offset.
    pub def_shape: Option<Vec<f64>>,
}

impl Default for ReaperEnvelope {
    fn default() -> Self {
        Self {
            env_type: String::new(),
            act: vec![1, -1],
            seg_range: None,
            points: Vec::new(),
            def_shape: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReaperTempoEnvelopePoint {
    /// Position (seconds, time anchored).
    pub position_sec: f64,
    /// BPM.
    pub bpm: f64,
    /// Change shape: 1 = step (square), 0 = linear ramp to the next point.
    pub shape: i32,
    /// Time signature numerator (Some when time signature info exists).
    pub numerator: Option<u32>,
    /// Time signature denominator (Some when time signature info exists).
    pub denominator: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct ReaperTempoEnvelope {
    pub points: Vec<ReaperTempoEnvelopePoint>,
}

/// Parses the time signature packed in the 4th value (slowcurv) of a TEMPOENVEX `PT` line:
/// `denom_base * 1000 + (num_base + num - 1)`; the base tables are in the design notes.
/// See https://wiki.cockos.com/wiki/index.php/RPR_GetSetEnvelopeState
pub(super) fn parse_tempo_env_time_signature(slow_curv: f64) -> Option<(u32, u32)> {
    let value = slow_curv.round() as i64;
    if value <= 0 {
        return None;
    }
    const DENOM_BASES: &[(i64, u32)] = &[
        (8388, 128),
        (4194, 64),
        (2097, 32),
        (1048, 16),
        (524, 8),
        (262, 4),
        (131, 2),
        (65, 1),
    ];
    const NUM_BASES: &[(i64, i64)] = &[
        (8388, 609),
        (4194, 305),
        (2097, 153),
        (1048, 577),
        (524, 289),
        (262, 145),
        (131, 73),
        (65, 537),
    ];
    for &(denom_base, denominator) in DENOM_BASES {
        if value >= denom_base * 1000 && value < (denom_base + 1) * 1000 {
            let num_part = value - denom_base * 1000;
            let num_base = NUM_BASES
                .iter()
                .find(|(base, _)| *base == denom_base)
                .map(|(_, nb)| *nb)
                .unwrap_or(0);
            let numerator = (num_part - num_base + 1).clamp(1, 32) as u32;
            // Accept only the denominators HiFiShifter supports.
            if matches!(denominator, 1 | 2 | 4 | 8 | 16 | 32) {
                return Some((numerator, denominator));
            }
        }
    }
    None
}

// ─── Take envelope u domain conversion (the single conversion point) ─────────
//
// u = playback time x |PLAYRATE|, with u = 0 at the take's entry point (not the media file
// start). SOFFS, STARTPOS and the reverse direction do not enter the coordinate; measured on
// REAPER 7.85 (see the design notes). If a later measurement overturns this, only the two
// functions below need to change.

/// Take playback time u (x rate) to item-relative timeline seconds: the inverse of the single
/// conversion point (no direct caller; the importer samples per frame t to u).
#[allow(dead_code)] // kept on purpose: paired with `item_time_to_take_env_u`, flip u/t only here.
#[inline]
pub fn take_env_u_to_item_time(u: f64, take_rate: f64) -> f64 {
    u / take_rate.max(1e-6)
}

/// Item-relative timeline seconds to take playback time u (export uses this point as well).
#[inline]
pub fn item_time_to_take_env_u(item_time: f64, take_rate: f64) -> f64 {
    item_time * take_rate.max(0.0)
}
