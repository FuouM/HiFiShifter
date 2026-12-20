//! Field area of one take inside an item state chunk, located by take GUID.
//!
//! Design notes: docs/backend/hifishifter-plugin/host/reaper/take_chunk.md

use super::item_chunk::MAX_ITEM_CHUNK_BYTES;

/// Field area of one take (half-open line-index range `[start, end)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TakeSection {
    pub start: usize,
    pub end: usize,
}

/// Line indices of a block (`<KIND ...` to its matching `>`), closed range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Block {
    pub start: usize,
    pub end: usize,
}

enum Line<'a> {
    /// `<KIND ...`: opens a block that waits for its own `>`.
    Open(&'a str),
    /// `<KIND ...>`: closes itself, stack depth unchanged.
    Leaf,
    /// `>`: closes a block.
    Close,
    /// Anything else: a field inside a block (or a blank line).
    Field,
}

/// Classifies a line. One shared function for all three scans (sectioning / finding fields /
/// finding blocks), so "does a self-closing line open" cannot be fixed in one place only.
fn classify(line: &str) -> Line<'_> {
    let trimmed = line.trim();
    if let Some(open) = trimmed.strip_prefix('<') {
        if trimmed.ends_with('>') {
            return Line::Leaf;
        }
        return Line::Open(open.split_whitespace().next().unwrap_or(""));
    }
    if trimmed == ">" {
        Line::Close
    } else {
        Line::Field
    }
}

/// Take marker at depth 1 (`TAKE` / `TAKE SEL` / `TAKE NULL` / `TAKE NULL SEL`).
/// Fields such as `TAKECOLOR` / `TAKEFX_NCH` start with `TAKE` but are not the whole word.
fn is_take_marker(line: &str) -> bool {
    let mut words = line.split_whitespace();
    words.next() == Some("TAKE") && words.all(|word| matches!(word, "SEL" | "NULL"))
}

/// Validates the basic shape of the chunk and cuts out all take field areas.
pub(super) fn sections(lines: &[&str]) -> Result<Vec<TakeSection>, String> {
    let scan = scan(lines)?;
    if scan.sections.is_empty() {
        return Err("item state has no take".into());
    }
    Ok(scan.sections)
}

/// Whether the text is one complete item chunk (not a prefix truncated by the host at the
/// buffer size). Truncation always leaves an unclosed block; a good chunk always closes. It does
/// not require a take inside: it answers "was reading finished", and clipboard copy uses it
/// for take-less items too. See the docs page.
pub(super) fn is_complete_item_state(text: &str) -> bool {
    if check_budget(text).is_err() {
        return false;
    }
    let lines: Vec<&str> = text.lines().collect();
    scan(&lines).is_ok()
}

struct Scan {
    sections: Vec<TakeSection>,
}

fn scan(lines: &[&str]) -> Result<Scan, String> {
    let mut stack: Vec<&str> = Vec::new();
    let mut sections: Vec<TakeSection> = Vec::new();
    let mut current: Option<usize> = None;
    let mut item_seen = false;
    let mut item_closed = false;
    for (index, line) in lines.iter().enumerate() {
        match classify(line) {
            Line::Field => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if item_closed {
                    // Content after ITEM: not a complete item chunk.
                    return Err("item state continues past the ITEM block".into());
                }
                if stack.len() == 1 && is_take_marker(trimmed) {
                    if let Some(start) = current.take() {
                        push_section(&mut sections, start, index);
                    }
                    current = Some(index + 1);
                }
            }
            Line::Open(kind) => {
                if item_closed {
                    return Err("item state continues past the ITEM block".into());
                }
                if stack.len() >= 64 {
                    return Err("item state nesting budget exceeded".into());
                }
                if stack.is_empty() {
                    if item_seen || kind != "ITEM" {
                        return Err("item state must contain exactly one ITEM block".into());
                    }
                    item_seen = true;
                    current = Some(index + 1);
                } else if kind == "ITEM" {
                    return Err("nested ITEM state is unsupported".into());
                }
                stack.push(kind);
            }
            // A self-closing line leaves the stack depth alone but must still be inside ITEM.
            Line::Leaf => {
                if item_closed {
                    return Err("item state continues past the ITEM block".into());
                }
            }
            Line::Close => {
                if stack.pop().is_none() {
                    return Err("unbalanced item state".into());
                }
                if stack.is_empty() {
                    if let Some(start) = current.take() {
                        push_section(&mut sections, start, index);
                    }
                    item_closed = true;
                }
            }
        }
    }
    if !stack.is_empty() || !item_seen {
        return Err("unbalanced or missing item state".into());
    }
    // Keep only field areas that are really a take. In a multi-take item the span between `<ITEM`
    // and the first marker holds item-level fields, and `TAKE NULL` is an empty slot. Judge by
    // content (the take's own `GUID`), not position: both host styles (first take with or
    // without a marker) work, and the item-level span cannot pose as "take 0".
    sections.retain(|section| field(lines, section, "GUID").is_some());
    Ok(Scan { sections })
}

/// Only a non-empty field area counts as a take (the first marker of a multi-take item cuts an
/// empty range).
fn push_section(sections: &mut Vec<TakeSection>, start: usize, end: usize) {
    if start < end {
        sections.push(TakeSection { start, end });
    }
}

pub(super) fn section_with_guid(lines: &[&str], take_guid: &str) -> Result<TakeSection, String> {
    if take_guid.is_empty() {
        return Err("host take identity missing".into());
    }
    let mut found: Option<TakeSection> = None;
    for section in sections(lines)? {
        let Some(index) = field(lines, &section, "GUID") else {
            continue;
        };
        if lines[index].split_whitespace().nth(1) != Some(take_guid) {
            continue;
        }
        if found.is_some() {
            // Two takes with one GUID mean a corrupt chunk; never pick one to write.
            return Err("item state repeats the take identity".into());
        }
        found = Some(section);
    }
    found.ok_or_else(|| "the host item does not hold the bound take".to_string())
}

pub(super) fn field(lines: &[&str], section: &TakeSection, name: &str) -> Option<usize> {
    let mut depth = 0usize;
    for index in section.start..section.end.min(lines.len()) {
        match classify(lines[index]) {
            Line::Open(_) => depth += 1,
            Line::Leaf => {}
            Line::Close => depth = depth.saturating_sub(1),
            Line::Field => {
                if depth == 0 && lines[index].split_whitespace().next() == Some(name) {
                    return Some(index);
                }
            }
        }
    }
    None
}

/// Depth-0 blocks in a field area (`<PITCHENV>` / `<SOURCE>` / `<TAKEFX>` ...).
pub(super) fn block(lines: &[&str], section: &TakeSection, kind: &str) -> Option<Block> {
    let mut depth = 0usize;
    let mut open: Option<usize> = None;
    for index in section.start..section.end.min(lines.len()) {
        match classify(lines[index]) {
            Line::Open(name) => {
                if depth == 0 && open.is_none() && name == kind {
                    open = Some(index);
                }
                depth += 1;
            }
            Line::Leaf => {}
            Line::Close => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    if let Some(start) = open.take() {
                        return Some(Block { start, end: index });
                    }
                }
            }
            Line::Field => {}
        }
    }
    None
}

/// Shape summary of a (possibly incomplete) item state, for logging when the host's chunk is
/// unusable. Shape, not full text: a chunk can carry plugin state and file paths (tens of KB
/// to MB); see the docs page for what distinguishes truncated / extra close / not an item chunk.
pub(super) fn describe_shape(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let mut depth = 0_i32;
    let mut lowest = 0_i32;
    for line in &lines {
        match classify(line) {
            Line::Open(_) => depth += 1,
            Line::Leaf => {}
            Line::Close => {
                depth -= 1;
                lowest = lowest.min(depth);
            }
            Line::Field => {}
        }
    }
    let clip = |line: &str| -> String {
        if line.chars().count() <= 60 {
            line.to_owned()
        } else {
            line.chars().take(60).collect::<String>() + "…"
        }
    };
    format!(
        "{} bytes, {} non-empty lines, depth_end={}, depth_min={}, first={:?}, last={:?}",
        text.len(),
        lines.len(),
        depth,
        lowest,
        lines
            .first()
            .map_or(String::new(), |line| clip(line.trim())),
        lines.last().map_or(String::new(), |line| clip(line.trim())),
    )
}

/// Byte budget of this chunk (same cap as `item_chunk::MAX_ITEM_CHUNK_BYTES`).
pub(super) fn check_budget(chunk: &str) -> Result<(), String> {
    if chunk.is_empty() || chunk.len() > MAX_ITEM_CHUNK_BYTES || chunk.contains('\0') {
        return Err("invalid or oversized REAPER item state".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
