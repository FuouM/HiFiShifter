use super::*;
use hifishifter_plugin_core::sync;

/// **WP-5 regression: the old reverse `region_items -> ui_tracks` locking no longer blocks.**
/// Both tables are Arc snapshots now (readers lock only to clone). One thread holds `ui_tracks`
/// and takes `region_items` while the publisher runs to completion.
#[test]
fn publish_host_audio_does_not_block_region_items() {
    use std::sync::mpsc;
    let document = Arc::new(DocumentSession::new(40_105));
    let (holding, holding_rx) = mpsc::channel();
    let (proceed, proceed_rx) = mpsc::channel();
    let (holder_done, holder_done_rx) = mpsc::channel();
    let holder = {
        let document = Arc::clone(&document);
        std::thread::spawn(move || {
            let tracks = document
                .ui_tracks
                .lock_or_recover_ranked(sync::LockRank::UiTracks);
            let _ = holding.send(());
            let _ = proceed_rx.recv_timeout(std::time::Duration::from_secs(5));
            // The old publish_host_audio held region_items while waiting for ui_tracks; if it still
            // did, this would never get region_items.
            let _items = document
                .region_items
                .lock_or_recover_ranked(sync::LockRank::RegionItems);
            drop(tracks);
            let _ = holder_done.send(());
        })
    };
    assert!(holding_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .is_ok());
    let (published, published_rx) = mpsc::channel();
    let publisher = {
        let document = Arc::clone(&document);
        std::thread::spawn(move || {
            let _ = document.publish_host_audio(None);
            let _ = published.send(());
        })
    };
    // Give the publisher time to reach the second table (the old code stuck on ui_tracks here).
    std::thread::sleep(std::time::Duration::from_millis(80));
    let _ = proceed.send(());
    assert!(
        published_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .is_ok(),
        "publish_host_audio 没有返回：它仍持着 region_items 等 ui_tracks"
    );
    assert!(
        holder_done_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .is_ok(),
        "持 ui_tracks 的线程拿不到 region_items：快照仍在跨表持锁"
    );
    // Hangs here on failure; on success all threads have finished.
    if !holder.is_finished() || !publisher.is_finished() {
        return;
    }
    let _ = holder.join();
    let _ = publisher.join();
}

/// **WP-5 regression: three threads reproduce a lock triangle; the old code hung, the new code
/// completes in bounded time.**
///
/// T1 holds `transaction` in `workspace_timeline_locked` (transaction -> timeline ->
/// region_items), T2 runs `publish_host_audio` (snapshots), T3 runs `present_host_inventory`
/// (the old code held ui_tracks, then took region_items).
#[test]
fn three_thread_lock_order_no_cycle() {
    use std::sync::mpsc;
    let document = Arc::new(DocumentSession::new(40_106));
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    host.inventory_enabled.set(true);
    let api = Arc::new(host.client());
    let mut track = api.ui_track(&|| true).unwrap();
    track.id = "track".into();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    *document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline) = Some(TimelineState::default());
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let (done, done_rx) = mpsc::channel();
    const ROUNDS: usize = 40;
    let mut threads = Vec::new();
    {
        let document = Arc::clone(&document);
        let barrier = Arc::clone(&barrier);
        let done = done.clone();
        threads.push(std::thread::spawn(move || {
            for _ in 0..ROUNDS {
                barrier.wait();
                let _transaction = document
                    .transaction
                    .lock_or_recover_named(sync::DOCUMENT_TRANSACTION, sync::LockRank::Transaction);
                let _ = document.workspace_timeline_locked();
            }
            let _ = done.send(());
        }));
    }
    {
        let document = Arc::clone(&document);
        let barrier = Arc::clone(&barrier);
        let done = done.clone();
        threads.push(std::thread::spawn(move || {
            for _ in 0..ROUNDS {
                barrier.wait();
                let _ = document.publish_host_audio(None);
            }
            let _ = done.send(());
        }));
    }
    {
        let document = Arc::clone(&document);
        let barrier = Arc::clone(&barrier);
        let done = done.clone();
        threads.push(std::thread::spawn(move || {
            for _ in 0..ROUNDS {
                barrier.wait();
                let mut timeline = TimelineState::default();
                document.present_host_inventory(&mut timeline, "");
            }
            let _ = done.send(());
        }));
    }
    for worker in 0..3 {
        assert!(
            done_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .is_ok(),
            "worker {worker} 没有在有界时间内完成：三线程锁环仍然存在"
        );
    }
    for thread in threads {
        let _ = thread.join();
    }
}
