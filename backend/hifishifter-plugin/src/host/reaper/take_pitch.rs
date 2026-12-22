//! Reads and writes a take's pitch envelope (REAPER `PITCHENV`) inside the item state chunk.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/take_pitch.md

use super::item_chunk::MAX_ITEM_CHUNK_BYTES;
use super::take_chunk;
use hifishifter_kernel::pitch_bridge::EnvelopePoint;

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct TakePitch {
    /// Envelope points (u domain, semitones). Empty = no envelope or no points.
    pub points: Vec<EnvelopePoint>,
    pub present: bool,
}

/// Reads a take's pitch envelope. "No envelope" is the normal case and counts as success: the
/// caller treats the host value as 0.
pub(super) fn read_take_pitch(chunk: &str, take_guid: &str) -> Result<TakePitch, String> {
    take_chunk::check_budget(chunk)?;
    let lines: Vec<&str> = chunk.lines().collect();
    let section = take_chunk::section_with_guid(&lines, take_guid)?;
    let Some(block) = take_chunk::block(&lines, &section, "PITCHENV") else {
        return Ok(TakePitch::default());
    };
    let mut points = Vec::new();
    for line in &lines[block.start + 1..block.end] {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.first() != Some(&"PT") || fields.len() < 3 {
            continue;
        }
        let time = fields[1]
            .parse::<f64>()
            .map_err(|_| "invalid PITCHENV point time")?;
        let value = fields[2]
            .parse::<f64>()
            .map_err(|_| "invalid PITCHENV point value")?;
        if !time.is_finite() || !value.is_finite() {
            continue;
        }
        points.push(EnvelopePoint::new(time, value));
    }
    points.sort_by(|a, b| a.time.total_cmp(&b.time));
    Ok(TakePitch {
        points,
        present: true,
    })
}

/// Replaces a take's pitch envelope wholesale with `points`; an empty list deletes the block.
/// Whole-block replacement, not point-wise insert/delete, so no stale points remain.
pub(super) fn rewrite_take_pitch(
    chunk: &str,
    take_guid: &str,
    points: &[EnvelopePoint],
) -> Result<String, String> {
    take_chunk::check_budget(chunk)?;
    if points
        .iter()
        .any(|point| !point.time.is_finite() || !point.value.is_finite())
    {
        return Err("nonfinite pitch envelope point".into());
    }
    let lines: Vec<&str> = chunk.lines().collect();
    let section = take_chunk::section_with_guid(&lines, take_guid)?;
    let existing = take_chunk::block(&lines, &section, "PITCHENV");
    let source = take_chunk::block(&lines, &section, "SOURCE")
        .ok_or_else(|| "the host take has no source".to_string())?;
    let indent = indent_of(lines[source.start]).to_string();

    let mut output: Vec<String> = Vec::with_capacity(lines.len() + points.len() + 8);
    let mut index = 0;
    while index < lines.len() {
        if let Some(block) = &existing {
            if index == block.start {
                push_envelope_block(&mut output, &indent, points);
                index = block.end + 1;
                continue;
            }
        }
        output.push(lines[index].to_string());
        // Without an old block, insert after this take's own SOURCE: the end of its field area
        // (never leaks into the neighbouring take of a multi-take item).
        if existing.is_none() && index == source.end {
            push_envelope_block(&mut output, &indent, points);
        }
        index += 1;
    }
    let text = output.join("\n") + "\n";
    if text.len() > MAX_ITEM_CHUNK_BYTES {
        return Err("rewritten item state budget exceeded".into());
    }
    Ok(text)
}

/// Reads points from an envelope's own chunk (`GetEnvelopeStateChunk`). Kept apart from
/// `read_take_pitch`: the input is already a `<PITCHENV>` block with no take context to find.
pub(super) fn read_block(text: &str) -> Result<TakePitch, String> {
    take_chunk::check_budget(text)?;
    if !text.contains("<PITCHENV") {
        return Ok(TakePitch::default());
    }
    let mut points = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.first() != Some(&"PT") || fields.len() < 3 {
            continue;
        }
        let time = fields[1]
            .parse::<f64>()
            .map_err(|_| "invalid PITCHENV point time")?;
        let value = fields[2]
            .parse::<f64>()
            .map_err(|_| "invalid PITCHENV point value")?;
        if !time.is_finite() || !value.is_finite() {
            continue;
        }
        points.push(EnvelopePoint::new(time, value));
    }
    points.sort_by(|a, b| a.time.total_cmp(&b.time));
    Ok(TakePitch {
        points,
        present: true,
    })
}

/// Whole block text for `SetEnvelopeStateChunk` (no indentation). An empty point set still
/// returns a header-only block, which makes the host delete the envelope (see docs page).
pub(super) fn block_text(points: &[EnvelopePoint]) -> String {
    block_lines("", points).join("\n") + "\n"
}

/// Writes a `<PITCHENV>` block; writes nothing for empty `points` (a delete, for item chunks).
fn push_envelope_block(out: &mut Vec<String>, indent: &str, points: &[EnvelopePoint]) {
    if points.is_empty() {
        return;
    }
    out.extend(block_lines(indent, points));
}

fn block_lines(indent: &str, points: &[EnvelopePoint]) -> Vec<String> {
    let mut out = Vec::with_capacity(points.len() + 8);
    // Display range rounds the largest offset (at least +-3 semitones), as the stand-alone
    // app export does; too small a range draws the curve outside the box ("not written").
    let max_abs = points
        .iter()
        .map(|point| point.value.abs())
        .fold(0.0_f64, f64::max);
    let display_range = (max_abs.ceil() as i64).clamp(3, 96);
    out.push(format!("{indent}<PITCHENV"));
    out.push(format!("{indent}  ACT 1 -1"));
    out.push(format!("{indent}  VIS 1 1 1"));
    out.push(format!("{indent}  LANEHEIGHT 0 0"));
    out.push(format!("{indent}  ARM 0"));
    out.push(format!("{indent}  DEFSHAPE 0 {display_range} -1"));
    for point in points {
        out.push(format!(
            "{indent}  PT {:.17} {:.17} 0",
            point.time, point.value
        ));
    }
    out.push(format!("{indent}>"));
    out
}

fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

#[cfg(test)]
mod tests;
