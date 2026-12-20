//! Component state container: edit state plus the Capture manifest.
//!
//! Design notes: docs/backend/hifishifter-plugin-core/component_state.md

/// Container magic number.
const MAGIC: &[u8; 8] = b"HFSSTATE";
/// Container version (single version: edits + manifest + Capture user edits).
const VERSION: u32 = 1;

/// Payload of one component state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComponentState {
    /// Output of `EditState::encode()`.
    pub edits: Vec<u8>,
    /// Capture manifest JSON; `None` = this instance has no Capture data.
    pub capture: Option<Vec<u8>>,
    /// Capture user edits JSON (see `editor::capture_edits`); `None` = no edits.
    pub capture_edits: Option<Vec<u8>>,
}

impl ComponentState {
    /// Encodes into the byte block the host stores.
    pub fn encode(&self) -> Vec<u8> {
        let capture = self.capture.as_deref().unwrap_or(&[]);
        let capture_edits = self.capture_edits.as_deref().unwrap_or(&[]);
        let mut out = Vec::with_capacity(
            MAGIC.len() + 16 + self.edits.len() + capture.len() + capture_edits.len(),
        );
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&(self.edits.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.edits);
        out.extend_from_slice(&(capture.len() as u32).to_le_bytes());
        out.extend_from_slice(capture);
        out.extend_from_slice(&(capture_edits.len() as u32).to_le_bytes());
        out.extend_from_slice(capture_edits);
        out
    }

    /// Decodes a byte block. Without the magic number the whole block is a bare `EditState`
    /// (the pre-versioning format).
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < MAGIC.len() || &bytes[..MAGIC.len()] != MAGIC {
            // Legacy format: the whole block is an `EditState`.
            return Ok(Self {
                edits: bytes.to_vec(),
                capture: None,
                capture_edits: None,
            });
        }
        let mut cursor = MAGIC.len();
        let version = read_u32(bytes, &mut cursor)?;
        // Only one version is accepted; reject explicitly with an actionable message.
        if version != VERSION {
            return Err(format!(
                "unsupported component state version {version} (this build writes {VERSION}); \
                 the state was written by a different build of this plug-in"
            ));
        }
        let edits_len = read_u32(bytes, &mut cursor)? as usize;
        let edits = take(bytes, &mut cursor, edits_len)?.to_vec();
        let capture_len = read_u32(bytes, &mut cursor)? as usize;
        // Zero length is equivalent to "no manifest" (`None` encodes as 0).
        let capture = if capture_len == 0 {
            None
        } else {
            Some(take(bytes, &mut cursor, capture_len)?.to_vec())
        };
        // Third segment: Capture user edits, length-prefixed, 0 = none. Never judge its
        // presence by the remaining length: that would misread truncation as "no edits".
        let cedits_len = read_u32(bytes, &mut cursor)? as usize;
        let capture_edits = if cedits_len == 0 {
            None
        } else {
            Some(take(bytes, &mut cursor, cedits_len)?.to_vec())
        };
        Ok(Self {
            edits,
            capture,
            capture_edits,
        })
    }
}

fn read_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32, String> {
    let slice = take(bytes, cursor, 4)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn take<'a>(bytes: &'a [u8], cursor: &mut usize, count: usize) -> Result<&'a [u8], String> {
    let end = cursor
        .checked_add(count)
        .filter(|end| *end <= bytes.len())
        .ok_or_else(|| "component state ends mid-field".to_owned())?;
    let slice = &bytes[*cursor..end];
    *cursor = end;
    Ok(slice)
}

#[cfg(test)]
mod tests;
