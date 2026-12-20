use super::*;
use ara2_bridge::core::ApiGeneration;
use ara2_bridge::plugin::HostClients;

/// 归档回调必须真的能往返：写进去多少字节、读到多少、内容一致。
#[test]
fn the_in_memory_archive_round_trips_bytes() {
    let mut fixture = HostFixture::new(vec![vec![0.0]]);
    let context = fixture.context();
    // SAFETY: fixture 存活到读取结束；context 是稳定指针。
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
        // 越界读必须失败，而不是读越界内存。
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

/// 播放/模型更新/内容访问回调都必须可达并计数 —— 它们是"插件真的调用了宿主"的证据。
#[test]
fn the_optional_controllers_are_reachable_and_counted() {
    let mut fixture = HostFixture::new(vec![vec![0.0]]);
    let context = fixture.context();
    // SAFETY: fixture 存活到调用结束；context 是稳定指针。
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

/// 同一个 fixture 对每个 generation 都必须能构造出可用的 `HostClients`，
/// 且不留下未释放对象 —— 这是"宿主契约在 2.0 与 2.3 上都成立"的最小矩阵。
#[test]
fn every_generation_constructs_host_clients_without_leaking_objects() {
    for generation in [ApiGeneration::V2Final, ApiGeneration::V23Final] {
        let mut fixture = HostFixture::new(vec![vec![0.1, 0.2, 0.3, 0.4]]);
        let host = fixture.instance();
        // SAFETY: fixture 与 host 在 clients 释放前一直存活。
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
