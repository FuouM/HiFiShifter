use super::*;

const TAKE: &str = "{AAAAAAAA-1111-2222-3333-444444444444}";
const SIBLING: &str = "{DDDDDDDD-1111-2222-3333-444444444444}";

fn chunk() -> String {
    format!(
            "<ITEM\nPOSITION 0\nLENGTH 1\nIGUID {{BBBBBBBB-1111-2222-3333-444444444444}}\nSOFFS 0\nGUID {TAKE}\n<SOURCE WAVE\nFILE \"a.wav\"\n>\n>\n"
        )
}

/// Multi-take item: this take first, a sibling after (each with its own SOURCE and envelope).
fn multi_take_chunk() -> String {
    format!(
        "<ITEM\nPOSITION 0\nLENGTH 1\nIGUID {{BBBBBBBB-1111-2222-3333-444444444444}}\n\
             SOFFS 0\nGUID {TAKE}\n<SOURCE WAVE\nFILE \"a.wav\"\n>\n\
             TAKE\nGUID {SIBLING}\nSOFFS 3\n<PITCHENV\n  PT 0 5 0\n>\n\
             <SOURCE WAVE\nFILE \"b.wav\"\n>\n>\n"
    )
}

#[test]
fn a_take_without_an_envelope_reads_as_absent() {
    let pitch = read_take_pitch(&chunk(), TAKE).unwrap();
    assert!(!pitch.present);
    assert!(pitch.points.is_empty());
}

/// Write then read back: points and values match exactly; text before the block is unchanged.
#[test]
fn writing_and_reading_the_envelope_round_trips() {
    let points = [
        EnvelopePoint::new(0.0, 0.0),
        EnvelopePoint::new(0.5, 2.0),
        EnvelopePoint::new(1.0, 2.0),
    ];
    let text = rewrite_take_pitch(&chunk(), TAKE, &points).unwrap();
    assert!(text.contains("<PITCHENV"));
    assert!(text.contains("DEFSHAPE 0 3 -1"), "{text}");
    assert!(text.contains("PT 0.50000000000000000 2.00000000000000000 0"));
    let read = read_take_pitch(&text, TAKE).unwrap();
    assert!(read.present);
    assert_eq!(read.points, points);
    // Existing fields are preserved verbatim.
    assert!(text.contains("SOFFS 0"));
    assert!(text.contains("FILE \"a.wav\""));
}

#[test]
fn writing_an_empty_envelope_removes_the_block() {
    let points = [EnvelopePoint::new(0.0, 1.0)];
    let with = rewrite_take_pitch(&chunk(), TAKE, &points).unwrap();
    let without = rewrite_take_pitch(&with, TAKE, &[]).unwrap();
    assert!(!without.contains("PITCHENV"));
    assert!(!read_take_pitch(&without, TAKE).unwrap().present);
}

/// The u domain excludes source start and reverse mirroring: for a take with a 30 s source
/// start and a reverse flag, the written PT must stay 0 / 1. Adding SOFFS or mirroring once
/// shifts the whole curve (confirmed on a real host).
#[test]
fn the_envelope_is_written_in_playback_time_without_the_source_offset() {
    let shifted = format!(
            "<ITEM\nPOSITION 0\nLENGTH 1\nSOFFS 30\nGUID {TAKE}\n<SOURCE SECTION\nLENGTH 1\nMODE 3\nSTARTPOS 0\n<SOURCE WAVE\nFILE \"a.wav\"\n>\n>\n>\n"
        );
    let points = [EnvelopePoint::new(0.0, 0.0), EnvelopePoint::new(1.0, 2.0)];
    let text = rewrite_take_pitch(&shifted, TAKE, &points).unwrap();
    assert!(
        text.contains("PT 0.00000000000000000 0.00000000000000000 0"),
        "{text}"
    );
    assert!(
        text.contains("PT 1.00000000000000000 2.00000000000000000 0"),
        "{text}"
    );
    assert!(!text.contains("PT 30"), "源起点不得进入包络坐标：{text}");
    assert!(text.contains("SOFFS 30"), "源起点必须逐字保留：{text}");
    assert_eq!(read_take_pitch(&text, TAKE).unwrap().points, points);
}

/// Multi-take item: only the GUID-matching take changes; the sibling's envelope is untouched.
/// Core regression: take FX most often sits on one take of a multi-take item, and the old path
/// returned "the host item has more than one take".
#[test]
fn a_multi_take_item_rewrites_only_the_take_with_the_matching_guid() {
    let points = [EnvelopePoint::new(0.0, 0.0), EnvelopePoint::new(1.0, 12.0)];
    let text = rewrite_take_pitch(&multi_take_chunk(), TAKE, &points).unwrap();
    // This take's envelope was written.
    assert_eq!(read_take_pitch(&text, TAKE).unwrap().points, points);
    // The sibling's envelope is preserved (PT 0 5 0 still present and still its own).
    let sibling = read_take_pitch(&text, SIBLING).unwrap();
    assert!(sibling.present);
    assert_eq!(sibling.points, [EnvelopePoint::new(0.0, 5.0)]);
    // Source file and SOFFS were not moved.
    assert!(text.contains("FILE \"a.wav\""));
    assert!(text.contains("FILE \"b.wav\""));
    assert!(text.contains("SOFFS 3"));
    // This take's envelope sits after its own SOURCE, not after the sibling's.
    let inserted = text.find("PT 1.00000000000000000").unwrap();
    let sibling_source = text.find("FILE \"b.wav\"").unwrap();
    assert!(inserted < sibling_source, "{text}");
}

#[test]
fn refuses_identity_mismatch_and_nonfinite_points() {
    let points = [EnvelopePoint::new(0.0, 1.0)];
    assert!(
        rewrite_take_pitch(&chunk(), "{EEEEEEEE-1111-2222-3333-444444444444}", &points).is_err()
    );
    assert!(rewrite_take_pitch(&chunk(), TAKE, &[EnvelopePoint::new(f64::NAN, 1.0)]).is_err());
}
