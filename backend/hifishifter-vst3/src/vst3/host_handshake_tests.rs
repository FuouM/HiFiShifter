//! Host handshake regression: generation negotiation -> document controller.
//!
//! Three silent failures stack on this chain: `initializeARAWithConfiguration` returns void, the
//! library folds a rejection into a null `createDocumentControllerWithDocument` result, and the host
//! does not check that null and writes through it (Cubase 15 crashed with a null pointer write in
//! `araservice.dll` this way). These cases drive the real factory the way a host does and pin "every
//! generation the host requests must get a real controller".

use ara2_bridge::core::ApiGeneration;
use ara2_bridge::plugin::{Factory, FactoryBuilder, PluginBuilder};
use ara2_bridge::sys::{ARADocumentControllerInstance, ARADocumentProperties};

/// The generation range declared in the production configuration, read back from the runtime
/// factory record (same source as `runtime.rs`, never copied as a literal).
fn advertised_range() -> (ApiGeneration, ApiGeneration) {
    let runtime = hifishifter_plugin::runtime::runtime().expect("进程级 ARA 运行时必须可建");
    // SAFETY: the factory is leaked until process end; `ARAFactory` is packed, so copy it out whole.
    let raw = unsafe { std::ptr::read_unaligned(runtime.factory.factory_raw()) };
    // Read by value (referencing packed fields is UB, see `factory_declaration_tests`).
    let lowest = raw.lowestSupportedApiGeneration;
    let highest = raw.highestSupportedApiGeneration;
    (
        ApiGeneration::try_from_raw(lowest).expect("生产工厂声明了未知的最低代数"),
        ApiGeneration::try_from_raw(highest).expect("生产工厂声明了未知的最高代数"),
    )
}

/// Builds a factory with the production configuration (same generation range) for these cases. The
/// singleton factory of `runtime()` cannot be reused because `initialize` succeeds only once per
/// factory.
fn probe_factory() -> &'static Factory {
    let (lowest, highest) = advertised_range();
    Box::leak(Box::new(
        FactoryBuilder::new("org.hfs.handshake.probe", "org.hfs.handshake.probe.archive")
            .display(
                hifishifter_plugin_core::CLASS_NAME,
                "HiFiShifter",
                "https://github.com/ARounder-183/HiFiShifter",
                crate::VERSION,
            )
            .generations(lowest, highest)
            .document_controller(|| {
                let model = hifishifter_plugin::ara::model::ModelHandle::new();
                let session = model.session();
                PluginBuilder::new(model)
                    .controller_identity(move |key| session.register(key))
                    .build()
            })
            .build()
            .expect("探针工厂必须可建"),
    ))
}

/// Requests a document controller the way a host does and returns the raw pointer (null means we
/// handed null to the host).
fn request_document_controller(factory: &Factory) -> *const ARADocumentControllerInstance {
    let mut fixture = hifishifter_plugin::test_support::HostFixture::new(vec![]);
    let host = fixture.instance();
    let properties = ARADocumentProperties {
        structSize: std::mem::size_of::<ARADocumentProperties>(),
        name: c"handshake".as_ptr(),
    };
    // SAFETY: fixture / properties live for this call; the factory backing lives as long as the
    // process.
    unsafe {
        (factory
            .raw_copy()
            .createDocumentControllerWithDocument
            .expect("工厂必须导出文档控制器构造器"))(&host, &properties)
    }
}

/// Gives back a controller created by these cases (otherwise the document stays in the process-wide
/// registry).
fn release_controller(raw: *const ARADocumentControllerInstance) {
    // SAFETY: the caller guarantees raw is a controller created here and not yet destroyed; the
    // factory returns a complete packed instance.
    let controller = unsafe { raw.read_unaligned() };
    // SAFETY: the controller was created by this call and the destroy entry exists.
    unsafe {
        ((*controller.documentControllerInterface)
            .destroyDocumentController
            .expect("控制器必须导出销毁入口"))(controller.documentControllerRef)
    };
}

/// Invariant: every ARA 2 generation real hosts request must get a real controller. The SDK
/// `ARAAPIGeneration` comments list Studio One / Logic Pro / Cubase·Nuendo / Cakewalk / REAPER /
/// Melodyne for 2.0 Draft (3) and Pro Tools for 2.0 Final (4).
#[test]
fn every_host_generation_in_our_range_yields_a_real_controller() {
    // Not hardcoded: the range is platform dependent (see `runtime::lowest_supported_generation`);
    // reading it back from the runtime factory record pins "what we declare we must deliver".
    let (lowest, highest) = advertised_range();
    let generations: Vec<_> = ApiGeneration::ALL
        .into_iter()
        .filter(|generation| *generation >= lowest && *generation <= highest)
        .collect();
    assert!(
        !generations.is_empty(),
        "声明区间 {lowest:?}..={highest:?} 里一代都没有"
    );
    let _registry = hifishifter_plugin::test_support::shared_assert_registry();
    for generation in generations {
        let factory = probe_factory();
        factory
            .entry()
            .initialize(
                generation,
                hifishifter_plugin::test_support::assert_address(),
            )
            .unwrap_or_else(|error| {
                panic!("{generation:?} 被拒了：{error} —— 宿主拿不到文档控制器，会拿着 null 继续写")
            });
        let raw = request_document_controller(factory);
        assert!(
            !raw.is_null(),
            "{generation:?} 必须拿到真实控制器：null 会被宿主直接写穿（Cubase 实测即如此）"
        );
        release_controller(raw);
        factory.entry().uninitialize().expect("工厂必须可注销");
    }
}

/// Invariant: a real controller is also returned when the host supplies no assert pointer. The
/// spec says hosts always provide it, but refusal is silent (void ABI) and hands a null controller
/// to the host, which then crashes in its own code; the address is only recorded and compared and
/// never called, so 0 merely means no debug assert hook.
#[test]
fn a_host_without_an_assert_address_still_gets_a_real_controller() {
    let _registry = hifishifter_plugin::test_support::exclusive_assert_registry();
    let factory = probe_factory();
    factory
        .entry()
        .initialize(ApiGeneration::V2Final, std::ptr::null_mut())
        .expect("缺少 assert 指针不得导致拒绝 —— 拒绝的后果是把 null 交给宿主");
    let raw = request_document_controller(factory);
    assert!(
        !raw.is_null(),
        "缺 assert 指针时仍必须拿到真实控制器，而不是 null"
    );
    release_controller(raw);
    factory.entry().uninitialize().expect("工厂必须可注销");
}

/// Invariant: a generation outside the declared range yields null for the host, the source of the
/// crash. It is not graceful degradation; this makes "the range must be wide enough" executable, and
/// explains where `every_host_generation_in_our_range_yields_a_real_controller` turns red.
#[test]
fn a_generation_outside_our_range_hands_the_host_a_null_controller() {
    let factory = probe_factory();
    let (lowest, _highest) = advertised_range();
    // ARA 1.0 Final: structurally outside our declared ARA 2 range.
    let outside = ApiGeneration::V1Final;
    assert!(
        outside < lowest,
        "本用例假定 ARA 1.0 落在声明区间之外；区间变了就要重选一个越界代数"
    );
    let rejected = factory
        .entry()
        .initialize(outside, hifishifter_plugin::test_support::assert_address());
    assert!(rejected.is_err(), "区间外的代数必须被拒（这正是问题所在）");
    let raw = request_document_controller(factory);
    assert!(
        raw.is_null(),
        "初始化被拒之后，`createDocumentControllerWithDocument` 会回 null 给宿主"
    );
}
