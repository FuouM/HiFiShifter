use super::*;

const TAKE_A: &str = "{AAAAAAAA-1111-2222-3333-444444444444}";
const TAKE_B: &str = "{BBBBBBBB-1111-2222-3333-444444444444}";

fn single() -> Vec<&'static str> {
    vec![
        "<ITEM",
        "POSITION 0",
        "LENGTH 1",
        "GUID {AAAAAAAA-1111-2222-3333-444444444444}",
        "<SOURCE WAVE",
        "FILE \"a.wav\"",
        ">",
        ">",
    ]
}

fn multi() -> Vec<&'static str> {
    vec![
        "<ITEM",
        "POSITION 0",
        "LENGTH 1",
        "GUID {AAAAAAAA-1111-2222-3333-444444444444}",
        "<SOURCE WAVE",
        "FILE \"a.wav\"",
        ">",
        "<PITCHENV",
        "PT 0 1 0",
        ">",
        "TAKE",
        "GUID {BBBBBBBB-1111-2222-3333-444444444444}",
        "SOFFS 2",
        "<SOURCE WAVE",
        "FILE \"b.wav\"",
        ">",
        ">",
    ]
}

/// Single take: the whole ITEM is one field area; `TAKE` markers play no part.
#[test]
fn a_single_take_item_is_one_section() {
    let lines = single();
    let sections = sections(&lines).unwrap();
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0].start, 1);
    assert_eq!(field(&lines, &sections[0], "GUID"), Some(3));
    assert_eq!(
        block(&lines, &sections[0], "SOURCE").map(|b| b.start),
        Some(4)
    );
}

/// Multi-take: each `TAKE` marker cuts once; fields and blocks land in their own areas.
#[test]
fn a_multi_take_item_splits_on_the_take_marker() {
    let lines = multi();
    let sections = sections(&lines).unwrap();
    assert_eq!(sections.len(), 2);
    let first = section_with_guid(&lines, TAKE_A).unwrap();
    let second = section_with_guid(&lines, TAKE_B).unwrap();
    assert_eq!(first, sections[0]);
    assert_eq!(second, sections[1]);
    // The second take's SOFFS and SOURCE exist only in its own field area.
    assert_eq!(field(&lines, &second, "SOFFS"), Some(12));
    assert_eq!(block(&lines, &second, "SOURCE").map(|b| b.start), Some(13));
    assert!(field(&lines, &first, "SOFFS").is_none());
    // The first take's envelope is not mistaken for the second's.
    assert!(block(&lines, &first, "PITCHENV").is_some());
    assert!(block(&lines, &second, "PITCHENV").is_none());
}

/// A missing or duplicate GUID must error, never fall back to "the first".
#[test]
fn an_unknown_or_duplicated_identity_is_refused() {
    let lines = multi();
    assert!(section_with_guid(&lines, "{CCCCCCCC-1111-2222-3333-444444444444}").is_err());
    assert!(section_with_guid(&lines, "").is_err());
    let mut duplicated = multi();
    duplicated[11] = "GUID {AAAAAAAA-1111-2222-3333-444444444444}";
    assert!(section_with_guid(&duplicated, TAKE_A).is_err());
}

const TAKE_C: &str = "{CCCCCCCC-1111-2222-3333-444444444444}";

/// A chunk with three takes whose markers are written differently (the host has these four forms).
fn marked(markers: [&str; 3], guids: [&str; 3]) -> String {
    let mut text = String::from(
        "<ITEM
POSITION 0
LENGTH 1
",
    );
    for (marker, guid) in markers.iter().zip(guids) {
        if !marker.is_empty() {
            text.push_str(marker);
            text.push('\n');
        }
        text.push_str("NAME take\n");
        text.push_str(&format!("GUID {guid}\n"));
        text.push_str("<SOURCE WAVE\nFILE \"a.wav\"\n>\n");
    }
    text.push_str(">\n");
    text
}

/// All four take marker forms must section. Regression for "this take is not in the item":
/// recognizing only bare `TAKE` made the active take's `TAKE SEL` an ordinary field, merging its
/// area into the previous take, so the bound take saw the previous GUID and the write-back failed.
#[test]
fn every_take_marker_variant_splits_the_sections() {
    let text = marked(["TAKE", "TAKE SEL", "TAKE NULL"], [TAKE_A, TAKE_B, TAKE_C]);
    let lines: Vec<&str> = text.lines().collect();
    let sections = sections(&lines).unwrap();
    assert_eq!(sections.len(), 3, "三种标记各切出一条 take");
    for guid in [TAKE_A, TAKE_B, TAKE_C] {
        let section = section_with_guid(&lines, guid).unwrap();
        let guid_line = field(&lines, &section, "GUID").unwrap();
        assert_eq!(lines[guid_line].split_whitespace().nth(1), Some(guid));
        // Each take's SOURCE exists only in its own field area.
        assert!(block(&lines, &section, "SOURCE").is_some(), "{guid}");
    }
    // Field areas do not overlap.
    assert!(sections.windows(2).all(|pair| pair[0].end <= pair[1].start));
}

/// Fields like `TAKECOLOR` / `TAKEFX_NCH` / `TAKE_FX_HAVE_NEW_PDC_AUTOMATION_BEHAVIOR` start with
/// `TAKE` but are not the whole word `TAKE`: they must not cut a new take.
#[test]
fn take_prefixed_fields_are_not_markers() {
    let text = "<ITEM\nPOSITION 0\nTAKE_FX_HAVE_NEW_PDC_AUTOMATION_BEHAVIOR 1\nTAKECOLOR 255 1\nTAKEFX_NCH 2\nGUID {AAAAAAAA-1111-2222-3333-444444444444}\n<SOURCE WAVE\nFILE \"a.wav\"\n>\n>\n";
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(sections(&lines).unwrap().len(), 1);
    assert!(section_with_guid(&lines, TAKE_A).is_ok());
}

/// A leaf block that closes on its own line neither opens nor closes. Treating it as "open"
/// leaves the stack one level deep at the end, the chunk is judged incomplete, and a good item
/// can no longer be written (pitch conversion and reverse fail). RPPXML does allow this form.
#[test]
fn a_self_closing_line_keeps_the_item_complete() {
    let lines = vec![
            "<ITEM",
            "POSITION 0",
            "GUID {AAAAAAAA-1111-2222-3333-444444444444}",
            "<SOURCE WAVE",
            "FILE \"a.wav\"",
            ">",
            "<TAKEFX",
            "<VST \"VST3: HiFiShifter\" HiFiShifter.vst3 0 \"\" 12345{ABCD} com.hifishifter.ara.archive>",
            ">",
            ">",
        ];
    let sections = sections(&lines).unwrap();
    assert_eq!(sections.len(), 1);
    assert!(is_complete_item_state(&lines.join("\n")));
    assert!(block(&lines, &sections[0], "TAKEFX").is_some());
    // A self-closing line does not disturb locating same-level fields.
    assert_eq!(field(&lines, &sections[0], "GUID"), Some(2));
}

/// A half chunk must be judged incomplete: the reader grows the buffer and retries instead of
/// treating good host data as bad.
#[test]
fn a_truncated_item_state_is_not_complete() {
    let truncated = "<ITEM\nPOSITION 0\nGUID {AAAAAAAA-1111-2222-3333-444444444444}\n<SOURCE WAVE\nFILE \"a.wav\"\n>\n";
    assert!(!is_complete_item_state(truncated));
    assert!(sections(&truncated.lines().collect::<Vec<_>>()).is_err());
    // The complete one is complete.
    assert!(is_complete_item_state(&single().join("\n")));
    // Content after ITEM => not one chunk.
    let trailing = format!("{}\n>", single().join("\n"));
    assert!(!is_complete_item_state(&trailing));
    // An item without take identity is still a complete chunk: clipboard copy ignores takes; the
    // criterion answers "was reading finished", not "can an envelope be written".
    assert!(is_complete_item_state("<ITEM\nPOSITION 0\nIGUID {A}\n>\n"));
}

#[test]
fn malformed_state_is_refused() {
    assert!(sections(&["<ITEM", "POSITION 0"]).is_err());
    assert!(sections(&["POSITION 0", ">"]).is_err());
    assert!(sections(&["<ITEM", "<ITEM", ">", ">"]).is_err());
    assert!(check_budget("").is_err());
}
