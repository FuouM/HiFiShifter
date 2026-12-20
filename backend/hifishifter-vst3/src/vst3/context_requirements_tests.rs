//! ABI and semantics regression of `IProcessContextRequirements`: pins the 4-slot vtable layout.
//!
//! Design notes: docs/backend/hifishifter-vst3/vst3/context_requirements_tests.md

use super::*;
use hifishifter_plugin::vst3_abi::uid_guid;
use std::sync::atomic::Ordering;

/// The sub-object pointer must really point at the vtbl field embedded in the object and map back
/// to its owner.
fn context_requirements_ptr(processor: *mut Processor) -> *mut c_void {
    let mut out = std::ptr::null_mut();
    // SAFETY: processor is the live object base; the IID and output slot live for this call.
    let result = unsafe {
        component_query_interface(
            processor.cast(),
            uid_guid(IID_IPROCESS_CONTEXT_REQUIREMENTS).as_ptr().cast(),
            &mut out,
        )
    };
    assert_eq!(result, K_RESULT_OK, "必须命中 IProcessContextRequirements");
    assert!(!out.is_null(), "命中就必须给出真实子对象指针");
    out
}

/// Layout contract: `getProcessContextRequirements` must sit in slot 4 (index 3). This encodes the
/// SDK fact "the interface inherits `FUnknown` directly" as a machine-checkable constraint.
#[test]
fn the_requirements_method_occupies_the_fourth_slot_of_an_funknown_vtable() {
    assert_eq!(
        std::mem::offset_of!(ProcessContextRequirementsVtbl, base),
        0,
        "FUnknown 的三个槽必须位于 vtbl 开头"
    );
    assert_eq!(
        std::mem::offset_of!(
            ProcessContextRequirementsVtbl,
            get_process_context_requirements
        ),
        3 * std::mem::size_of::<*const std::ffi::c_void>(),
        "getProcessContextRequirements 必须是第 4 个槽（下标 3）—— \
         它继承 FUnknown 而非 IAudioProcessor，槽 3 不是 setBusArrangements"
    );
}

/// Gets the sub-object through the real `queryInterface` and reads the mask the way a host does.
#[test]
fn the_host_reads_the_mask_through_the_real_query_interface_path() {
    let mut processor = Processor::create().expect("测试环境必须能建处理器");
    let base = (&mut *processor) as *mut Processor;
    let subobject = context_requirements_ptr(base);

    // SAFETY: subobject is the address of the embedded vtbl field, whose vtbl is a resident static
    // table.
    let table = unsafe { &**(subobject as *const *const ProcessContextRequirementsVtbl) };
    // SAFETY: slot 3 is proven to be getProcessContextRequirements by the layout case; the object
    // is alive.
    let mask = unsafe { (table.get_process_context_requirements)(subobject) };

    assert_eq!(
        mask,
        process_context_requirements(),
        "宿主读到的掩码必须与声明一致"
    );
    assert!(mask > 0, "返回 0 等于对宿主说'我什么都不要'");

    // Map back to the owner: the sub-object must differ from the base (else a host call on slot 3
    // would hit IComponent::initialize).
    assert_ne!(
        subobject as usize, base as usize,
        "子对象不能与组件基址重合"
    );
    // SAFETY: subobject is produced by this object and maps back to it.
    assert_eq!(
        unsafe { base_from_context_requirements(subobject) } as usize,
        base as usize,
        "必须能反解回正确的拥有者"
    );

    // The refcount is shared: release on the sub-object must land on the owner. The owner uses
    // `AtomicI32` (COM counts are signed) and the interface methods return `u32`; unify before
    // comparing.
    let before = unsafe { (*base).refcount.load(Ordering::Acquire) as u32 };
    // SAFETY: the sub-object and the owner share one atomic count.
    let after = unsafe { (table.base.add)(subobject) };
    assert_eq!(after, before + 1, "子对象 addRef 必须落在拥有者的计数上");
    // SAFETY: gives back the reference taken above.
    assert_eq!(unsafe { (table.base.release)(subobject) }, before);
}

/// The mask must contain every bit the plugin really reads, with the consumption point per bit
/// (asserted per bit, not as a magic number).
#[test]
fn the_mask_covers_every_field_the_plugin_consumes() {
    let mask = process_context_requirements();

    // kPlaying / kCycleActive: the stop criterion of `audio_process_inner` and a precondition of
    // Capture recording. Without this bit kPlaying is undefined (the SDK guarantees it only when
    // kNeedTransportState is declared).
    assert_ne!(
        mask & NEED_TRANSPORT_STATE,
        0,
        "kPlaying 是停播判据与 Capture 录制的前提，必须声明"
    );
    // kTempoValid / kTimeSigValid: the only source of `TransportClock::tempo()` /
    // `time_signature()`.
    assert_ne!(mask & NEED_TEMPO, 0, "TransportClock 的 BPM 依赖这一位");
    assert_ne!(
        mask & NEED_TIME_SIGNATURE,
        0,
        "TransportClock 的拍号依赖这一位"
    );
    // kSystemTimeValid / kContTimeValid: diagnostic readings.
    assert_ne!(mask & NEED_SYSTEM_TIME, 0, "诊断读数依赖 systemTime");
    assert_ne!(
        mask & NEED_CONTINUOUS_TIME_SAMPLES,
        0,
        "循环回卷的旁证依赖 continuousTimeSamples"
    );
    // Music position and loop: Capture range alignment and "record only the loop range".
    assert_ne!(mask & NEED_PROJECT_TIME_MUSIC, 0);
    assert_ne!(mask & NEED_CYCLE_MUSIC, 0);

    // Reverse: bits that are not consumed must not be declared; an extra bit costs the host work on
    // every audio block, an undetectable overhead.
    const NEED_SAMPLES_TO_NEXT_CLOCK: u32 = 1 << 5;
    const NEED_CHORD: u32 = 1 << 8;
    const NEED_FRAME_RATE: u32 = 1 << 9;
    assert_eq!(mask & NEED_CHORD, 0, "和弦识别按块计算，我们没有消费者");
    assert_eq!(
        mask & NEED_SAMPLES_TO_NEXT_CLOCK,
        0,
        "MIDI 时钟分辨率无消费者"
    );
    assert_eq!(mask & NEED_FRAME_RATE, 0, "SMPTE 帧率无消费者");
}

/// Two instances must get their own sub-object pointers (a shared static object would pass every
/// assertion above but give both the same address).
#[test]
fn two_instances_do_not_share_one_subobject() {
    let mut first = Processor::create().expect("测试环境必须能建处理器");
    let mut second = Processor::create().expect("测试环境必须能建处理器");
    let a = context_requirements_ptr((&mut *first) as *mut Processor);
    let b = context_requirements_ptr((&mut *second) as *mut Processor);
    assert_ne!(a as usize, b as usize, "子对象身份必须与实例一一对应");
}
