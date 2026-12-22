//! Process-wide ARA runtime: the ARA factory plus the companion association.
//!
//! Design notes: docs/backend/hifishifter-plugin/runtime.md

use ara2_bridge::companion::CompanionFactory;
use ara2_bridge::core::ApiGeneration;
use ara2_bridge::core::AraError;
use ara2_bridge::core::PlaybackTransformationFlags;
use ara2_bridge::plugin::{Factory, FactoryBuilder, FactoryCapabilities, PluginBuilder};
use hifishifter_plugin_core::sync::MutexExt;
use std::sync::OnceLock;

/// Read-only cross-thread wrapper around a `Factory`.
///
/// The factory is the resident backing of the ARA callbacks and must stay readable for the
/// whole process; we only read it (generation, companion association), so `Sync` is sound.
pub struct StaticFactory(
    // Only read by the test-only ABI assertions (`factory_raw`).
    #[allow(dead_code)] &'static Factory,
);

impl StaticFactory {
    /// Read-only pointer to the ARA factory record (test-only; see the design notes).
    #[cfg(any(test, feature = "test-support"))]
    pub fn factory_raw(&self) -> *const ara2_bridge::sys::ARAFactory {
        self.0.as_raw()
    }
}

// SAFETY: see the `StaticFactory` doc comment.
unsafe impl Send for StaticFactory {}
// SAFETY: see the `StaticFactory` doc comment.
unsafe impl Sync for StaticFactory {}

/// Process-wide runtime: the ARA factory (leaked until exit) plus the companion association.
pub struct Runtime {
    // Only read by the test-only ABI assertions; the `OnceLock` owns it in product builds.
    #[allow(dead_code)]
    pub factory: StaticFactory,
    pub companion: CompanionFactory<'static>,
}

/// Lowest ARA generation this platform can declare: 2.0 Draft where the headers expose it,
/// otherwise 2.0 Final (aarch64 cannot declare Draft, and the runtime would not build).
pub(crate) fn lowest_supported_generation() -> ApiGeneration {
    if ApiGeneration::V2Draft.supported_on_target() {
        ApiGeneration::V2Draft
    } else {
        ApiGeneration::V2Final
    }
}

/// Factory capabilities: advertise only what we really honour. `CONTENT_FADES` is
/// deliberately absent (we do not render host-delegated fades) and no analyzeable content
/// types are declared.
fn factory_capabilities() -> FactoryCapabilities {
    FactoryCapabilities::default().with_playback_transformations(
        PlaybackTransformationFlags::TIMESTRETCH | PlaybackTransformationFlags::REFLECT_TEMPO,
    )
}

impl Runtime {
    /// Reuses the same ARA factory under the association ID of another plug-in format
    /// (VST3: processor class name; CLAP: descriptor ID). Never duplicate the factory.
    pub fn companion_for(&self, id: &str) -> Result<CompanionFactory<'static>, AraError> {
        // SAFETY: the factory is leaked until process exit, so the pointer stays readable.
        unsafe { CompanionFactory::from_raw(id, &*self.factory.0.as_raw()) }
    }

    fn init() -> Result<Runtime, AraError> {
        let factory = FactoryBuilder::new(
            hifishifter_plugin_core::FACTORY_ID,
            hifishifter_plugin_core::ARCHIVE_ID,
        )
        .display(
            hifishifter_plugin_core::CLASS_NAME,
            "HiFiShifter",
            "https://github.com/ARounder-183/HiFiShifter",
            crate::VERSION,
        )
        // Range [2.0 Draft, 2.0 Final]: every generation a host may request must fall inside
        // it, because a failed negotiation is silent and the host gets a null controller
        // (Cubase 15 crashes on it). Rationale: see the design notes.
        .generations(lowest_supported_generation(), ApiGeneration::V2Final)
        // Must advertise `REFLECT_TEMPO`: the library silently returns a null region when the
        // host's flags are not a subset of this set, so the clip would vanish (design notes).
        // The kernel applies the host-delegated boundary envelope; head/tail add no extension.
        .capabilities(factory_capabilities())
        // One model per document controller; sharing would mix documents (design 4.1).
        .document_controller(|| {
            // Proves generation negotiation passed (validated before this closure runs).
            log::info!("[ara] host requested a document controller");
            let mut model = crate::ara::model::ModelHandle::new();
            let head_tail = model.head_tail();
            let session = model.session();
            let playback = session.clone();
            // T8: one ledger per document controller, created here so a reopened project
            // never inherits the previous controller's counts. The builder adopts the same
            // handle below, so both views read one set of counters.
            let ledger = std::sync::Arc::new(ara2_bridge::plugin::GraphLedger::default());
            model.adopt_ledger(ledger.clone());
            let builder = PluginBuilder::new(model).graph_ledger(ledger);
            // Change-notification channel: hosts storing only deltas lose data without it.
            session.set_update_emitter(builder.update_emitter());
            // If adapter creation fails, skip the snapshot capability (see `publish_head_tail`).
            let builder = match head_tail {
                Some(adapter) => builder.realtime_head_tail(adapter),
                None => builder,
            };
            builder
                // Archive registration: the host stores plug-in state through the ARA archive
                // callbacks. Partial persistence covers whole and filtered archives; the
                // provider is bound to this closure's document session.
                .partial_persistence(crate::ara::persistence::ArchivePersistence::new(&session))
                .controller_identity(move |key| session.register(key))
                .host_playback(move |handle| {
                    crate::log_line(&format!(
                        "ARA host playback control available={}",
                        handle.is_some()
                    ));
                    // The bridge calls this on the thread that created the document
                    // controller, which is the thread `PlaybackRequestHandle` guards on;
                    // store both together (see `render::document::PlaybackEndpoint`).
                    let endpoint = handle.map(|handle| crate::render::document::PlaybackEndpoint {
                        thread: std::thread::current().id(),
                        handle,
                        supersession: std::sync::Arc::new(
                            crate::editor::host_threads::SupersessionDomain::new(),
                        ),
                    });
                    *playback.playback.lock_or_recover() = endpoint;
                })
                .build()
        })
        .build()?;
        let factory: &'static Factory = Box::leak(Box::new(factory));
        // Log what we advertise; `ARAFactory` is packed, so read fields by value.
        {
            // SAFETY: the factory is leaked until exit; `read_unaligned` accepts any alignment.
            let raw = unsafe { std::ptr::read_unaligned(factory.as_raw()) };
            let lowest = raw.lowestSupportedApiGeneration;
            let highest = raw.highestSupportedApiGeneration;
            let transformations = raw.supportedPlaybackTransformationFlags;
            let analyzeable = raw.analyzeableContentTypesCount;
            log::warn!(
                "[ara] factory advertised: generations={lowest}..={highest} \
                 transformations={transformations:#x} analyzeableContentTypes={analyzeable}"
            );
        }
        // SAFETY: the factory is leaked until exit, so the `ARAFactory` behind `as_raw`
        // lives as long as the factory.
        let companion = unsafe {
            CompanionFactory::from_raw(hifishifter_plugin_core::CLASS_NAME, &*factory.as_raw())?
        };
        log::warn!("[ara] factory built; companion association ready");
        Ok(Runtime {
            factory: StaticFactory(factory),
            companion,
        })
    }
}

static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();

/// Returns the runtime, or `None` if init failed (cached, so hosts cannot trigger rebuilds).
pub fn runtime() -> Option<&'static Runtime> {
    RUNTIME
        .get_or_init(|| match Runtime::init() {
            Ok(runtime) => Some(runtime),
            Err(error) => {
                log::error!("[ara] runtime init failed: {error:?}");
                None
            }
        })
        .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Invariant: by default no analyzeable content type is advertised (a false declaration).
    #[test]
    fn the_default_capabilities_advertise_no_analysis() {
        let runtime = Runtime::init().unwrap();
        // SAFETY: the factory is leaked until exit; copy the packed struct out, then read fields.
        let raw = unsafe { std::ptr::read_unaligned(runtime.factory.0.as_raw()) };
        let analyzeable = raw.analyzeableContentTypesCount;
        let transformations = raw.supportedPlaybackTransformationFlags;
        assert_eq!(analyzeable, 0, "不得广告任何可分析内容类型");
        assert_eq!(
            transformations as u32,
            (PlaybackTransformationFlags::TIMESTRETCH | PlaybackTransformationFlags::REFLECT_TEMPO)
                .bits()
        );
    }

    /// Invariant: the advertised transformation set is exactly what the plug-in honours
    /// (`CONTENT_FADES` is not honoured, so it is not advertised).
    #[test]
    fn native_factory_advertises_exactly_the_transformations_it_honours() {
        let runtime = Runtime::init().unwrap();
        let raw = unsafe { &*runtime.factory.0.as_raw() };
        let advertised = PlaybackTransformationFlags::from_bits_retain(
            raw.supportedPlaybackTransformationFlags as u32,
        );
        let honoured =
            PlaybackTransformationFlags::TIMESTRETCH | PlaybackTransformationFlags::REFLECT_TEMPO;
        assert_eq!(
            advertised.bits(),
            honoured.bits(),
            "广告集合必须恰好是能履行的那些位（CONTENT_FADES 不履行，因此不广告）"
        );
        // By contract a host only sets advertised bits; even out of range, create degrades
        // instead of dropping.
        assert!(advertised.contains(honoured));
    }
}
