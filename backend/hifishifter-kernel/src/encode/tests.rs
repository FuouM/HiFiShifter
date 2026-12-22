use super::*;

#[test]
fn with_format_extension_replaces_known_extensions() {
    assert_eq!(
        with_format_extension("<ProjectName>.wav", OutputFormat::Mp3),
        "<ProjectName>.mp3"
    );
    assert_eq!(
        with_format_extension("song.MP3", OutputFormat::Flac),
        "song.flac"
    );
    assert_eq!(
        with_format_extension("a.b.Flac", OutputFormat::Wav),
        "a.b.wav"
    );
}

#[test]
fn with_format_extension_appends_when_unknown_or_missing() {
    assert_eq!(
        with_format_extension("track", OutputFormat::Flac),
        "track.flac"
    );
    assert_eq!(
        with_format_extension("track.bak", OutputFormat::Mp3),
        "track.bak.mp3"
    );
    // Relative path: only the last segment is replaced; directory segments are untouched.
    assert_eq!(
        with_format_extension("album.wav/track", OutputFormat::Mp3),
        "album.wav/track.mp3"
    );
    assert_eq!(
        with_format_extension("album/track.wav", OutputFormat::Mp3),
        "album/track.mp3"
    );
}

#[test]
fn wav_legacy_maps_bit_depths() {
    assert_eq!(OutputSpec::wav_legacy(16).wav.bit_depth, WavBitDepth::I16);
    assert_eq!(OutputSpec::wav_legacy(24).wav.bit_depth, WavBitDepth::I24);
    assert_eq!(OutputSpec::wav_legacy(32).wav.bit_depth, WavBitDepth::F32);
    assert_eq!(
        OutputSpec::wav_legacy(8).wav.bit_depth,
        WavBitDepth::F32,
        "非法位深回退 32f"
    );
}

#[test]
fn from_name_is_lenient() {
    assert_eq!(OutputFormat::from_name(" MP3 "), Some(OutputFormat::Mp3));
    assert_eq!(OutputFormat::from_name("ogg"), None);
    assert_eq!(DitherMode::from_name("tpdf"), Some(DitherMode::Tpdf));
    assert_eq!(DitherMode::from_name("noise"), None);
    assert_eq!(ChannelMode::from_name("MONO"), Some(ChannelMode::Mono));
    assert_eq!(ChannelMode::from_name("surround"), None);
}

#[test]
fn output_spec_defaults_match_documented_values() {
    let spec = OutputSpec::default();
    assert_eq!(spec.format, OutputFormat::Wav);
    assert_eq!(spec.channel_mode, ChannelMode::Stereo);
    assert_eq!(spec.dither, DitherMode::None);
    assert_eq!(spec.wav.bit_depth, WavBitDepth::F32);
    assert_eq!(spec.mp3.mode, Mp3BitrateMode::Vbr { quality_index: 2 });
    assert_eq!(spec.flac.compression_level, 5);
    assert_eq!(spec.flac.bit_depth, FlacBitDepth::I24);
}

#[test]
fn mp3_tags_normalized_trims_and_detects_empty() {
    let empty = Mp3Tags {
        title: Some("  ".to_string()),
        ..Default::default()
    };
    assert!(empty.normalized().is_none());
    let filled = Mp3Tags {
        artist: Some(" 秋浪 ".to_string()),
        ..Default::default()
    };
    assert_eq!(filled.normalized().unwrap().artist.as_deref(), Some("秋浪"));
}

#[test]
fn mp3_bitrate_mode_serializes_tagged_camel_case() {
    let cbr = Mp3BitrateMode::Cbr { bitrate_kbps: 320 };
    let json = serde_json::to_string(&cbr).unwrap();
    assert_eq!(json, r#"{"mode":"cbr","bitrateKbps":320}"#);
    let vbr = Mp3BitrateMode::Vbr { quality_index: 2 };
    let json = serde_json::to_string(&vbr).unwrap();
    assert_eq!(json, r#"{"mode":"vbr","qualityIndex":2}"#);
    let round: Mp3BitrateMode = serde_json::from_str(&json).unwrap();
    assert_eq!(round, vbr);
}
