use super::*;

/// **WP-5 回归：旧的 `region_items → ui_tracks` 反向取锁不再阻塞。**
///
/// 现场的三锁环里，`publish_host_audio` 先持 `region_items` 再等 `ui_tracks`，
/// 而 `present_host_inventory` 正持着 `ui_tracks` 等 `region_items`。现在两张表
/// 都是 Arc 快照：读者只在 clone 的那一刻取锁，不跨表持有。这里让一个线程持着
/// `ui_tracks` 再取 `region_items`，同时让发布线程跑完 —— 旧实现会在后者等
/// `ui_tracks` 时把两边一起锁死。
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
                .lock_or_recover_ranked(crate::sync::LockRank::UiTracks);
            let _ = holding.send(());
            let _ = proceed_rx.recv_timeout(std::time::Duration::from_secs(5));
            // 旧 publish_host_audio 会持 region_items 等 ui_tracks；若它仍那样，
            // 这一句将永远拿不到 region_items。
            let _items = document
                .region_items
                .lock_or_recover_ranked(crate::sync::LockRank::RegionItems);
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
    // 给发布线程时间走到第二张表；旧实现在这里会卡在 ui_tracks 上。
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
    // 失败时这里会挂死；成功后线程都已结束。
    if !holder.is_finished() || !publisher.is_finished() {
        return;
    }
    let _ = holder.join();
    let _ = publisher.join();
}

/// **WP-5 回归：三线程重现 00:36:38 的三角，旧实现挂死、新实现有界完成。**
///
/// T1 持 `transaction` 走 `workspace_timeline_locked`（transaction → timeline →
/// region_items），T2 走 `publish_host_audio`（快照），T3 走
/// `present_host_inventory`（旧实现持 ui_tracks → 再取 region_items）。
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
            .lock_or_recover_ranked(crate::sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);
    *document
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline) = Some(TimelineState::default());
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
                let _transaction = document.transaction.lock_or_recover_named(
                    crate::sync::DOCUMENT_TRANSACTION,
                    crate::sync::LockRank::Transaction,
                );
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
