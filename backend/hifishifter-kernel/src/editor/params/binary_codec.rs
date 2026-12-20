//! PFB2 binary encoding of parameter frames.

/// PFB2 encoding entry reused by the plugin authority path.
pub fn encode_pfb2(orig: &[f32], edit: &[f32], edited: &[bool]) -> String {
    encode_param_frames_binary(orig, edit, edited)
}

/// Encodes the orig/edit f32 curves as Base64 binary, little-endian:
/// `[Header 16B: "PFB2"+count+flags+reserved][orig][edit][edited u8]`. The layout is planar
/// (all of orig, then all of edit), so the frontend can build zero-copy
/// `new Float32Array(buffer, offset, count)` views. It pairs with the frontend
/// `paramFramesBinaryCodec.ts`: change one side only together with the other.
pub fn encode_param_frames_binary(orig: &[f32], edit: &[f32], edited: &[bool]) -> String {
    use base64::Engine as _;

    debug_assert_eq!(orig.len(), edit.len(), "orig/edit length mismatch");
    debug_assert_eq!(orig.len(), edited.len(), "orig/edited length mismatch");
    let count = orig.len().min(edit.len()).min(edited.len());
    let orig = &orig[..count];
    let edit = &edit[..count];
    let edited = &edited[..count];

    let mut bytes = Vec::with_capacity(16 + count * 9);
    bytes.extend_from_slice(b"PFB2");
    bytes.extend_from_slice(&(count as u32).to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    for v in orig {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    for v in edit {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    for flag in edited {
        bytes.push(u8::from(*flag));
    }
    base64::engine::general_purpose::STANDARD.encode(bytes)
}
