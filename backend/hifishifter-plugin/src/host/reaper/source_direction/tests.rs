use super::*;

const TAKE: &str = "{AAAAAAAA-1111-2222-3333-444444444444}";

fn chunk() -> String {
    format!(
            "<ITEM\nPOSITION 2.0\nLENGTH 4.0\nSEL 1\nIGUID {{BBBBBBBB-1111-2222-3333-444444444444}}\n\
             SOFFS 1.5\nPLAYRATE 1 1 0\nGUID {TAKE}\n\
             <SOURCE WAVE\nFILE \"C:/audio/take.wav\"\nGUID {{CCCCCCCC-1111-2222-3333-444444444444}}\n>\n>\n"
        )
}

/// Reverse: only the SECTION header and SOFFS change; other lines stay byte for byte.
#[test]
fn reversing_wraps_the_source_and_rewrites_only_soffs() {
    let rewrite = rewrite_take_direction(&chunk(), TAKE, &DirectionEdit::reversed(2.5, 0.0))
        .expect("reverse write");
    assert!(rewrite.contains("<SOURCE SECTION\n"));
    assert!(rewrite.contains("LENGTH 2.50000000000000000\n"));
    assert!(rewrite.contains("MODE 3\n"));
    assert!(rewrite.contains("STARTPOS 0.00000000000000000\n"));
    assert!(rewrite.contains("SOFFS 0.00000000000000000\n"));
    // The source is still the same one; file path and GUID are kept as is.
    assert!(rewrite.contains("<SOURCE WAVE"));
    assert!(rewrite.contains("C:/audio/take.wav"));
    assert!(rewrite.contains("POSITION 2.0"));
    assert!(rewrite.contains("PLAYRATE 1 1 0"));
}

/// Cancel reverse: removes the SECTION, SOFFS returns to the forward start; repeating is idempotent.
#[test]
fn un_reversing_unwraps_the_section_idempotently() {
    let reversed =
        rewrite_take_direction(&chunk(), TAKE, &DirectionEdit::reversed(2.5, 0.0)).unwrap();
    let forward = rewrite_take_direction(&reversed, TAKE, &DirectionEdit::forward(1.5)).unwrap();
    assert!(!forward.contains("SOURCE SECTION"));
    assert!(forward.contains("SOFFS 1.50000000000000000"));
    assert!(forward.contains("<SOURCE WAVE"));
    let again = rewrite_take_direction(&forward, TAKE, &DirectionEdit::forward(1.5)).unwrap();
    assert_eq!(again, forward);
}

fn multi_take_chunk() -> String {
    format!(
        "<ITEM\nPOSITION 2.0\nLENGTH 4.0\nIGUID {{BBBBBBBB-1111-2222-3333-444444444444}}\n\
             SOFFS 1.5\nGUID {TAKE}\n<SOURCE WAVE\nFILE \"a.wav\"\n>\n\
             TAKE\nGUID {{DDDDDDDD-1111-2222-3333-444444444444}}\nSOFFS 0.25\n\
             <SOURCE WAVE\nFILE \"b.wav\"\n>\n>\n"
    )
}

/// Multi-take item: only the SOURCE and SOFFS of the GUID-matching take change.
/// Core regression: take FX can sit on a non-active take (a multi-take item), and the old path
/// rejected it ("reversing is only supported for single-take items"): "reverse does nothing".
#[test]
fn a_multi_take_item_reverses_only_the_take_with_the_matching_guid() {
    let rewrite = rewrite_take_direction(
        &multi_take_chunk(),
        TAKE,
        &DirectionEdit::reversed(2.5, 0.0),
    )
    .expect("reverse write");
    assert!(rewrite.contains("<SOURCE SECTION\n"));
    assert!(rewrite.contains("MODE 3\n"));
    // The sibling's source, SOFFS and own blocks are all kept as is.
    assert!(rewrite.contains("SOFFS 0.25\n"), "{rewrite}");
    assert!(rewrite.contains("FILE \"b.wav\""));
    // Exactly one SECTION (wrapping only this take's source).
    assert_eq!(rewrite.matches("<SOURCE SECTION").count(), 1);
    // Cancelling reverse returns the original text (idempotent round trip).
    let forward = rewrite_take_direction(&rewrite, TAKE, &DirectionEdit::forward(1.5)).unwrap();
    assert!(!forward.contains("SOURCE SECTION"));
    assert!(forward.contains("SOFFS 1.50000000000000000\n"));
}

/// Identity mismatch, non-finite values and bad structure must be rejected: better "unchanged".
#[test]
fn refuses_identity_mismatch_and_malformed_state() {
    for (label, chunk, guid, edit) in [
        (
            "identity",
            chunk(),
            "{EEEEEEEE-1111-2222-3333-444444444444}",
            DirectionEdit::reversed(1.0, 0.0),
        ),
        ("nan", chunk(), TAKE, DirectionEdit::forward(f64::NAN)),
        (
            "bad-section",
            chunk(),
            TAKE,
            DirectionEdit::reversed(0.0, 0.0),
        ),
        (
            "truncated",
            "<ITEM\nPOSITION 0\n".to_string(),
            TAKE,
            DirectionEdit::forward(0.0),
        ),
    ] {
        assert!(
            rewrite_take_direction(&chunk, guid, &edit).is_err(),
            "{label} 必须被拒绝"
        );
    }
}
