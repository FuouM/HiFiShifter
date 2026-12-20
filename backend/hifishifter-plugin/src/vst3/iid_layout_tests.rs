//! The IID bytes sent to the host must match the platform's `INLINE_UID` expansion exactly.
//!
//! Design notes: docs/backend/hifishifter-plugin/vst3/iid_layout_tests.md

use super::*;

/// Expected values come verbatim from `INLINE_UID` of `IReaperHostApplication`
/// (`reaper_vst3_interfaces.h`); the interface whose absence breaks the ARA identity chain.
#[test]
fn the_platform_iid_matches_the_inline_uid_macro() {
    const WORDS: [u32; 4] = [0x79655E36, 0x77EE4267, 0xA573FEF7, 0x4912C27C];

    #[cfg(windows)]
    const EXPECTED: [u8; 16] = [
        0x36, 0x5E, 0x65, 0x79, // word 1 little-endian
        0xEE, 0x77, 0x67, 0x42, // word 2 split into two u16
        0xA5, 0x73, 0xFE, 0xF7, // word 3 big-endian
        0x49, 0x12, 0xC2, 0x7C, // word 4 big-endian
    ];
    #[cfg(not(windows))]
    const EXPECTED: [u8; 16] = [
        0x79, 0x65, 0x5E, 0x36, // every word big-endian
        0x77, 0xEE, 0x42, 0x67, //
        0xA5, 0x73, 0xFE, 0xF7, //
        0x49, 0x12, 0xC2, 0x7C, //
    ];

    assert_eq!(platform_iid(WORDS), EXPECTED);
    assert_eq!(
        iid_layout(),
        if cfg!(windows) {
            "com-guid"
        } else {
            "big-endian"
        }
    );
}

/// The fallback "other layout" must really differ and mirror `platform_iid`.
#[test]
fn the_alternate_iid_is_the_other_layout_of_the_same_words() {
    const WORDS: [u32; 4] = [0x58E595CC, 0xDB2D4969, 0x8B6AAF8C, 0x36A664E5];

    #[cfg(windows)]
    let expected = uid_be(WORDS);
    #[cfg(not(windows))]
    let expected = uid_guid(WORDS);

    assert_eq!(alternate_iid(WORDS), expected);
    assert_ne!(platform_iid(WORDS), alternate_iid(WORDS));
}
