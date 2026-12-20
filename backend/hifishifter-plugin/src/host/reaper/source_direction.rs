//! Writes a take's playback direction back to REAPER (reverse is structure, not a setter).
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/source_direction.md

use super::item_chunk::MAX_ITEM_CHUNK_BYTES;
use super::take_chunk;

/// `MODE` value meaning "this section plays reversed": `MODE 3` (whole media + reverse) plus a
/// mirrored `SOFFS`, the host's own encoding. Evidence and the `MODE` bit table: docs page.
pub(super) const SECTION_MODE_REVERSED: i32 = 3;

/// Default overlap (seconds) between a reversed section and its source. REAPER writes this line
/// too; its default depends on item properties, so write it explicitly for a stable round trip.
pub(super) const SECTION_OVERLAP_SEC: f64 = 0.01;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct DirectionEdit {
    /// `None` = cancel reverse (remove the SECTION wrapper, back to a bare `<SOURCE>`).
    pub section: Option<SectionSpec>,
    /// Take `SOFFS` (forward domain: window start when forward; mirror amount when reversed
    /// without a section).
    pub s_offs: f64,
}

impl DirectionEdit {
    /// Forward: remove the SECTION; SOFFS returns to the forward window start.
    pub(super) fn forward(s_offs: f64) -> Self {
        Self {
            section: None,
            s_offs,
        }
    }

    /// Reverse: wraps the source in a reversed section. `length_sec` is the forward window span
    /// (the SECTION `LENGTH`), `s_offs` the mirrored start `D - forward window end`. `STARTPOS`
    /// is always 0: under `MODE 3` the host does not use it, and 0 matches the host's output.
    pub(super) fn reversed(length_sec: f64, s_offs: f64) -> Self {
        Self {
            section: Some(SectionSpec {
                start_sec: 0.0,
                length_sec,
                mode: SECTION_MODE_REVERSED,
                overlap_sec: SECTION_OVERLAP_SEC,
            }),
            s_offs,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct SectionSpec {
    /// `STARTPOS` (seconds); always 0 in the reverse encoding (see [`DirectionEdit::reversed`]).
    pub start_sec: f64,
    /// `LENGTH` (seconds): forward window span.
    pub length_sec: f64,
    pub mode: i32,
    /// `OVERLAP` (seconds): default overlap of the reversed section with the source (host: 0.01).
    pub overlap_sec: f64,
}

impl SectionSpec {
    fn is_valid(&self) -> bool {
        self.start_sec.is_finite()
            && self.length_sec.is_finite()
            && self.length_sec > 0.0
            && self.mode >= 0
            && self.overlap_sec.is_finite()
    }
}

/// Rewrites the direction of the single take in an item state chunk; touches only its `<SOURCE>`
/// subtree, `SOFFS` and (when reversing) the new SECTION header, every other line byte for byte.
/// `take_guid` is only for validation: no take with that GUID means a different chunk, no write.
pub(super) fn rewrite_take_direction(
    chunk: &str,
    take_guid: &str,
    edit: &DirectionEdit,
) -> Result<String, String> {
    if chunk.is_empty() || chunk.len() > MAX_ITEM_CHUNK_BYTES || chunk.contains('\0') {
        return Err("invalid or oversized REAPER item state".into());
    }
    if !edit.s_offs.is_finite() {
        return Err("nonfinite take start offset".into());
    }
    if let Some(section) = edit.section {
        if !section.is_valid() {
            return Err("invalid reverse section".into());
        }
    }
    let lines: Vec<&str> = chunk.lines().collect();
    let section = take_chunk::section_with_guid(&lines, take_guid)?;
    let block = take_chunk::block(&lines, &section, "SOURCE")
        .ok_or("host take state has no source block")?;
    let block = SourceBlock {
        start: block.start,
        end: block.end,
        kind: lines[block.start]
            .trim()
            .trim_start_matches('<')
            .split_whitespace()
            .nth(1)
            .unwrap_or("")
            .to_string(),
    };
    let block = &block;
    let soffs = take_chunk::field(&lines, &section, "SOFFS")
        .ok_or("host take state has no SOFFS line; cannot write the direction")?;

    let base_indent = indent_of(lines[block.start]);
    // SOFFS keeps its own indentation: the section's indent belongs to the source block and may
    // differ in a real chunk; reusing the source indent would cause a pointless formatting drift.
    let soffs_indent = indent_of(lines[soffs]);
    let mut output: Vec<String> = Vec::with_capacity(lines.len() + 8);
    let mut index = 0;
    while index < lines.len() {
        if index == soffs {
            output.push(format!(
                "{soffs_indent}SOFFS {}",
                format_number(edit.s_offs)
            ));
            index += 1;
            continue;
        }
        if index == block.start {
            match edit.section {
                Some(section) => {
                    // Section header: a REAPER SECTION is "a part of the source"; the inner block
                    // is still the original SOURCE.
                    let inner = inner_source_lines(&lines, block);
                    output.push(format!("{base_indent}<SOURCE SECTION"));
                    let field_indent = format!("{base_indent}  ");
                    output.push(format!(
                        "{field_indent}LENGTH {}",
                        format_number(section.length_sec)
                    ));
                    output.push(format!("{field_indent}MODE {}", section.mode));
                    output.push(format!(
                        "{field_indent}STARTPOS {}",
                        format_number(section.start_sec)
                    ));
                    output.push(format!(
                        "{field_indent}OVERLAP {}",
                        format_number(section.overlap_sec)
                    ));
                    // The inner block is not indented: everything but the target stays byte for
                    // byte, and indenting would make reverse -> cancel drift by two columns.
                    for line in inner {
                        output.push(line.to_string());
                    }
                    output.push(format!("{base_indent}>"));
                }
                None => {
                    // Cancel reverse: lift the SECTION's inner block out unchanged (if it was not
                    // a SECTION this is the original text, so the operation is idempotent).
                    for line in inner_source_lines(&lines, block) {
                        output.push(line.to_string());
                    }
                }
            }
            index = block.end + 1;
            continue;
        }
        output.push(lines[index].to_string());
        index += 1;
    }
    let text = output.join("\n") + "\n";
    if text.len() > MAX_ITEM_CHUNK_BYTES {
        return Err("rewritten item state budget exceeded".into());
    }
    Ok(text)
}

struct SourceBlock {
    start: usize,
    end: usize,
    kind: String,
}

/// Inner lines of a section block: drops the SECTION's own LENGTH / MODE / STARTPOS / OVERLAP
/// and keeps those that describe the source (`<SOURCE WAVE>` / FILE / GUID ...).
fn inner_source_lines<'a>(lines: &[&'a str], block: &SourceBlock) -> Vec<&'a str> {
    if block.kind != "SECTION" {
        return lines[block.start..=block.end].to_vec();
    }
    let mut out = Vec::new();
    let mut depth = 0usize;
    for line in &lines[block.start + 1..block.end] {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('<') {
            depth += 1;
        } else if trimmed == ">" {
            depth = depth.saturating_sub(1);
        } else if depth == 0 {
            let key = trimmed.split_whitespace().next().unwrap_or("");
            if matches!(key, "LENGTH" | "MODE" | "STARTPOS" | "OVERLAP") {
                continue;
            }
        }
        out.push(*line);
    }
    out
}

fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

fn format_number(value: f64) -> String {
    format!("{value:.17}")
}

#[cfg(test)]
mod tests;
