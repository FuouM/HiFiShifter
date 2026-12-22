//! Test-only complete ARA host boundary: stable interface storage, real PCM reads, reader
//! lifetime counting, all optional controllers and an in-memory archive.
//!
//! Design notes: docs/backend/hifishifter-plugin/test_host.md

use ara2_bridge::sys::*;
use hifishifter_kernel::sync::RwLockExt;
use hifishifter_plugin_core::sync::MutexExt;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};

static mut ASSERT_FUNCTION: ARAAssertFunction = None;
/// Test factories of the same ARA generation must share one assert-function address.
pub fn assert_address() -> *mut ARAAssertFunction {
    &raw mut ASSERT_FUNCTION
}

/// Guards the process-wide ARA assert-address registry (`acquire_assertion` in
/// ara2-bridge-plugin), which allows one address per API generation at a time.
/// Tests run in parallel, so a test that registers an address other than
/// `assert_address()` collides with every concurrent factory of the same generation.
static ASSERT_REGISTRY: RwLock<()> = RwLock::new(());

/// Hold while a factory is initialized with `assert_address()`; such tests still run in parallel.
pub fn shared_assert_registry() -> RwLockReadGuard<'static, ()> {
    ASSERT_REGISTRY.read_or_recover()
}

/// Hold while a factory is initialized with any other assert address (null included).
pub fn exclusive_assert_registry() -> RwLockWriteGuard<'static, ()> {
    ASSERT_REGISTRY.write_or_recover()
}

pub struct HostFixture {
    pub planes: Vec<Vec<f32>>,
    pub created: AtomicUsize,
    pub destroyed: AtomicUsize,
    /// In-memory archive buffer: document data the plug-in writes is read back unchanged.
    archive_bytes: Mutex<Vec<u8>>,
    pub playback_start: AtomicUsize,
    pub playback_stop: AtomicUsize,
    pub playback_position: AtomicUsize,
    pub playback_position_bits: AtomicU64,
    pub model_updates: AtomicUsize,
    pub content_queries: AtomicUsize,
    pub archive_writes: AtomicUsize,
    pub archive_reads: AtomicUsize,
    audio: Box<ARAAudioAccessControllerInterface>,
    archiving: Box<ARAArchivingControllerInterface>,
    content: Box<ARAContentAccessControllerInterface>,
    model_update: Box<ARAModelUpdateControllerInterface>,
    playback: Box<ARAPlaybackControllerInterface>,
}

impl HostFixture {
    pub fn new(planes: Vec<Vec<f32>>) -> Box<Self> {
        Box::new(Self {
            planes,
            created: AtomicUsize::new(0),
            destroyed: AtomicUsize::new(0),
            archive_bytes: Mutex::new(Vec::new()),
            playback_start: AtomicUsize::new(0),
            playback_stop: AtomicUsize::new(0),
            playback_position: AtomicUsize::new(0),
            playback_position_bits: AtomicU64::new(0),
            model_updates: AtomicUsize::new(0),
            content_queries: AtomicUsize::new(0),
            archive_writes: AtomicUsize::new(0),
            archive_reads: AtomicUsize::new(0),
            audio: Box::new(ARAAudioAccessControllerInterface {
                structSize: std::mem::size_of::<ARAAudioAccessControllerInterface>(),
                createAudioReaderForSource: Some(create_reader),
                readAudioSamples: Some(read_samples),
                destroyAudioReader: Some(destroy_reader),
            }),
            archiving: Box::new(ARAArchivingControllerInterface {
                structSize: std::mem::size_of::<ARAArchivingControllerInterface>(),
                getArchiveSize: Some(archive_size),
                readBytesFromArchive: Some(archive_read),
                writeBytesToArchive: Some(archive_write),
                notifyDocumentArchivingProgress: Some(progress),
                notifyDocumentUnarchivingProgress: Some(progress),
                getDocumentArchiveID: Some(archive_id),
            }),
            content: Box::new(ARAContentAccessControllerInterface {
                structSize: std::mem::size_of::<ARAContentAccessControllerInterface>(),
                isMusicalContextContentAvailable: Some(content_unavailable_musical),
                getMusicalContextContentGrade: Some(content_grade_musical),
                createMusicalContextContentReader: Some(create_null_reader_musical),
                isAudioSourceContentAvailable: Some(content_unavailable_audio),
                getAudioSourceContentGrade: Some(content_grade_audio),
                createAudioSourceContentReader: Some(create_null_reader_audio),
                getContentReaderEventCount: Some(content_reader_event_count),
                getContentReaderDataForEvent: Some(content_reader_data),
                destroyContentReader: Some(destroy_content_reader),
            }),
            model_update: Box::new(ARAModelUpdateControllerInterface {
                structSize: std::mem::size_of::<ARAModelUpdateControllerInterface>(),
                notifyAudioSourceAnalysisProgress: Some(model_update_analysis_progress),
                notifyAudioSourceContentChanged: Some(model_update_source),
                notifyAudioModificationContentChanged: Some(model_update_modification),
                notifyPlaybackRegionContentChanged: Some(model_update_region),
                notifyDocumentDataChanged: Some(model_update_document),
            }),
            playback: Box::new(ARAPlaybackControllerInterface {
                structSize: std::mem::size_of::<ARAPlaybackControllerInterface>(),
                requestStartPlayback: Some(playback_start),
                requestStopPlayback: Some(playback_stop),
                requestSetPlaybackPosition: Some(playback_set_position),
                requestSetCycleRange: Some(playback_cycle_range),
                requestEnableCycle: Some(playback_enable_cycle),
            }),
        })
    }

    pub fn instance(&mut self) -> ARADocumentControllerHostInstance {
        let context = self as *mut Self;
        ARADocumentControllerHostInstance {
            structSize: std::mem::size_of::<ARADocumentControllerHostInstance>(),
            audioAccessControllerHostRef: context.cast(),
            audioAccessControllerInterface: &*self.audio,
            archivingControllerHostRef: context.cast(),
            archivingControllerInterface: &*self.archiving,
            contentAccessControllerHostRef: context.cast(),
            contentAccessControllerInterface: &*self.content,
            modelUpdateControllerHostRef: context.cast(),
            modelUpdateControllerInterface: &*self.model_update,
            playbackControllerHostRef: context.cast(),
            playbackControllerInterface: &*self.playback,
        }
    }

    /// Readers not yet released (must be 0, otherwise an object leaks).
    pub fn live_readers(&self) -> usize {
        self.created.load(Ordering::Acquire) - self.destroyed.load(Ordering::Acquire)
    }

    pub fn archived(&self) -> Vec<u8> {
        self.archive_bytes.lock_or_recover().clone()
    }

    pub fn context(&mut self) -> *mut c_void {
        (self as *mut Self).cast()
    }
}

/// Recovers the fixture from the `controllerHostRef` of a host callback.
///
/// # Safety
/// The caller guarantees the reference is the stable pointer `HostFixture::instance()` stored
/// and that the fixture is alive.
unsafe fn fixture<'a>(context: *mut c_void) -> &'a HostFixture {
    // SAFETY: guaranteed by the caller (see the function docs).
    unsafe { &*context.cast::<HostFixture>() }
}

unsafe extern "C" fn create_reader(
    context: ARAAudioAccessControllerHostRef,
    _: ARAAudioSourceHostRef,
    use64: ARABool,
) -> ARAAudioReaderHostRef {
    if use64 != 0 {
        return std::ptr::null_mut();
    }
    // SAFETY: the test fixture holds a stable context until the controller is destroyed.
    unsafe { fixture(context.cast()) }
        .created
        .fetch_add(1, Ordering::Relaxed);
    context.cast()
}
unsafe extern "C" fn read_samples(
    context: ARAAudioAccessControllerHostRef,
    _: ARAAudioReaderHostRef,
    position: i64,
    frames: i64,
    buffers: *const *mut c_void,
) -> ARABool {
    // SAFETY: the fixture and host reader live during the call; the bridge creates the buffers
    // per channel.
    let fixture = unsafe { fixture(context.cast()) };
    if position < 0 || frames < 0 || buffers.is_null() {
        return 0;
    }
    let Some(end) = (position as usize).checked_add(frames as usize) else {
        return 0;
    };
    if fixture.planes.iter().any(|plane| end > plane.len()) {
        return 0;
    }
    for (channel, plane) in fixture.planes.iter().enumerate() {
        // SAFETY: the bridge provides independent output planes of sufficient length.
        unsafe {
            std::ptr::copy_nonoverlapping(
                plane.as_ptr().add(position as usize),
                (*buffers.add(channel)).cast::<f32>(),
                frames as usize,
            )
        };
    }
    1
}
unsafe extern "C" fn destroy_reader(
    context: ARAAudioAccessControllerHostRef,
    _: ARAAudioReaderHostRef,
) {
    // SAFETY: the fixture is kept until all readers are released.
    unsafe { fixture(context.cast()) }
        .destroyed
        .fetch_add(1, Ordering::Relaxed);
}

// -- Archive: in-memory round trip --

unsafe extern "C" fn archive_size(
    context: ARAArchivingControllerHostRef,
    _: ARAArchiveReaderHostRef,
) -> usize {
    // SAFETY: the caller guarantees a stable fixture pointer.
    unsafe { fixture(context.cast()) }
        .archive_bytes
        .lock_or_recover()
        .len()
}
unsafe extern "C" fn archive_read(
    context: ARAArchivingControllerHostRef,
    _: ARAArchiveReaderHostRef,
    offset: usize,
    size: usize,
    buffer: *mut u8,
) -> ARABool {
    if buffer.is_null() {
        return 0;
    }
    // SAFETY: the caller guarantees a stable fixture pointer.
    let fixture = unsafe { fixture(context.cast()) };
    let archive = fixture.archive_bytes.lock_or_recover();
    let Some(end) = offset.checked_add(size) else {
        return 0;
    };
    if end > archive.len() {
        return 0;
    }
    // SAFETY: [offset, end) is inside the archive buffer; the host provides `size` writable
    // bytes in `buffer`.
    unsafe {
        std::ptr::copy_nonoverlapping(archive.as_ptr().add(offset), buffer, size);
    }
    fixture.archive_reads.fetch_add(1, Ordering::Relaxed);
    1
}
unsafe extern "C" fn archive_write(
    context: ARAArchivingControllerHostRef,
    _: ARAArchiveWriterHostRef,
    offset: usize,
    size: usize,
    data: *const u8,
) -> ARABool {
    if data.is_null() {
        return 0;
    }
    // SAFETY: the caller guarantees a stable fixture pointer.
    let fixture = unsafe { fixture(context.cast()) };
    let mut archive = fixture.archive_bytes.lock_or_recover();
    let Some(end) = offset.checked_add(size) else {
        return 0;
    };
    if archive.len() < end {
        archive.resize(end, 0);
    }
    // SAFETY: [offset, end) is inside the (possibly just grown) buffer; the host provides `size`
    // readable bytes in `data`.
    unsafe {
        std::ptr::copy_nonoverlapping(data, archive.as_mut_ptr().add(offset), size);
    }
    fixture.archive_writes.fetch_add(1, Ordering::Relaxed);
    1
}
unsafe extern "C" fn progress(_: ARAArchivingControllerHostRef, _: f32) {}
unsafe extern "C" fn archive_id(
    _: ARAArchivingControllerHostRef,
    _: ARAArchiveReaderHostRef,
) -> ARAPersistentID {
    c"org.hifishifter.test".as_ptr()
}

// -- Content access: honestly "unavailable" --

/// Counts one content query; callers answer "unavailable" (0).
///
/// # Safety
/// `context` must be the stable fixture pointer.
unsafe fn count_content_query(context: *mut c_void) {
    // SAFETY: guaranteed by the caller.
    unsafe { fixture(context) }
        .content_queries
        .fetch_add(1, Ordering::Relaxed);
}

unsafe extern "C" fn content_unavailable_musical(
    context: ARAContentAccessControllerHostRef,
    _: ARAMusicalContextHostRef,
    _: ARAContentType,
) -> ARABool {
    // SAFETY: the caller guarantees a stable fixture pointer.
    unsafe { count_content_query(context.cast()) };
    0
}
unsafe extern "C" fn content_unavailable_audio(
    context: ARAContentAccessControllerHostRef,
    _: ARAAudioSourceHostRef,
    _: ARAContentType,
) -> ARABool {
    // SAFETY: the caller guarantees a stable fixture pointer.
    unsafe { count_content_query(context.cast()) };
    0
}
unsafe extern "C" fn content_grade_musical(
    context: ARAContentAccessControllerHostRef,
    _: ARAMusicalContextHostRef,
    _: ARAContentType,
) -> ARAContentGrade {
    // SAFETY: the caller guarantees a stable fixture pointer.
    unsafe { count_content_query(context.cast()) };
    0
}
unsafe extern "C" fn content_grade_audio(
    context: ARAContentAccessControllerHostRef,
    _: ARAAudioSourceHostRef,
    _: ARAContentType,
) -> ARAContentGrade {
    // SAFETY: the caller guarantees a stable fixture pointer.
    unsafe { count_content_query(context.cast()) };
    0
}
unsafe extern "C" fn create_null_reader_musical(
    context: ARAContentAccessControllerHostRef,
    _: ARAMusicalContextHostRef,
    _: ARAContentType,
    _: *const ARAContentTimeRange,
) -> ARAContentReaderHostRef {
    // SAFETY: the caller guarantees a stable fixture pointer.
    unsafe { count_content_query(context.cast()) };
    std::ptr::null_mut()
}
unsafe extern "C" fn create_null_reader_audio(
    context: ARAContentAccessControllerHostRef,
    _: ARAAudioSourceHostRef,
    _: ARAContentType,
    _: *const ARAContentTimeRange,
) -> ARAContentReaderHostRef {
    // SAFETY: the caller guarantees a stable fixture pointer.
    unsafe { count_content_query(context.cast()) };
    std::ptr::null_mut()
}
unsafe extern "C" fn content_reader_event_count(
    _: ARAContentAccessControllerHostRef,
    _: ARAContentReaderHostRef,
) -> ARAInt32 {
    0
}
unsafe extern "C" fn content_reader_data(
    _: ARAContentAccessControllerHostRef,
    _: ARAContentReaderHostRef,
    _: ARAInt32,
) -> *const c_void {
    std::ptr::null()
}
unsafe extern "C" fn destroy_content_reader(
    _: ARAContentAccessControllerHostRef,
    _: ARAContentReaderHostRef,
) {
}

// -- Model updates: all counted --

/// # Safety
/// `context` must be the stable fixture pointer.
unsafe fn count_model_update(context: *mut c_void) {
    // SAFETY: guaranteed by the caller.
    unsafe { fixture(context) }
        .model_updates
        .fetch_add(1, Ordering::Relaxed);
}

unsafe extern "C" fn model_update_analysis_progress(
    context: ARAModelUpdateControllerHostRef,
    _: ARAAudioSourceHostRef,
    _: ARAAnalysisProgressState,
    _: f32,
) {
    // SAFETY: the caller guarantees a stable fixture pointer.
    unsafe { count_model_update(context.cast()) };
}
unsafe extern "C" fn model_update_source(
    context: ARAModelUpdateControllerHostRef,
    _: ARAAudioSourceHostRef,
    _: *const ARAContentTimeRange,
    _: ARAContentUpdateFlags,
) {
    // SAFETY: the caller guarantees a stable fixture pointer.
    unsafe { count_model_update(context.cast()) };
}
unsafe extern "C" fn model_update_modification(
    context: ARAModelUpdateControllerHostRef,
    _: ARAAudioModificationHostRef,
    _: *const ARAContentTimeRange,
    _: ARAContentUpdateFlags,
) {
    // SAFETY: the caller guarantees a stable fixture pointer.
    unsafe { count_model_update(context.cast()) };
}
unsafe extern "C" fn model_update_region(
    context: ARAModelUpdateControllerHostRef,
    _: ARAPlaybackRegionHostRef,
    _: *const ARAContentTimeRange,
    _: ARAContentUpdateFlags,
) {
    // SAFETY: the caller guarantees a stable fixture pointer.
    unsafe { count_model_update(context.cast()) };
}
unsafe extern "C" fn model_update_document(context: ARAModelUpdateControllerHostRef) {
    // SAFETY: the caller guarantees a stable fixture pointer.
    unsafe { count_model_update(context.cast()) };
}

// -- Playback: count and record the last request --

unsafe extern "C" fn playback_start(context: ARAPlaybackControllerHostRef) {
    // SAFETY: the caller guarantees a stable fixture pointer.
    unsafe { fixture(context.cast()) }
        .playback_start
        .fetch_add(1, Ordering::Relaxed);
}
unsafe extern "C" fn playback_stop(context: ARAPlaybackControllerHostRef) {
    // SAFETY: the caller guarantees a stable fixture pointer.
    unsafe { fixture(context.cast()) }
        .playback_stop
        .fetch_add(1, Ordering::Relaxed);
}
unsafe extern "C" fn playback_set_position(
    context: ARAPlaybackControllerHostRef,
    position: ARATimePosition,
) {
    // SAFETY: the caller guarantees a stable fixture pointer.
    let fixture = unsafe { fixture(context.cast()) };
    fixture.playback_position.fetch_add(1, Ordering::Relaxed);
    fixture
        .playback_position_bits
        .store(position.to_bits(), Ordering::Relaxed);
}
unsafe extern "C" fn playback_cycle_range(
    context: ARAPlaybackControllerHostRef,
    _: ARATimePosition,
    _: ARATimeDuration,
) {
    // SAFETY: the caller guarantees a stable fixture pointer.
    unsafe { fixture(context.cast()) }
        .playback_position
        .fetch_add(1, Ordering::Relaxed);
}
unsafe extern "C" fn playback_enable_cycle(context: ARAPlaybackControllerHostRef, _: ARABool) {
    // SAFETY: the caller guarantees a stable fixture pointer.
    unsafe { fixture(context.cast()) }
        .playback_position
        .fetch_add(1, Ordering::Relaxed);
}

#[cfg(test)]
mod tests;
