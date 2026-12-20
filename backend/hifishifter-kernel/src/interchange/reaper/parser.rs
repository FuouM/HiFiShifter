// Parses the REAPER RPP text format (project files / clipboard data) into intermediate data
// structures. Design notes: docs/backend/hifishifter-kernel/interchange/reaper/parser.md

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

#[derive(Debug, Clone)]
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

impl Default for ReaperSource {
    fn default() -> Self {
        Self::new()
    }
}

impl ReaperSource {
    pub fn new() -> Self {
        Self {
            source_type: String::new(),
            file_path: String::new(),
            section_mode: 0,
            section_start_sec: None,
            section_length_sec: None,
            file_path_full: None,
            midi_source: None,
        }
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
fn parse_tempo_env_time_signature(slow_curv: f64) -> Option<(u32, u32)> {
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

// ─── block parser ───

const ENVELOPE_TYPES: &[&str] = &[
    "ENVSEG",
    "VOLENV",
    "VOLENV2",
    "PANENV",
    "PANENV2",
    "MUTEENV",
    "MUTEENV2",
    "TEMPOENVEX",
    "PITCHENV",
];

#[derive(Debug)]
struct Block {
    lines: Vec<String>,
    children: Vec<Block>,
}

impl Block {
    fn block_type(&self) -> Option<String> {
        let first = self.lines.first()?;
        let trimmed = first.trim();
        if !trimmed.starts_with('<') {
            return None;
        }
        let after = &trimmed[1..]; // skip '<'
        let end = after.find([' ', '\t']).unwrap_or(after.len());
        Some(after[..end].to_uppercase())
    }
}

/// Builds the nested block structure from raw text lines (matches the C# ReaperBlock constructor).
fn parse_blocks(lines: &[String]) -> Block {
    let root = Block {
        lines: Vec::new(),
        children: Vec::new(),
    };
    let mut stack: Vec<Block> = vec![Block {
        lines: Vec::new(),
        children: Vec::new(),
    }];

    static SKIP_DIRECTIVES: &[&str] = &["TRACKSKIP"];

    for raw_line in lines {
        let line = raw_line.trim().to_string();
        if line.is_empty() {
            continue;
        }

        let tokens: Vec<&str> = line.split_whitespace().collect();
        let directive = tokens.first().unwrap_or(&"");

        if SKIP_DIRECTIVES
            .iter()
            .any(|&d| d.eq_ignore_ascii_case(directive))
        {
            let child = Block {
                lines: vec![line],
                children: Vec::new(),
            };
            stack.last_mut().unwrap().children.push(child);
            continue;
        }

        let first_char = line.chars().next().unwrap_or(' ');

        if first_char == '<' {
            // Start a new block
            let new_block = Block {
                lines: vec![line],
                children: Vec::new(),
            };
            // push onto stack
            stack.push(new_block);
        } else if first_char == '>' {
            // Close the current block
            if stack.len() > 1 {
                let mut finished = stack.pop().unwrap();
                finished.lines.push(line);
                stack.last_mut().unwrap().children.push(finished);
            }
        } else {
            // Ordinary line, add to the current block
            stack.last_mut().unwrap().lines.push(line);
        }
    }

    // Collect all remaining unclosed blocks
    while stack.len() > 1 {
        let finished = stack.pop().unwrap();
        stack.last_mut().unwrap().children.push(finished);
    }

    stack.pop().unwrap_or(root)
}

// ─── text splitting ───

/// Decodes a line leniently and skips blank lines (structural lines are ASCII; paths / NAME may
/// be non-UTF-8: replacing decode never breaks the block structure).
fn push_lossy_line(raw: &[u8], lines: &mut Vec<String>) {
    if raw.is_empty() {
        return;
    }
    let s = String::from_utf8_lossy(raw);
    let trimmed = s.trim();
    if !trimmed.is_empty() {
        lines.push(trimmed.to_string());
    }
}

/// Reaper uses two separators: \r\n (.rpp files) and \0 (clipboard data).
fn split_lines(data: &[u8]) -> Vec<String> {
    let mut lines = Vec::with_capacity(data.len() / 40);
    let mut start = 0;
    let mut i = 0;
    while i < data.len() {
        if data[i] == 0x00 {
            if i > start {
                push_lossy_line(&data[start..i], &mut lines);
            }
            start = i + 1;
        } else if data[i] == 0x0D && i + 1 < data.len() && data[i + 1] == 0x0A {
            if i > start {
                push_lossy_line(&data[start..i], &mut lines);
            }
            start = i + 2;
            i += 1; // skip \n
        } else if data[i] == 0x0A {
            // A lone \n
            if i > start {
                push_lossy_line(&data[start..i], &mut lines);
            }
            start = i + 1;
        }
        i += 1;
    }
    if start < data.len() {
        push_lossy_line(&data[start..], &mut lines);
    }
    lines
}

// ─── token parsing helpers ───

fn split_tokens(line: &str) -> Vec<&str> {
    line.split([' ', '\t']).filter(|s| !s.is_empty()).collect()
}

fn parse_double(s: &str) -> f64 {
    s.parse::<f64>()
        .ok()
        // Reject non-finite values ("inf"/"NaN"/"-inf"): they would silently pollute downstream
        // geometry (cache keys, wrap-around math, serialization), so fall back to 0.0.
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
}

fn parse_int(s: &str) -> i32 {
    s.parse::<i32>().unwrap_or(0)
}

fn parse_bool(s: &str) -> bool {
    parse_int(s) != 0
}

fn parse_double_array(tokens: &[&str]) -> Vec<f64> {
    tokens[1..].iter().map(|s| parse_double(s)).collect()
}

fn parse_int_array(tokens: &[&str]) -> Vec<i32> {
    tokens[1..].iter().map(|s| parse_int(s)).collect()
}

fn parse_hex_byte(s: &str) -> u8 {
    u8::from_str_radix(s, 16).unwrap_or(0)
}

/// Parses FADEIN/FADEOUT parameters without any length normalisation. The array carries both the
/// manual fade length (index 1) and the auto crossfade length (index 2); use
/// `reaper_fade_manual_length_sec`, `reaper_fade_auto_length_sec` and
/// `reaper_fade_effective_length_sec` to read them (see the design notes).
fn parse_fade_array(tokens: &[&str]) -> Vec<f64> {
    parse_double_array(tokens)
}

/// Whether a FADEIN/FADEOUT is marked by REAPER as an auto (crossfade) fade: the mark is the
/// third-from-last parameter (same selector as parse_fade_array); 1 = auto (real length at index
/// 2), 0 = ordinary manual fade (length at index 1).
pub fn reaper_fade_is_auto(values: &[f64]) -> bool {
    if values.len() < 4 {
        return false;
    }
    let selector_idx = values.len().saturating_sub(3);
    values.get(selector_idx).copied().unwrap_or(0.0).round() as i32 == 1
}

/// Reads the manual fade length (index 1), kept even while an auto crossfade is active so it can
/// be restored after the auto fade is removed.
pub fn reaper_fade_manual_length_sec(values: &[f64]) -> f64 {
    if values.len() >= 2 {
        values[1]
    } else {
        values.first().copied().unwrap_or(0.0)
    }
    .max(0.0)
}

/// Reads the auto crossfade length (index 2; meaningful only with the auto mark); 0 for a
/// non-auto fade, otherwise usually the overlap with the neighbouring item.
pub fn reaper_fade_auto_length_sec(values: &[f64]) -> f64 {
    if reaper_fade_is_auto(values) {
        values.get(2).copied().unwrap_or(0.0).max(0.0)
    } else {
        0.0
    }
}

/// Computes the effective fade length: the auto length when the auto crossfade is active (> 0),
/// else the manual length; used for existence checks (take vs item priority, ...).
pub fn reaper_fade_effective_length_sec(values: &[f64]) -> f64 {
    let auto = reaper_fade_auto_length_sec(values);
    if auto > 1e-9 {
        auto
    } else {
        reaper_fade_manual_length_sec(values)
    }
}

/// Reads the REAPER float shape id and curvature (D_FADEINDIR, [-1, 1]) of a fade array: index 0
/// shape (passed through, fractional variants are extended encodings), index 3 shape mirror
/// (fallback only), index 5 curvature, index 6 second curvature (undocumented, not consumed);
/// layout details in the design notes.
pub fn reaper_fade_shape_dir(values: &[f64]) -> (f64, f64) {
    let mut shape = values.first().copied().unwrap_or(0.0);
    if values.len() >= 4 && (shape == 0.0 || !shape.is_finite()) {
        // Fall back to the mirror slot when index 0 is missing or invalid.
        shape = values[3];
    }
    if !shape.is_finite() {
        shape = 0.0;
    }
    let dir = values.get(5).copied().unwrap_or(0.0);
    (shape, dir.clamp(-1.0, 1.0))
}

/// Parses a path string that may be quoted
fn parse_path_string(tokens: &[&str]) -> String {
    if tokens.len() < 2 {
        return String::new();
    }
    let mut result = String::new();
    for i in 1..tokens.len() {
        if !result.is_empty() {
            result.push(' ');
        }
        result.push_str(tokens[i]);
        if tokens[i].ends_with('"') {
            break;
        }
    }
    result.trim().trim_matches('"').to_string()
}

/// Parses the "+"-separated stretch marker array of an SM line
fn parse_stretch_markers(tokens: &[&str]) -> Vec<ReaperStretchMarker> {
    let mut markers = Vec::new();
    let mut buffer: Vec<f64> = Vec::new();

    for i in 1..tokens.len() {
        if tokens[i] == "+" {
            if buffer.len() >= 2 {
                markers.push(ReaperStretchMarker {
                    offset: buffer[0],
                    position: buffer[1],
                    velocity_change: if buffer.len() > 2 { buffer[2] } else { 0.0 },
                });
            }
            buffer.clear();
        } else {
            buffer.push(parse_double(tokens[i]));
        }
    }
    if buffer.len() >= 2 {
        markers.push(ReaperStretchMarker {
            offset: buffer[0],
            position: buffer[1],
            velocity_change: if buffer.len() > 2 { buffer[2] } else { 0.0 },
        });
    }

    markers
}

// ─── public parsing API ───

/// Parses a REAPER project file (.rpp)
pub fn parse_rpp_file(path: &Path) -> Result<ReaperData, String> {
    let data = std::fs::read(path).map_err(|e| format!("Failed to read file: {}", e))?;
    let mut result = parse_bytes(&data)?;

    // Update file paths (join relative paths to absolute)
    if let Some(folder) = path.parent() {
        update_source_paths(&mut result, folder);
    }

    Ok(result)
}

/// Parses REAPER clipboard data (byte array, \0 separated)
pub fn parse_clipboard_bytes(data: &[u8]) -> Result<ReaperData, String> {
    parse_bytes(data)
}

/// Generic parse function
fn parse_bytes(data: &[u8]) -> Result<ReaperData, String> {
    let lines = split_lines(data);
    if lines.is_empty() {
        return Err("Empty data".into());
    }
    let root_block = parse_blocks(&lines);
    Ok(parse_data_block(&root_block))
}

fn update_source_paths(data: &mut ReaperData, folder: &Path) {
    for track in &mut data.tracks {
        for item in &mut track.items {
            if let Some(ref mut src) = item.default_take.source {
                src.update_full_path(folder);
            }
            for take in &mut item.takes {
                if let Some(ref mut src) = take.source {
                    src.update_full_path(folder);
                }
            }
        }
    }
}

// ─── block to data structure conversion ───

fn parse_data_block(block: &Block) -> ReaperData {
    let mut data = ReaperData::default();
    let mut current_track: Option<ReaperTrack> = None;
    let mut current_track_has_content = false;
    let mut cumulative_track_offset: usize = 0;
    let mut pending_offset: usize = 0;

    // Scan the direct lines of the current block for TEMPO
    for line in &block.lines {
        let tokens = split_tokens(line);
        if tokens.is_empty() {
            continue;
        }
        if tokens[0].to_uppercase() == "TEMPO" && tokens.len() >= 4 {
            data.tempo = Some(ReaperTempo {
                bpm: parse_double(tokens[1]),
                beats_per_bar: tokens[2].parse::<u32>().unwrap_or(4),
                beat_note: tokens[3].parse::<u32>().unwrap_or(4),
            });
        }
    }

    for child in &block.children {
        let block_type = child.block_type();

        if block_type.as_deref() == Some("TRACK") {
            if let Some(t) = current_track.take() {
                if current_track_has_content {
                    data.track_offsets.push(pending_offset);
                    data.tracks.push(t);
                }
            }
            let track = parse_track_block(child);
            data.is_track_data = true;
            data.track_offsets.push(cumulative_track_offset);
            data.tracks.push(track);
            cumulative_track_offset += 1;
            current_track = None;
            current_track_has_content = false;
            continue;
        }

        if block_type.as_deref() == Some("ITEM") {
            let item = parse_item_block(child);
            if current_track.is_none() {
                pending_offset = cumulative_track_offset;
                current_track = Some(ReaperTrack::default());
            }
            current_track.as_mut().unwrap().items.push(item);
            current_track_has_content = true;
            continue;
        }

        if block_type.as_deref() == Some("TEMPOENVEX") {
            data.tempo_envelope = Some(parse_tempo_envelope_block(child));
            continue;
        }

        if let Some(ref bt) = block_type {
            if is_envelope_type(bt) {
                let env = parse_envelope_block(child);
                if current_track.is_none() {
                    pending_offset = cumulative_track_offset;
                    current_track = Some(ReaperTrack::default());
                }
                current_track.as_mut().unwrap().envelopes.push(env);
                current_track_has_content = true;
                continue;
            }
        }

        // TRACKSKIP
        if child
            .lines
            .first()
            .map(|l| l.starts_with("TRACKSKIP"))
            .unwrap_or(false)
        {
            if let Some(t) = current_track.take() {
                if current_track_has_content {
                    data.track_offsets.push(pending_offset);
                    data.tracks.push(t);
                }
            }
            // Parse the number of skipped tracks (TRACKSKIP N ...)
            let skip_n = child
                .lines
                .first()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(1);
            cumulative_track_offset += skip_n;
            pending_offset = cumulative_track_offset;
            current_track = Some(ReaperTrack::default());
            current_track_has_content = false;
        }
    }

    if let Some(t) = current_track {
        if current_track_has_content {
            data.track_offsets.push(pending_offset);
            data.tracks.push(t);
        }
    }

    // If there is no track/item at the top level, search recursively
    if data.tracks.is_empty() {
        for child in &block.children {
            let nested = parse_data_block(child);
            if !nested.tracks.is_empty() {
                return nested;
            }
        }
    }

    data
}

fn parse_track_block(block: &Block) -> ReaperTrack {
    let mut track = ReaperTrack::default();

    for line in &block.lines {
        let tokens = split_tokens(line);
        if tokens.is_empty() {
            continue;
        }
        match tokens[0].to_uppercase().as_str() {
            "NAME" => track.name = parse_path_string(&tokens),
            "VOLPAN" => track.vol_pan = parse_double_array(&tokens),
            "MUTESOLO" => track.mute_solo = parse_int_array(&tokens),
            "IPHASE" if tokens.len() >= 2 => track.iphase = parse_double(tokens[1]) != 0.0,
            "ISBUS" => track.isbus = parse_int_array(&tokens),
            _ => {}
        }
    }

    for child in &block.children {
        let block_type = child.block_type();
        if block_type.as_deref() == Some("ITEM") {
            track.items.push(parse_item_block(child));
        } else if let Some(ref bt) = block_type {
            if is_envelope_type(bt) {
                track.envelopes.push(parse_envelope_block(child));
            }
        }
    }

    track
}

fn parse_item_block(block: &Block) -> ReaperItem {
    let mut item = ReaperItem::default();
    let mut raw_markers: Vec<ReaperStretchMarker> = Vec::new();
    let mut current_take_is_default = true;
    let has_take_blocks = block
        .children
        .iter()
        .any(|child| child.block_type().as_deref() == Some("TAKE"));

    for line in &block.lines {
        let tokens = split_tokens(line);
        if tokens.is_empty() {
            continue;
        }
        let key = tokens[0].to_uppercase();
        match key.as_str() {
            "POSITION" if tokens.len() >= 2 => {
                item.position = parse_double(tokens[1]);
                // Dual time base (native `POSITION <sec> <qn>`): the second value is QN.
                if tokens.len() >= 3 {
                    item.position_qn = Some(parse_double(tokens[2]));
                }
            }
            "SNAPOFFS" if tokens.len() >= 2 => item.snap_offs = parse_double(tokens[1]),
            "LENGTH" if tokens.len() >= 2 => {
                item.length = parse_double(tokens[1]);
                if tokens.len() >= 3 {
                    item.length_qn = Some(parse_double(tokens[2]));
                }
            }
            "LOOP" if tokens.len() >= 2 => {
                item.is_loop = parse_bool(tokens[1]);
                item.has_loop_token = true;
            }
            "ALLTAKES" if tokens.len() >= 2 => item.all_takes = parse_bool(tokens[1]),
            "FADEIN" => item.fade_in = parse_fade_array(&tokens),
            "FADEOUT" => item.fade_out = parse_fade_array(&tokens),
            "MUTE" => item.mute = parse_int_array(&tokens),
            "SEL" if tokens.len() >= 2 => item.selected = parse_bool(tokens[1]),
            "SM" => {
                raw_markers.extend(parse_stretch_markers(&tokens));
            }
            "TAKE" => {
                current_take_is_default = false;
                if !has_take_blocks {
                    let sel = tokens.len() > 1 && tokens[1].eq_ignore_ascii_case("SEL");
                    item.takes.push(ReaperTake {
                        selected: sel,
                        ..ReaperTake::default()
                    });
                }
            }
            "NAME" => {
                let name = parse_path_string(&tokens);
                if let Some(take) = current_take_mut(&mut item, current_take_is_default) {
                    take.name = name;
                }
            }
            "VOLPAN" | "TAKEVOLPAN" => {
                let arr = parse_double_array(&tokens);
                if let Some(take) = current_take_mut(&mut item, current_take_is_default) {
                    take.vol_pan = arr;
                }
            }
            "SOFFS" if tokens.len() >= 2 => {
                let v = parse_double(tokens[1]);
                if let Some(take) = current_take_mut(&mut item, current_take_is_default) {
                    take.s_offs = v;
                }
            }
            "PLAYRATE" => {
                let arr = parse_double_array(&tokens);
                if let Some(take) = current_take_mut(&mut item, current_take_is_default) {
                    take.play_rate = arr;
                }
            }
            "CHANMODE" if tokens.len() >= 2 => {
                let v = parse_int(tokens[1]);
                if let Some(take) = current_take_mut(&mut item, current_take_is_default) {
                    take.chan_mode = v;
                }
            }
            "GROUP" if tokens.len() >= 2 => {
                let gid = parse_int(tokens[1]);
                if gid > 0 {
                    item.group_id = Some(gid);
                }
            }
            _ => {}
        }
    }

    // Convert stretch markers into stretch segments (stored on the item)
    item.stretch_markers = raw_markers;

    // SOURCE sub-blocks are assigned in order to default_take and each take. In the line take
    // layout (no <TAKE> sub-block) envelope blocks are direct ITEM children like SOURCE: a SOURCE
    // opens that take's envelope context; envelopes before the first SOURCE go to the default take.
    let mut source_idx: isize = -1;
    let mut env_targets_default = true;
    let mut env_explicit_idx = 0usize;
    for child in &block.children {
        let block_type = child.block_type();
        if block_type.as_deref() == Some("TAKE") {
            item.takes.push(parse_take_block(child));
        } else if block_type.as_deref() == Some("SOURCE") {
            let source = parse_source_block(child);
            source_idx += 1;
            if source_idx == 0 {
                item.default_take.source = Some(source);
                env_targets_default = true;
            } else {
                env_targets_default = false;
                env_explicit_idx = (source_idx - 1) as usize;
                let take_idx = env_explicit_idx;
                if take_idx < item.takes.len() {
                    item.takes[take_idx].source = Some(source);
                }
            }
        } else if let Some(ref bt) = block_type {
            if is_envelope_type(bt) {
                let envelope = parse_envelope_block(child);
                if env_targets_default || env_explicit_idx >= item.takes.len() {
                    // An ITEM-level envelope block = the default take's (REAPER semantics);
                    // the active take decision is made by the importer.
                    item.default_take.envelopes.push(envelope);
                } else {
                    item.takes[env_explicit_idx].envelopes.push(envelope);
                }
            }
        }
    }

    item
}

fn current_take_mut(item: &mut ReaperItem, is_default: bool) -> Option<&mut ReaperTake> {
    if is_default {
        Some(&mut item.default_take)
    } else {
        item.takes.last_mut()
    }
}

fn parse_take_block(block: &Block) -> ReaperTake {
    let mut take = ReaperTake::default();

    for line in &block.lines {
        let tokens = split_tokens(line);
        if tokens.is_empty() {
            continue;
        }
        match tokens[0].to_uppercase().as_str() {
            "<TAKE" => {
                take.selected = tokens
                    .iter()
                    .skip(1)
                    .any(|tok| tok.eq_ignore_ascii_case("SEL"));
            }
            "SEL" if tokens.len() >= 2 => {
                take.selected = parse_bool(tokens[1]);
            }
            "NAME" => {
                take.name = parse_path_string(&tokens);
            }
            "VOLPAN" | "TAKEVOLPAN" => {
                take.vol_pan = parse_double_array(&tokens);
            }
            "FADEIN" => {
                take.fade_in = parse_fade_array(&tokens);
            }
            "FADEOUT" => {
                take.fade_out = parse_fade_array(&tokens);
            }
            "SOFFS" if tokens.len() >= 2 => {
                take.s_offs = parse_double(tokens[1]);
            }
            "PLAYRATE" => {
                take.play_rate = parse_double_array(&tokens);
            }
            "CHANMODE" if tokens.len() >= 2 => {
                take.chan_mode = parse_int(tokens[1]);
            }
            _ => {}
        }
    }

    for child in &block.children {
        let block_type = child.block_type();
        if block_type.as_deref() == Some("SOURCE") {
            take.source = Some(parse_source_block(child));
        } else if let Some(ref bt) = block_type {
            if is_envelope_type(bt) {
                // Envelope blocks inside a TAKE block belong to that take.
                take.envelopes.push(parse_envelope_block(child));
            }
        }
    }

    take
}

fn parse_source_block(block: &Block) -> ReaperSource {
    let mut source = ReaperSource::new();
    let mut midi_events: Vec<ReaperMidiEvent> = Vec::new();
    let mut midi_ticks_per_qn: u32 = 960;
    let mut midi_igntempo: Option<ReaperIgnTempo> = None;

    for line in &block.lines {
        let tokens = split_tokens(line);
        if tokens.is_empty() {
            continue;
        }
        match tokens[0].to_uppercase().as_str() {
            "<SOURCE" if tokens.len() > 1 => {
                source.source_type = tokens[1].to_string();
            }
            "FILE" => {
                source.file_path = parse_path_string(&tokens);
            }
            "MODE" if tokens.len() >= 2 => {
                source.section_mode = parse_int(tokens[1]);
            }
            "STARTPOS" if tokens.len() >= 2 => {
                source.section_start_sec = Some(parse_double(tokens[1]));
            }
            "LENGTH" if tokens.len() >= 2 => {
                source.section_length_sec = Some(parse_double(tokens[1]));
            }
            // ─── MIDI source ───
            "HASDATA" if tokens.len() >= 3 => {
                midi_ticks_per_qn = tokens[2].parse::<u32>().unwrap_or(960);
            }
            "IGNTEMPO" if tokens.len() >= 5 => {
                midi_igntempo = Some(ReaperIgnTempo {
                    ignore_project: parse_bool(tokens[1]),
                    tempo: parse_double(tokens[2]),
                    beats: tokens[3].parse::<u32>().unwrap_or(4),
                    beat_note: tokens[4].parse::<u32>().unwrap_or(4),
                });
            }
            "E" if tokens.len() >= 4 => {
                let tick_offset = tokens[1].parse::<u64>().unwrap_or(0);
                midi_events.push(ReaperMidiEvent {
                    tick_offset,
                    status: parse_hex_byte(tokens[2]),
                    data1: parse_hex_byte(tokens[3]),
                    data2: if tokens.len() >= 5 {
                        parse_hex_byte(tokens[4])
                    } else {
                        0
                    },
                });
            }
            "X" if tokens.len() >= 6 => {
                let hi = tokens[1].parse::<u64>().unwrap_or(0);
                let lo = tokens[2].parse::<u64>().unwrap_or(0);
                let tick_offset = (hi << 32) | lo;
                midi_events.push(ReaperMidiEvent {
                    tick_offset,
                    status: parse_hex_byte(tokens[3]),
                    data1: parse_hex_byte(tokens[4]),
                    data2: parse_hex_byte(tokens[5]),
                });
            }
            _ => {}
        }
    }

    // Assemble the MIDI source data
    if source.source_type.eq_ignore_ascii_case("MIDI") && !midi_events.is_empty() {
        source.midi_source = Some(ReaperMidiSourceData {
            ticks_per_qn: midi_ticks_per_qn,
            events: midi_events,
            igntempo: midi_igntempo,
        });
    }

    // Handle nested SOURCE of the SECTION type
    if source.source_type.eq_ignore_ascii_case("SECTION") {
        for child in &block.children {
            if child.block_type().as_deref() == Some("SOURCE") {
                let inner = parse_source_block(child);
                source.file_path = inner.file_path;
                // MODE comes from the outer SECTION; only the other inner SOURCE fields are filled.
                if source.section_start_sec.is_none() {
                    source.section_start_sec = inner.section_start_sec;
                }
                if source.section_length_sec.is_none() {
                    source.section_length_sec = inner.section_length_sec;
                }
                break;
            }
        }
    }

    source
}

fn parse_envelope_block(block: &Block) -> ReaperEnvelope {
    let mut env = ReaperEnvelope::default();
    env.env_type = block.block_type().unwrap_or_default();

    for line in &block.lines {
        let tokens = split_tokens(line);
        if tokens.is_empty() {
            continue;
        }
        match tokens[0].to_uppercase().as_str() {
            "<ENVSEG" if tokens.len() > 1 => env.env_type = tokens[1].to_string(),
            "ACT" => env.act = parse_int_array(&tokens),
            "SEG_RANGE" => env.seg_range = Some(parse_double_array(&tokens)),
            "DEFSHAPE" => env.def_shape = Some(parse_double_array(&tokens)),
            "PT" => env.points.push(parse_double_array(&tokens)),
            _ => {}
        }
    }

    env
}

fn parse_tempo_envelope_block(block: &Block) -> ReaperTempoEnvelope {
    let mut env = ReaperTempoEnvelope { points: Vec::new() };

    for line in &block.lines {
        let tokens = split_tokens(line);
        if tokens.is_empty() {
            continue;
        }
        if tokens[0].to_uppercase() != "PT" || tokens.len() < 4 {
            continue;
        }
        let position_sec = parse_double(tokens[1]).max(0.0);
        let bpm = parse_double(tokens[2]);
        let shape = parse_int(tokens[3]);
        // Time signature packed in the 4th value (slowcurv); without it the previous one applies.
        let (numerator, denominator) = if tokens.len() >= 5 {
            match parse_tempo_env_time_signature(parse_double(tokens[4])) {
                Some(ts) => (Some(ts.0), Some(ts.1)),
                None => (None, None),
            }
        } else {
            (None, None)
        };
        env.points.push(ReaperTempoEnvelopePoint {
            position_sec,
            bpm,
            shape,
            numerator,
            denominator,
        });
    }

    env
}

fn is_envelope_type(s: &str) -> bool {
    ENVELOPE_TYPES.iter().any(|&e| e.eq_ignore_ascii_case(s))
}

// ---------------------------------------------------------------------------
// REAPER clipboard serialization
// ---------------------------------------------------------------------------

fn format_reaper_f64(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    let mut text = format!("{:.12}", value);
    while text.contains('.') && text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    text
}

fn quote_reaper_string(value: &str) -> String {
    // Double quotes inside a path are sanitized because REAPERMedia has no
    // reliable escape sequence for them. Backslashes are preserved.
    let escaped = value.replace('"', "'");
    format!("\"{}\"", escaped)
}

fn push_reaper_token(out: &mut Vec<u8>, token: String) {
    out.extend_from_slice(token.as_bytes());
    out.push(0);
}

fn push_reaper_array(out: &mut Vec<u8>, key: &str, values: &[f64]) {
    if values.is_empty() {
        return;
    }
    let text = values
        .iter()
        .map(|value| format_reaper_f64(*value))
        .collect::<Vec<_>>()
        .join(" ");
    push_reaper_token(out, format!("{key} {text}"));
}

fn push_reaper_int_array(out: &mut Vec<u8>, key: &str, values: &[i32]) {
    if values.is_empty() {
        return;
    }
    let text = values
        .iter()
        .map(i32::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    push_reaper_token(out, format!("{key} {text}"));
}

fn push_reaper_source(out: &mut Vec<u8>, source: &ReaperSource) {
    let source_type = source.source_type.to_uppercase();

    if source_type == "SECTION" {
        push_reaper_token(out, "<SOURCE SECTION".to_string());
        if let Some(length) = source.section_length_sec {
            push_reaper_token(out, format!("LENGTH {}", format_reaper_f64(length)));
        }
        push_reaper_token(out, format!("MODE {}", source.section_mode));
        if let Some(start) = source.section_start_sec {
            push_reaper_token(out, format!("STARTPOS {}", format_reaper_f64(start)));
        }
        push_reaper_token(out, "OVERLAP 0.01".to_string());

        let mut inner = source.clone();
        inner.source_type = "WAVE".to_string();
        inner.section_mode = 0;
        inner.section_start_sec = None;
        inner.section_length_sec = None;
        inner.midi_source = None;
        push_reaper_source(out, &inner);
        push_reaper_token(out, ">".to_string());
        return;
    }

    if source_type == "MIDI" {
        push_reaper_token(out, "<SOURCE MIDI".to_string());
        let ppq = source
            .midi_source
            .as_ref()
            .map(|midi| midi.ticks_per_qn.max(1))
            .unwrap_or(960);
        push_reaper_token(out, format!("HASDATA 1 {ppq} QN"));
        push_reaper_token(out, "CCINTERP 32".to_string());
        if let Some(igntempo) = source
            .midi_source
            .as_ref()
            .and_then(|midi| midi.igntempo.as_ref())
        {
            push_reaper_token(
                out,
                format!(
                    "IGNTEMPO {} {} {} {}",
                    if igntempo.ignore_project { 1 } else { 0 },
                    format_reaper_f64(igntempo.tempo),
                    igntempo.beats,
                    igntempo.beat_note,
                ),
            );
        } else {
            push_reaper_token(out, "IGNTEMPO 0 120 4 4".to_string());
        }
        if let Some(midi) = source.midi_source.as_ref() {
            for event in &midi.events {
                push_reaper_token(
                    out,
                    format!(
                        "E {} {:02X} {:02X} {:02X}",
                        event.tick_offset, event.status, event.data1, event.data2
                    ),
                );
            }
        }
        push_reaper_token(out, ">".to_string());
        return;
    }

    push_reaper_token(
        out,
        format!(
            "<SOURCE {}",
            if source_type.is_empty() {
                "WAVE"
            } else {
                &source_type
            }
        ),
    );
    push_reaper_token(
        out,
        format!("FILE {}", quote_reaper_string(&source.file_path)),
    );
    push_reaper_token(out, ">".to_string());
}

/// Single time base envelope block (.rpp / TRACK block / ITEM/TAKE envelope): `<TYPE>` +
/// ACT/VIS/LANEHEIGHT/ARM/DEFSHAPE header + PT.
pub fn push_reaper_envelope_plain(out: &mut Vec<u8>, env: &ReaperEnvelope) {
    push_reaper_token(out, format!("<{}", env.env_type));
    if !env.act.is_empty() {
        push_reaper_int_array(out, "ACT", &env.act);
    }
    push_reaper_token(out, "VIS 1 1 1".to_string());
    push_reaper_token(out, "LANEHEIGHT 0 0".to_string());
    push_reaper_token(out, "ARM 0".to_string());
    match env.def_shape.as_ref() {
        Some(shape) => push_reaper_array(out, "DEFSHAPE", shape),
        None => push_reaper_token(out, "DEFSHAPE 0 -1 -1".to_string()),
    }
    for point in &env.points {
        push_reaper_array(out, "PT", point);
    }
    push_reaper_token(out, ">".to_string());
}

/// Clipboard ENVSEG track envelope segment (REAPERMedia sample form): `<ENVSEG <TYPE>` +
/// SEG_RANGE (4-value dual time base) + PT (8-value dual time base), no other header. Coordinates
/// and QN values are precomputed by the exporter and written as is.
pub fn push_reaper_envelope_clipboard_segment(out: &mut Vec<u8>, env: &ReaperEnvelope) {
    push_reaper_token(out, format!("<ENVSEG {}", env.env_type));
    if let Some(range) = env.seg_range.as_ref() {
        push_reaper_array(out, "SEG_RANGE", range);
    }
    for point in &env.points {
        push_reaper_array(out, "PT", point);
    }
    push_reaper_token(out, ">".to_string());
}

fn push_reaper_take(out: &mut Vec<u8>, take: &ReaperTake, is_item_default: bool) {
    if !is_item_default {
        push_reaper_token(
            out,
            if take.selected {
                "TAKE SEL".to_string()
            } else {
                "TAKE".to_string()
            },
        );
    }
    push_reaper_token(out, format!("NAME {}", quote_reaper_string(&take.name)));
    push_reaper_array(
        out,
        if is_item_default {
            "VOLPAN"
        } else {
            "TAKEVOLPAN"
        },
        &take.vol_pan,
    );
    if !is_item_default {
        push_reaper_array(out, "FADEIN", &take.fade_in);
        push_reaper_array(out, "FADEOUT", &take.fade_out);
    }
    push_reaper_token(out, format!("SOFFS {}", format_reaper_f64(take.s_offs)));
    push_reaper_array(out, "PLAYRATE", &take.play_rate);
    push_reaper_token(out, format!("CHANMODE {}", take.chan_mode));
    if let Some(source) = take.source.as_ref() {
        push_reaper_source(out, source);
    }
    // Take envelopes follow SOURCE (REAPER canonical block order).
    for envelope in &take.envelopes {
        push_reaper_envelope_plain(out, envelope);
    }
}

fn push_reaper_item(out: &mut Vec<u8>, item: &ReaperItem) {
    push_reaper_token(out, "<ITEM".to_string());
    // The native clipboard is dual time base: `POSITION <sec> <qn>` / `LENGTH <sec> <qn>` (QN by
    // tempo map integral).
    match item.position_qn {
        Some(qn) => push_reaper_token(
            out,
            format!(
                "POSITION {} {}",
                format_reaper_f64(item.position),
                format_reaper_f64(qn)
            ),
        ),
        None => push_reaper_token(
            out,
            format!("POSITION {}", format_reaper_f64(item.position)),
        ),
    }
    push_reaper_token(
        out,
        format!("SNAPOFFS {}", format_reaper_f64(item.snap_offs)),
    );
    match item.length_qn {
        Some(qn) => push_reaper_token(
            out,
            format!(
                "LENGTH {} {}",
                format_reaper_f64(item.length),
                format_reaper_f64(qn)
            ),
        ),
        None => push_reaper_token(out, format!("LENGTH {}", format_reaper_f64(item.length))),
    }
    push_reaper_token(out, format!("LOOP {}", if item.is_loop { 1 } else { 0 }));
    push_reaper_token(
        out,
        format!("ALLTAKES {}", if item.all_takes { 1 } else { 0 }),
    );
    push_reaper_array(out, "FADEIN", &item.fade_in);
    push_reaper_array(out, "FADEOUT", &item.fade_out);
    push_reaper_int_array(out, "MUTE", &item.mute);
    push_reaper_token(out, format!("SEL {}", if item.selected { 1 } else { 0 }));
    // The default take (owner of the ITEM-level envelopes) goes first, then each explicit TAKE
    // block; take envelopes are written after their SOURCE by push_reaper_take.
    push_reaper_take(out, &item.default_take, true);
    for take in &item.takes {
        push_reaper_take(out, take, false);
    }
    push_reaper_token(out, ">".to_string());
}

/// Serialize parsed REAPER data into the REAPERMedia clipboard byte format.
/// `as_track_data = false` writes ITEM + TRACKSKIP blocks; `true` writes
/// `<TRACK ...>` wrapped track data.
pub fn serialize_reaper_clipboard(data: &ReaperData, as_track_data: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(4096);

    let offsets = if data.track_offsets.len() == data.tracks.len() {
        data.track_offsets.clone()
    } else {
        (0..data.tracks.len()).collect::<Vec<_>>()
    };

    for (index, track) in data.tracks.iter().enumerate() {
        if as_track_data {
            push_reaper_token(&mut out, "<TRACK".to_string());
            push_reaper_token(
                &mut out,
                format!("NAME {}", quote_reaper_string(&track.name)),
            );
            push_reaper_array(&mut out, "VOLPAN", &track.vol_pan);
            push_reaper_int_array(&mut out, "MUTESOLO", &track.mute_solo);
            push_reaper_token(
                &mut out,
                format!("IPHASE {}", if track.iphase { 1 } else { 0 }),
            );
        }

        for item in &track.items {
            push_reaper_item(&mut out, item);
        }
        for envelope in &track.envelopes {
            if as_track_data {
                // Inside a TRACK block: regular envelope block (full header + single time base PT).
                push_reaper_envelope_plain(&mut out, envelope);
            } else {
                // Clipboard entry data: ENVSEG track envelope segments (native form carried when
                // REAPER copies an item).
                push_reaper_envelope_clipboard_segment(&mut out, envelope);
            }
        }

        if as_track_data {
            push_reaper_token(&mut out, ">".to_string());
        } else {
            let current = offsets.get(index).copied().unwrap_or(0);
            let next = offsets
                .get(index + 1)
                .copied()
                .unwrap_or(current.saturating_add(1));
            let skip = next.saturating_sub(current).max(1);
            push_reaper_token(&mut out, format!("TRACKSKIP {skip} 1"));
        }
    }

    out
}

#[cfg(test)]
mod tests;
