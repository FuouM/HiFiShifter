//! Class ID encoding choice and the host text form, pinned separately from interface IIDs.
//!
//! Interface IIDs are compared byte by byte by the host and must match the platform SDK
//! `INLINE_UID` expansion (`platform_iid`); class IDs are identities written into projects and need
//! "the same identity textualizes to the same string on both platforms". They happen to choose the
//! same layout function for different reasons, so each has its own case.

use super::*;
use hifishifter_plugin::vst3_abi::{uid_be, uid_guid};

/// The host textualization rule (matching REAPER): Windows uses COM/GUID, others word-wise big endian.
fn host_text(cid: &Tuid) -> String {
    if cfg!(windows) {
        let word = |range: std::ops::Range<usize>| -> u32 {
            let mut bytes = [0u8; 4];
            bytes.copy_from_slice(&cid[range]);
            u32::from_le_bytes(bytes)
        };
        format!(
            "{:08X}{:04X}{:04X}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
            word(0..4),
            u16::from_le_bytes([cid[4], cid[5]]),
            u16::from_le_bytes([cid[6], cid[7]]),
            cid[8],
            cid[9],
            cid[10],
            cid[11],
            cid[12],
            cid[13],
            cid[14],
            cid[15]
        )
    } else {
        cid.iter().map(|byte| format!("{byte:02X}")).collect()
    }
}

/// Class IDs encode the same words with the platform `INLINE_UID`.
#[test]
fn class_ids_are_encoded_per_platform_from_one_word_set() {
    assert_eq!(PROCESSOR_CID, platform_iid(PROCESSOR_WORDS));
    assert_eq!(CONTROLLER_CID, platform_iid(CONTROLLER_WORDS));
    assert_eq!(FACTORY_CID, platform_iid(FACTORY_WORDS));
    if cfg!(windows) {
        assert_eq!(PROCESSOR_CID, uid_guid(PROCESSOR_WORDS));
    } else {
        assert_eq!(PROCESSOR_CID, uid_be(PROCESSOR_WORDS));
    }
}

/// No Windows byte may change: it is the identity existing projects already use. The 0.2.0 Windows
/// product froze the class ID as `uid_guid` bytes, which is exactly `platform_iid` on Windows.
#[test]
fn the_windows_bytes_stay_exactly_what_every_saved_project_uses() {
    if cfg!(windows) {
        assert_eq!(
            PROCESSOR_CID,
            uid_guid([0x9C3A_4F17, 0x1E8B, 0x4D02, 0xB7A1_3C6E])
        );
        assert_eq!(
            CONTROLLER_CID,
            uid_guid([0x9C3A_4F18, 0x1E8B, 0x4D02, 0xB7A1_3C6E])
        );
        assert_eq!(
            FACTORY_CID,
            uid_guid([0x9C3A_4F19, 0x1E8B, 0x4D02, 0xB7A1_3C6E])
        );
    }
}

/// Every platform must textualize the processor identity to the same string. REAPER writes it into
/// the project and `reaper-vstplugins64.ini`; it is also the string existing Windows projects use,
/// so a red case means cross-platform and backward compatibility broke.
#[test]
fn every_platform_derives_the_same_textual_identity() {
    assert_eq!(
        host_text(&PROCESSOR_CID),
        "9C3A4F1700001E8B00004D02B7A13C6E"
    );
    // The controller / main factory are the other two values: they must differ.
    assert_ne!(host_text(&PROCESSOR_CID), host_text(&CONTROLLER_CID));
    assert_ne!(host_text(&PROCESSOR_CID), host_text(&FACTORY_CID));
    assert_ne!(host_text(&CONTROLLER_CID), host_text(&FACTORY_CID));
}
