//! Container of the plug-in state payload: an `HFS5` header plus deflate.
//!
//! Design notes: docs/backend/hifishifter-plugin/state_codec.md

use std::io::{Read, Write};

/// Container magic; the reader accepts only it, or old JSON starting with `{`.
pub(crate) const STATE_MAGIC: &[u8; 4] = b"HFS5";

/// Hard limit of one state payload (**after decompression**); deflate ratios are unbounded, so
/// a corrupt file could otherwise force arbitrary allocations.
pub(crate) const MAX_EDITS_BYTES: usize = 4 * 1024 * 1024;

/// Payloads shorter than this are stored as bare JSON (a deflate header would only grow them).
const COMPRESS_THRESHOLD: usize = 1024;

const FLAG_RAW: u8 = 0;
const FLAG_DEFLATE: u8 = 1;

/// Encodes a serializable state into container bytes.
pub(crate) fn encode<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, String> {
    let json = serde_json::to_vec(value).map_err(|error| error.to_string())?;
    if json.len() > MAX_EDITS_BYTES {
        return Err(format!(
            "plugin state is {} bytes, over the {} byte budget",
            json.len(),
            MAX_EDITS_BYTES
        ));
    }
    let uncompressed_len = u32::try_from(json.len())
        .map_err(|_| "plugin state does not fit the container header".to_owned())?;
    let mut out = Vec::with_capacity(json.len() / 4 + 9);
    out.extend_from_slice(STATE_MAGIC);
    if json.len() < COMPRESS_THRESHOLD {
        out.push(FLAG_RAW);
        out.extend_from_slice(&uncompressed_len.to_le_bytes());
        out.extend_from_slice(&json);
        return Ok(out);
    }
    let mut encoder =
        flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(&json)
        .map_err(|error| error.to_string())?;
    let compressed = encoder.finish().map_err(|error| error.to_string())?;
    out.push(FLAG_DEFLATE);
    out.extend_from_slice(&uncompressed_len.to_le_bytes());
    out.extend_from_slice(&compressed);
    Ok(out)
}

/// Restores container bytes into a JSON document: the `HFS5` container or v4-and-earlier bare
/// JSON. Anything else is an error, never silently an empty state.
pub(crate) fn decode(bytes: &[u8]) -> Result<serde_json::Value, String> {
    if let Some(rest) = bytes.strip_prefix(STATE_MAGIC.as_slice()) {
        return decode_container(rest);
    }
    let trimmed = bytes
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .map(|start| &bytes[start..])
        .unwrap_or_default();
    if trimmed.first() == Some(&b'{') {
        // v4 and earlier: bare JSON.
        return serde_json::from_slice(trimmed).map_err(|error| error.to_string());
    }
    Err("unrecognised plugin state container".into())
}

fn decode_container(rest: &[u8]) -> Result<serde_json::Value, String> {
    if rest.len() < 5 {
        return Err("plugin state container is truncated".into());
    }
    let flags = rest[0];
    let expected = u32::from_le_bytes(rest[1..5].try_into().unwrap_or([0; 4])) as usize;
    let payload = &rest[5..];
    if expected > MAX_EDITS_BYTES {
        return Err(format!(
            "plugin state claims {expected} bytes, over the {MAX_EDITS_BYTES} byte budget"
        ));
    }
    let json = match flags {
        FLAG_RAW => payload.to_vec(),
        FLAG_DEFLATE => {
            let mut out = Vec::with_capacity(expected);
            // `take(expected + 1)`: the limit must apply while reading, not after inflating.
            flate2::read::DeflateDecoder::new(payload)
                .take(expected as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|error| error.to_string())?;
            out
        }
        other => return Err(format!("unknown plugin state container flag {other}")),
    };
    if json.len() != expected {
        return Err(format!(
            "plugin state length mismatch: header says {expected}, payload is {}",
            json.len()
        ));
    }
    serde_json::from_slice(&json).map_err(|error| error.to_string())
}

/// Test helper: parses any host-visible state byte block into the `EditState` JSON document
/// (an `HFSSTATE` container or bare `EditState` bytes). Gated like its caller, by
/// `test-support` as well as `cfg(test)`.
#[cfg(any(test, feature = "test-support"))]
pub fn decode_component_state_json(bytes: &[u8]) -> serde_json::Value {
    let state = hifishifter_plugin_core::component_state::ComponentState::decode(bytes)
        .expect("component state should decode");
    decode(&state.edits).expect("edit state should decode")
}

#[cfg(test)]
mod tests {
    use super::{decode, encode, MAX_EDITS_BYTES, STATE_MAGIC};

    fn small() -> serde_json::Value {
        serde_json::json!({"version": 5, "edits": {"revision": 1}})
    }

    /// Small payloads are not compressed but are still containers (one read path).
    #[test]
    fn a_small_payload_round_trips_without_compression() {
        let value = small();
        let bytes = encode(&value).unwrap();
        assert!(bytes.starts_with(STATE_MAGIC));
        assert_eq!(bytes[4], 0, "小载荷用裸 JSON 标志");
        assert_eq!(decode(&bytes).unwrap(), value);
    }

    /// Large payloads are compressed and round-trip value for value.
    #[test]
    fn a_large_payload_round_trips_through_deflate() {
        // 10,000 samples of one default value: the shape of a real project.
        let values = vec![-1.0f32; 10_000];
        let value = serde_json::json!({ "curves": { "dyn": values } });
        let bytes = encode(&value).unwrap();
        assert_eq!(bytes[4], 1, "大载荷用 deflate 标志");
        assert!(
            bytes.len() < 4096,
            "重复默认值必须压得很小，实际 {} 字节",
            bytes.len()
        );
        assert_eq!(decode(&bytes).unwrap(), value);
    }

    /// Bare v4 JSON must stay readable.
    #[test]
    fn a_legacy_json_payload_is_readable() {
        let legacy = br#"  {"version":4,"edits":{"revision":7}}"#;
        let value = decode(legacy).unwrap();
        assert_eq!(value["version"], 4);
        assert_eq!(value["edits"]["revision"], 7);
    }

    /// Garbage input is an explicit error, not an empty state.
    #[test]
    fn garbage_is_rejected_with_an_actionable_message() {
        assert!(decode(b"").is_err());
        assert!(decode(b"\x00\x01\x02").is_err());
        assert!(decode(b"HFS5").is_err(), "截断的头");
        assert!(decode(b"HFS5\x09\x00\x00\x00\x00").is_err(), "未知 flag");
    }

    /// A declared length that differs from the real one is an error (no best-effort parse).
    #[test]
    fn a_length_mismatch_is_rejected() {
        let mut bytes = encode(&small()).unwrap();
        bytes[5] = bytes[5].wrapping_add(1);
        assert!(decode(&bytes).is_err());
    }

    /// A deflate bomb is stopped while reading.
    #[test]
    fn a_bomb_is_stopped_by_the_header_budget() {
        let mut header = Vec::from(*STATE_MAGIC);
        header.push(1);
        header.extend_from_slice(&(MAX_EDITS_BYTES as u32 + 1).to_le_bytes());
        assert!(decode(&header).is_err());
    }
}
