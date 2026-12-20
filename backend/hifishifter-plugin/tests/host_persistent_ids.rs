//! Host non-ASCII (Chinese) audio object ID regression: original bytes are kept; the output
//! ASCII rule and the invalid-input defences are not relaxed.
use ara2_bridge::core::{
    ApiGeneration, AraBool, AudioModificationProperties, AudioSourceProperties,
};
use std::ffi::CString;

/// Replaces only the host ID fields of the safe fixture to mimic real non-ASCII REAPER input,
/// without bypassing the FFI attribute copy.
#[test]
fn source_and_modification_host_ids_preserve_utf8_identity() {
    let source =
        AudioSourceProperties::new(None, "source-ascii", 8820, 44100., 2, AraBool::new(false))
            .unwrap();
    let guard = source.as_ffi(ApiGeneration::V2Final).unwrap();
    let modification = AudioModificationProperties::new(None, "mod-ascii").unwrap();
    let modification_guard = modification.as_ffi();
    for text in ["E:\\音源\\ha.wav", "中文 ID 😀 组合e\u{301}"] {
        let id = CString::new(text).unwrap();
        // SAFETY: the raw struct and nested name/id have valid storage; declared sizes come from
        // the really generated FFI guard.
        let mut raw = unsafe { std::ptr::read(guard.as_ref().as_ptr()) };
        raw.persistentID = id.as_ptr();
        let owned = unsafe { AudioSourceProperties::copy_from_ffi(&raw) }.unwrap();
        assert_eq!(owned.persistent_id().as_bytes(), text.as_bytes());
        let mut raw_mod = unsafe { std::ptr::read(modification_guard.as_ref().as_ptr()) };
        raw_mod.persistentID = id.as_ptr();
        let owned_mod = unsafe { AudioModificationProperties::copy_from_ffi(&raw_mod) }.unwrap();
        assert_eq!(owned_mod.persistent_id(), text);
        assert!(
            AudioSourceProperties::new(None, text, 8820, 44100., 2, AraBool::new(false)).is_err(),
            "本插件生成ID仍遵守ASCII规范"
        );
        assert!(AudioModificationProperties::new(None, text).is_err());
    }
}
/// null / empty string / invalid UTF-8 are still rejected; no fake source identity for the
/// sake of host compatibility.
#[test]
fn invalid_host_persistent_ids_are_still_rejected() {
    let source =
        AudioSourceProperties::new(None, "valid", 1, 44100., 1, AraBool::new(false)).unwrap();
    let guard = source.as_ffi(ApiGeneration::V2Final).unwrap();
    for bytes in [vec![0], vec![0xff, 0]] {
        let mut raw = unsafe { std::ptr::read(guard.as_ref().as_ptr()) };
        raw.persistentID = bytes.as_ptr().cast();
        assert!(unsafe { AudioSourceProperties::copy_from_ffi(&raw) }.is_err());
    }
    let mut raw = unsafe { std::ptr::read(guard.as_ref().as_ptr()) };
    raw.persistentID = std::ptr::null();
    assert!(unsafe { AudioSourceProperties::copy_from_ffi(&raw) }.is_err());
}
