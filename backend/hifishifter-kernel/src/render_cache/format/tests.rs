use super::*;

fn sample_payload(frames: u32) -> Vec<f32> {
    (0..frames as usize * 2)
        .map(|i| (i as f32 * 0.001).sin())
        .collect()
}

/// Production-style read (pipeline fingerprint and checksum; no length cap for in-memory data).
fn read<R: Read>(reader: &mut R, hash: u64, sample_rate: u32) -> io::Result<LoadedEntry> {
    read_entry(
        reader,
        hash,
        sample_rate,
        crate::synth_clip_cache::RENDER_PIPELINE_VERSION,
        true,
        None,
    )
}

/// Read with payload verification off (the length self-check must still run).
fn read_without_checksum<R: Read>(
    reader: &mut R,
    hash: u64,
    sample_rate: u32,
) -> io::Result<LoadedEntry> {
    read_entry(
        reader,
        hash,
        sample_rate,
        crate::synth_clip_cache::RENDER_PIPELINE_VERSION,
        false,
        None,
    )
}

#[test]
fn entry_round_trips_with_two_stems_and_take_id() {
    let primary = sample_payload(64);
    let secondary = sample_payload(64);
    let mut buf: Vec<u8> = Vec::new();
    write_entry(
        &mut buf,
        EntryKind::Rendered,
        48_000,
        0xDEAD_BEEF_0000_0001,
        42,
        crate::synth_clip_cache::RENDER_PIPELINE_VERSION,
        Some("take-1"),
        &primary,
        Some(&secondary),
    )
    .expect("write");

    let mut cursor = std::io::Cursor::new(&buf);
    let loaded = read(&mut cursor, 0xDEAD_BEEF_0000_0001, 48_000).expect("read");
    assert_eq!(loaded.header.kind, EntryKind::Rendered);
    assert_eq!(loaded.header.frames, 64);
    assert_eq!(loaded.header.take_id.as_deref(), Some("take-1"));
    assert_eq!(loaded.primary, primary);
    assert_eq!(loaded.secondary.as_deref(), Some(secondary.as_slice()));
}

#[test]
fn entry_round_trips_without_secondary_stem() {
    let primary = sample_payload(16);
    let mut buf: Vec<u8> = Vec::new();
    write_entry(
        &mut buf,
        EntryKind::Noise,
        44_100,
        7,
        0,
        crate::synth_clip_cache::RENDER_PIPELINE_VERSION,
        None,
        &primary,
        None,
    )
    .expect("write");

    let mut cursor = std::io::Cursor::new(&buf);
    let loaded = read(&mut cursor, 7, 44_100).expect("read");
    assert_eq!(loaded.header.kind, EntryKind::Noise);
    assert!(loaded.secondary.is_none());
    assert_eq!(loaded.primary, primary);
}

#[test]
fn truncated_payload_is_rejected() {
    let primary = sample_payload(64);
    let mut buf: Vec<u8> = Vec::new();
    write_entry(
        &mut buf,
        EntryKind::Rendered,
        48_000,
        9,
        0,
        crate::synth_clip_cache::RENDER_PIPELINE_VERSION,
        None,
        &primary,
        None,
    )
    .expect("write");

    // Truncated tail: read must fail (length self-check or checksum, whichever fires first).
    buf.truncate(buf.len() - 16);
    let mut cursor = std::io::Cursor::new(&buf);
    assert!(read(&mut cursor, 9, 48_000).is_err());
}

#[test]
fn corrupted_payload_fails_checksum() {
    let primary = sample_payload(32);
    let mut buf: Vec<u8> = Vec::new();
    write_entry(
        &mut buf,
        EntryKind::Rendered,
        48_000,
        11,
        0,
        crate::synth_clip_cache::RENDER_PIPELINE_VERSION,
        None,
        &primary,
        None,
    )
    .expect("write");
    let last = buf.len() - 1;
    buf[last] ^= 0xFF;

    let mut cursor = std::io::Cursor::new(&buf);
    assert!(read(&mut cursor, 11, 48_000).is_err());
    // With the checksum off the content is not verified (length still is); perf trade-off only.
    let mut cursor = std::io::Cursor::new(&buf);
    assert!(read_without_checksum(&mut cursor, 11, 48_000).is_ok());
}

#[test]
fn mismatched_param_hash_or_sample_rate_is_rejected() {
    let primary = sample_payload(8);
    let mut buf: Vec<u8> = Vec::new();
    write_entry(
        &mut buf,
        EntryKind::Rendered,
        48_000,
        13,
        0,
        crate::synth_clip_cache::RENDER_PIPELINE_VERSION,
        None,
        &primary,
        None,
    )
    .expect("write");

    let mut cursor = std::io::Cursor::new(&buf);
    assert!(read(&mut cursor, 14, 48_000).is_err());
    let mut cursor = std::io::Cursor::new(&buf);
    assert!(read(&mut cursor, 13, 44_100).is_err());
}

#[test]
fn pipeline_version_mismatch_is_rejected() {
    // Pipeline fingerprint mismatch = old implementation output: reject even if key hashes match.
    let primary = sample_payload(8);
    let mut buf: Vec<u8> = Vec::new();
    write_entry(
        &mut buf,
        EntryKind::Rendered,
        48_000,
        17,
        0,
        crate::synth_clip_cache::RENDER_PIPELINE_VERSION + 1,
        None,
        &primary,
        None,
    )
    .expect("write");

    let mut cursor = std::io::Cursor::new(&buf);
    assert!(read(&mut cursor, 17, 48_000).is_err());
}
