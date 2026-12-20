// Parses the REAPER RPP text format (project files / clipboard data) into intermediate data
// structures. Design notes: docs/backend/hifishifter-kernel/interchange/reaper/parser.md

use std::path::Path;

mod model;
mod write;

use model::parse_tempo_env_time_signature;
pub use model::*;
pub use write::{
    push_reaper_envelope_clipboard_segment, push_reaper_envelope_plain, serialize_reaper_clipboard,
};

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

#[cfg(test)]
mod tests;
