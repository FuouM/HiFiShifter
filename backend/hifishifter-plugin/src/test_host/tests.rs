use super::*;
use ara2_bridge::core::ApiGeneration;
use ara2_bridge::plugin::HostClients;

/// Archive callbacks must round-trip: same byte count and same content written and read back.
#[test]
fn the_in_memory_archive_round_trips_bytes() {
    let mut fixture = HostFixture::new(vec![vec![0.0]]);
    let context = fixture.context();
    // SAFETY: the fixture lives until reading ends; the context is a stable pointer.
    unsafe {
        let payload = b"hifishifter-archive";
        assert_eq!(
            archive_write(
                context.cast(),
                std::ptr::null_mut(),
                4,
                payload.len(),
                payload.as_ptr()
            ),
            1
        );
        assert_eq!(
            archive_size(context.cast(), std::ptr::null_mut()),
            4 + payload.len()
        );
        let mut out = vec![0u8; payload.len()];
        assert_eq!(
            archive_read(
                context.cast(),
                std::ptr::null_mut(),
                4,
                payload.len(),
                out.as_mut_ptr()
            ),
            1
        );
        assert_eq!(&out, payload);
        // An out-of-range read must fail instead of reading out-of-bounds memory.
        assert_eq!(
            archive_read(
                context.cast(),
                std::ptr::null_mut(),
                1,
                payload.len() + 100,
                out.as_mut_ptr()
            ),
            0
        );
    }
    assert_eq!(fixture.archive_writes.load(Ordering::Acquire), 1);
    assert_eq!(fixture.archive_reads.load(Ordering::Acquire), 1);
    assert!(fixture.archived().len() >= 4);
}

/// Playback, model-update and content-access callbacks must be reachable and counted; they
/// prove the plug-in really called the host.
#[test]
fn the_optional_controllers_are_reachable_and_counted() {
    let mut fixture = HostFixture::new(vec![vec![0.0]]);
    let context = fixture.context();
    // SAFETY: the fixture lives until the call ends; the context is a stable pointer.
    unsafe {
        playback_start(context.cast());
        playback_stop(context.cast());
        playback_set_position(context.cast(), 1.25);
        model_update_document(context.cast());
        content_unavailable_audio(context.cast(), std::ptr::null_mut(), 0);
    }
    assert_eq!(fixture.playback_start.load(Ordering::Acquire), 1);
    assert_eq!(fixture.playback_stop.load(Ordering::Acquire), 1);
    assert_eq!(fixture.playback_position.load(Ordering::Acquire), 1);
    assert_eq!(
        f64::from_bits(fixture.playback_position_bits.load(Ordering::Acquire)),
        1.25
    );
    assert_eq!(fixture.model_updates.load(Ordering::Acquire), 1);
    assert_eq!(fixture.content_queries.load(Ordering::Acquire), 1);
}

/// The same fixture must build usable `HostClients` for every generation and leave no
/// unreleased objects: the minimal matrix for "the host contract holds on 2.0 and 2.3".
#[test]
fn every_generation_constructs_host_clients_without_leaking_objects() {
    for generation in [ApiGeneration::V2Final, ApiGeneration::V23Final] {
        let mut fixture = HostFixture::new(vec![vec![0.1, 0.2, 0.3, 0.4]]);
        let host = fixture.instance();
        // SAFETY: the fixture and host stay alive until the clients are released.
        let clients = unsafe { HostClients::from_raw(&host, generation) };
        assert!(
            clients.is_ok(),
            "host fixture must satisfy the {generation:?} host contract"
        );
        drop(clients);
        assert_eq!(
            fixture.live_readers(),
            0,
            "no ARA reader may outlive the clients"
        );
    }
}
