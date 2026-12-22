//! Regression of the VST3 factory class declaration.
//!
//! The three entries (`getClassInfo` / `getClassInfo2` / `getClassInfoUnicode`) share
//! [`super::class_declaration`]; these cases pin "same source". Drift in any entry keeps the host
//! from pairing the ARA main factory with the processor (`PClassInfo.name` must equal
//! `ARAFactory.plugInName`), with the symptom "plugin loads but never enters ARA".

use super::*;
use ara2_bridge::companion::vst3::ffi::ara2_vst3_release;
use ara2_bridge::core::ApiGeneration;
use hifishifter_plugin::vst3_abi::uid_guid;
use std::ffi::CStr;

/// Reads a `[c_char; N]` field (`c_char` is `i8` on Windows, so reinterpret as bytes first).
fn cstr_field(field: &[std::ffi::c_char]) -> String {
    // SAFETY: the caller passes a fixed-size buffer with valid address and length.
    let bytes = unsafe { std::slice::from_raw_parts(field.as_ptr().cast::<u8>(), field.len()) };
    CStr::from_bytes_until_nul(bytes)
        .expect("字段必须以 NUL 结尾")
        .to_str()
        .expect("字段必须是 UTF-8")
        .to_owned()
}

/// Reads a `[u16; N]` field (UTF-16).
fn wide_field(field: &[u16]) -> String {
    let end = field.iter().position(|unit| *unit == 0).unwrap_or(0);
    String::from_utf16(&field[..end]).expect("字段必须是合法 UTF-16")
}

/// The same class read through the three entries must be identical, including the UTF-16/UTF-8
/// round trip.
#[test]
fn every_class_info_entry_agrees_on_the_same_declaration() {
    for index in 0..=2 {
        let declaration = class_declaration(index).expect("三个类别都必须有声明");
        // SAFETY: all three structs are POD; zero them before the entries fill them.
        let mut ascii: PClassInfo = unsafe { std::mem::zeroed() };
        let mut ascii2: PClassInfo2 = unsafe { std::mem::zeroed() };
        let mut wide: PClassInfoW = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe { factory_get_class_info(std::ptr::null_mut(), index, &mut ascii) },
            K_RESULT_OK
        );
        assert_eq!(
            unsafe { factory_get_class_info2(std::ptr::null_mut(), index, &mut ascii2) },
            K_RESULT_OK
        );
        assert_eq!(
            unsafe {
                factory_get_class_info_unicode(
                    std::ptr::null_mut(),
                    index,
                    (&mut wide as *mut PClassInfoW).cast(),
                )
            },
            K_RESULT_OK
        );
        assert_eq!(ascii.cid, declaration.cid);
        assert_eq!(ascii2.cid, declaration.cid);
        assert_eq!(wide.cid, declaration.cid);
        // category / name are identical byte/unit wise in the three entries.
        assert_eq!(cstr_field(&ascii.category), declaration.category);
        let name = cstr_field(&ascii.name);
        assert_eq!(name, declaration.name);
        assert_eq!(
            wide_field(&wide.name),
            name,
            "UTF-16 与 UTF-8 两个入口的类名必须一致，否则宿主配不上 ARA 主工厂与处理器"
        );
        // `PClassInfo` is the slim version: only cid / category / name.
        assert_eq!(ascii.cardinality, K_MANY_INSTANCES);
        assert_eq!(ascii2.cardinality, K_MANY_INSTANCES);
        assert_eq!(wide.cardinality, K_MANY_INSTANCES);
        // Extended fields must match in the two rich entries too.
        assert_eq!(
            cstr_field(&ascii2.sub_categories),
            declaration.sub_categories
        );
        assert_eq!(cstr_field(&wide.sub_categories), declaration.sub_categories);
        assert_eq!(ascii2.class_flags, declaration.class_flags);
        assert_eq!(wide.class_flags, declaration.class_flags);
        assert_eq!(cstr_field(&ascii2.vendor), declaration.vendor);
        assert_eq!(wide_field(&wide.vendor), declaration.vendor);
        assert_eq!(cstr_field(&ascii2.version), declaration.version);
        assert_eq!(wide_field(&wide.version), declaration.version);
    }
}

/// The processor class name must equal the `plugInName` the ARA factory declares: `ARAVST3.h`
/// requires it and the host pairs `ARA::IMainFactory` with `IAudioProcessor` by it.
#[test]
fn the_processor_class_name_matches_the_ara_factory_plug_in_name() {
    let runtime = hifishifter_plugin::runtime::runtime().expect("进程级 ARA 运行时必须可建");
    // SAFETY: the factory is leaked until process end; the pointer is valid for the whole case.
    let factory = unsafe { &*runtime.factory.factory_raw() };
    // SAFETY: `plugInName` is a NUL-terminated C string held by the factory.
    let plug_in_name = unsafe { CStr::from_ptr(factory.plugInName) }
        .to_str()
        .expect("plugInName 必须是合法 UTF-8");
    let declaration = class_declaration(0).expect("处理器类别必须存在");
    assert_eq!(
        declaration.name, plug_in_name,
        "处理器类名与 ARA 工厂 plugInName 不一致 ⇒ 宿主无法把两者配成一对"
    );
}

/// The ARA main factory category string must come from the adapter (same source as the shim).
#[test]
fn the_main_factory_category_comes_from_the_companion_shim() {
    let declaration = class_declaration(1).expect("主工厂类别必须存在");
    // SAFETY: the adapter returns a resident NUL-terminated C string.
    let expected = unsafe { CStr::from_ptr(ara2_vst3_main_factory_category()) };
    assert_eq!(
        declaration.category.as_bytes(),
        expected.to_bytes(),
        "类别串漂移会让宿主找不到 ARA 主工厂"
    );
    assert_eq!(declaration.category, "ARA Main Factory Class");
}

/// `IPluginFactory3` must be queryable: Cubase queries it actively and `K_NO_INTERFACE` tells the
/// host the factory has none of the interface versions it knows.
#[test]
fn plugin_factory3_is_queryable() {
    let factory = get_plugin_factory();
    let mut out = std::ptr::null_mut();
    let iid = uid_guid(IID_IPLUGIN_FACTORY3);
    // SAFETY: factory is a resident singleton and out is a writable output slot.
    let result = unsafe { factory_query_interface(factory, iid.as_ptr(), &mut out) };
    assert_eq!(result, K_RESULT_OK, "IPluginFactory3 必须命中");
    assert_eq!(out, factory, "必须返回工厂对象本身");
    // SAFETY: gives back the extra reference taken above.
    unsafe { factory_release(factory) };

    // Unimplemented interfaces must still answer `K_NO_INTERFACE` (relaxing must not mean accepting
    // everything).
    let mut miss = std::ptr::null_mut();
    let unknown = [
        0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF,
        0x00,
    ];
    let result = unsafe { factory_query_interface(factory, unknown.as_ptr(), &mut miss) };
    assert_eq!(result, K_NO_INTERFACE);
    assert!(miss.is_null());
}

/// Invariant: the declared ARA generation range must cover real hosts without exceeding the
/// contract we fulfil.
///
/// Upper bound 2.0 Final, not the library default 2.3 Final: 2.3 promises persistent-state change
/// notifications through `ARAModelUpdateControllerInterface`, which this plugin never sends. Lower
/// bound 2.0 Draft: the SDK lists Studio One / Logic Pro / Cubase·Nuendo / Cakewalk / REAPER /
/// Melodyne for it, and a failed negotiation is silent (the factory returns null to a host that does
/// not check it; Cubase 15 crashed that way inside `araservice.dll`). `host_handshake_tests` pins
/// the same thing from the host's view.
#[test]
fn the_advertised_ara_generation_range_covers_hosts_and_stays_honest() {
    let runtime = hifishifter_plugin::runtime::runtime().expect("进程级 ARA 运行时必须可建");
    // `ARAFactory` is a packed struct (1-byte aligned on Windows), so fields cannot be referenced
    // directly (E0793); copy it out whole, as the library `raw_copy` does.
    // SAFETY: the factory is leaked until process end; read_unaligned accepts any alignment.
    let factory = unsafe { std::ptr::read_unaligned(runtime.factory.factory_raw()) };
    // Read by value: referencing packed fields is undefined behaviour and `assert_eq!` takes
    // references, so copy the two values into locals first.
    let lowest = factory.lowestSupportedApiGeneration;
    let highest = factory.highestSupportedApiGeneration;
    // Not hardcoded to V2Draft: the aarch64 ARA headers do not expose enum values before 2.0 Final
    // (see `runtime::lowest_supported_generation`); the lower bound is "the lowest this platform can
    // give".
    let expected_lowest = if ApiGeneration::V2Draft.supported_on_target() {
        ApiGeneration::V2Draft
    } else {
        ApiGeneration::V2Final
    };
    assert_eq!(
        lowest,
        expected_lowest.as_raw(),
        "最低代数必须是本平台能声明的最低一代（x86_64 上就是覆盖 Cubase/Nuendo 的 2.0 Draft）"
    );
    assert_eq!(
        highest,
        ApiGeneration::V2Final.as_raw(),
        "最高代数一旦高于 2.0 Final，就是在宣称我们并不实现的 2.3 变更通知契约"
    );
}

/// Invariant: `createInstance` hands out only the interface the host really requested. For an
/// unsupported IID the object must be destroyed with `kNoInterface`; handing out the main interface
/// unconditionally made hosts call with the wrong vtable and crash in their own code.
#[test]
fn the_main_factory_instance_honours_the_requested_iid() {
    let factory = get_plugin_factory();
    let cid = FACTORY_CID.as_ptr();

    // Unsupported IID => explicit refusal and no pointer handed out.
    let unknown = [
        0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF,
        0x00,
    ];
    let mut rejected = std::ptr::null_mut();
    let result = unsafe {
        factory_create_instance(factory, cid.cast(), unknown.as_ptr().cast(), &mut rejected)
    };
    assert_eq!(result, K_NO_INTERFACE, "不受支持的 IID 必须回 kNoInterface");
    assert!(rejected.is_null(), "拒绝时不得交出对象");

    // Supported: both FUnknown (base) and ARA::IMainFactory must be delivered.
    let main_factory = ara_iid_words(Ara2Vst3InterfaceKind::MainFactory)
        .expect("适配器必须声明 IMainFactory 的 IID");
    for words in [IID_FUNKNOWN, main_factory] {
        let iid = uid_guid(words);
        let mut out = std::ptr::null_mut();
        let result =
            unsafe { factory_create_instance(factory, cid.cast(), iid.as_ptr().cast(), &mut out) };
        assert_eq!(result, K_RESULT_OK, "受支持的 IID 必须交付");
        assert!(!out.is_null());
        // The delivered reference is released by the host (this test).
        let mut remaining = 0;
        // SAFETY: out is the owning COM reference this case just obtained.
        unsafe { ara2_vst3_release(out, &mut remaining) };
    }
    // SAFETY: gives back the extra factory reference taken by `get_plugin_factory`.
    unsafe { factory_release(factory) };
}

/// The three class IDs must differ, be non-zero and differ from the probe-era ASCII form. They used
/// to be 16 ASCII bytes like `HFSARAProbe.Prc1`, which look like names but are the plugin identity
/// in host projects: "pairwise different" guards copy-paste, "not the old value" guards a rename
/// that changed only the constant name.
#[test]
fn the_class_ids_are_distinct_and_no_longer_the_probe_ones() {
    let ids = [PROCESSOR_CID, CONTROLLER_CID, FACTORY_CID];
    for (index, id) in ids.iter().enumerate() {
        assert!(
            id.iter().any(|byte| *byte != 0),
            "class id #{index} must not be all zeroes"
        );
        for other in ids.iter().skip(index + 1) {
            assert_ne!(id, other, "class ids must be pairwise distinct");
        }
    }
    for legacy in [
        *b"HFSARAProbe.Prc1",
        *b"HFSARAProbe.Ctl1",
        *b"HFSARAProbe.Fac1",
    ] {
        assert!(
            !ids.contains(&legacy),
            "a class id still carries the probe-era value: {:?}",
            String::from_utf8_lossy(&legacy)
        );
    }
}
