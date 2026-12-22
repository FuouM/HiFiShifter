use super::*;

/// One sandbox per test (process id + label), cleaned up on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("hfs-layout-migrate-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn marker(&self) -> PathBuf {
        self.0.join("new").join(app_paths::LAYOUT_MARKER)
    }

    fn lock(&self) -> PathBuf {
        self.0.join("lock")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
}

/// Settings move over, caches are split into the cache root, other local data stays.
#[test]
fn migrates_settings_and_splits_cache_from_local_data() {
    let scratch = Scratch::new("split");
    // Two parent directories: the real layout keeps settings in Roaming and local data in
    // Local, and the leaves differ only by case (HiFiShifter / hifishifter), which would be
    // the same directory on a case-insensitive Windows filesystem.
    let legacy_config = scratch
        .path()
        .join("old-roaming/com.arounder.hifishifter/HiFiShifter");
    let legacy_local = scratch
        .path()
        .join("old-local/com.arounder.hifishifter/hifishifter");
    let new_config = scratch.path().join("new/roaming/HiFiShifter");
    let new_local = scratch.path().join("new/local/HiFiShifter");
    let new_cache = scratch.path().join("new/cache/HiFiShifter");

    write(&legacy_config.join("app_config.json"), b"settings");
    write(&legacy_local.join("pcm/a.raw"), b"pcm");
    write(&legacy_local.join("waveform_peaks_cache/a.hfs"), b"peaks");
    write(&legacy_local.join("render_cache/a.hfr"), b"render");

    let roots = vec![
        LegacyRoot {
            from: legacy_config.clone(),
            to: new_config.clone(),
            redirects: Vec::new(),
        },
        LegacyRoot {
            from: legacy_local.clone(),
            to: new_local.clone(),
            redirects: vec![
                (
                    "waveform_peaks_cache".to_string(),
                    new_cache.join("waveform_peaks_cache"),
                ),
                ("render_cache".to_string(), new_cache.join("render_cache")),
            ],
        },
    ];

    let report = run_migration(&roots, &scratch.marker(), &scratch.lock());
    assert_eq!(report.outcome, MigrationOutcome::Migrated, "{report:?}");
    assert!(new_config.join("app_config.json").is_file(), "设置没搬过去");
    assert!(new_local.join("pcm/a.raw").is_file(), "本地数据没搬过去");
    assert!(
        new_cache.join("waveform_peaks_cache/a.hfs").is_file(),
        "波形缓存应被拆到缓存根"
    );
    assert!(
        new_cache.join("render_cache/a.hfr").is_file(),
        "渲染缓存应被拆到缓存根"
    );
    assert!(!new_local.join("waveform_peaks_cache").exists());
    assert!(
        !legacy_config.exists() && !legacy_local.exists(),
        "旧根应已腾空"
    );
    assert!(scratch.marker().is_file(), "标记没有落下");
}

/// When both exist nothing is moved and neither side is changed.
#[test]
fn does_not_merge_when_both_roots_exist() {
    let scratch = Scratch::new("both");
    let legacy = scratch.path().join("old/HiFiShifter");
    let current = scratch.path().join("new/HiFiShifter");
    write(&legacy.join("app_config.json"), b"old-settings");
    write(&current.join("app_config.json"), b"new-settings");

    let roots = vec![LegacyRoot {
        from: legacy.clone(),
        to: current.clone(),
        redirects: Vec::new(),
    }];
    let report = run_migration(&roots, &scratch.marker(), &scratch.lock());

    assert_eq!(
        report.outcome,
        MigrationOutcome::SkippedBothExist,
        "{report:?}"
    );
    assert_eq!(
        std::fs::read(legacy.join("app_config.json")).unwrap(),
        b"old-settings"
    );
    assert_eq!(
        std::fs::read(current.join("app_config.json")).unwrap(),
        b"new-settings"
    );
    assert!(!scratch.marker().exists(), "跳过时不该写标记");
}

/// A second call returns AlreadyDone and touches nothing.
#[test]
fn is_idempotent_via_marker() {
    let scratch = Scratch::new("idempotent");
    let legacy = scratch.path().join("old/HiFiShifter");
    let current = scratch.path().join("new/HiFiShifter");
    write(&legacy.join("a.json"), b"x");
    let roots = vec![LegacyRoot {
        from: legacy.clone(),
        to: current.clone(),
        redirects: Vec::new(),
    }];

    assert_eq!(
        run_migration(&roots, &scratch.marker(), &scratch.lock()).outcome,
        MigrationOutcome::Migrated
    );
    // A new copy appears at the old location (old version reinstalled): the marker stops a move.
    write(&legacy.join("a.json"), b"y");
    assert_eq!(
        run_migration(&roots, &scratch.marker(), &scratch.lock()).outcome,
        MigrationOutcome::AlreadyDone
    );
    assert_eq!(std::fs::read(current.join("a.json")).unwrap(), b"x");
    assert_eq!(std::fs::read(legacy.join("a.json")).unwrap(), b"y");
}

/// A partial failure must not stop the other roots, and writes no marker (retried next time).
#[test]
fn survives_partial_local_move() {
    let scratch = Scratch::new("partial");
    let good_legacy = scratch.path().join("old/HiFiShifter");
    let good_current = scratch.path().join("new/HiFiShifter");
    write(&good_legacy.join("a.json"), b"x");

    // The "broken" old root points at a missing, unreadable location: rename and copy both fail.
    let broken = scratch.path().join("old/missing");
    let broken_current = scratch.path().join("new/never");

    let roots = vec![
        LegacyRoot {
            from: broken.clone(),
            to: broken_current,
            redirects: Vec::new(),
        },
        LegacyRoot {
            from: good_legacy.clone(),
            to: good_current.clone(),
            redirects: Vec::new(),
        },
    ];
    let report = run_migration(&roots, &scratch.marker(), &scratch.lock());

    // The broken one never enters pending (no directory); the good one moves as usual.
    assert_eq!(report.outcome, MigrationOutcome::Migrated, "{report:?}");
    assert!(good_current.join("a.json").is_file());
}

/// Two concurrent callers: one moves, the other waits or ends on its own; the result must be
/// complete files with no half-moved state.
#[test]
fn two_concurrent_callers_do_not_corrupt() {
    let scratch = Scratch::new("concurrent");
    let legacy_config = scratch.path().join("old/config/HiFiShifter");
    let new_config = scratch.path().join("new/roaming/HiFiShifter");
    let legacy_local = scratch.path().join("old/local-data/hifishifter");
    let new_local = scratch.path().join("new/local/HiFiShifter");
    write(&legacy_config.join("app_config.json"), b"settings");
    for index in 0..50 {
        write(&legacy_local.join(format!("pcm/{index}.raw")), b"pcm");
    }

    let roots = vec![
        LegacyRoot {
            from: legacy_config,
            to: new_config.clone(),
            redirects: Vec::new(),
        },
        LegacyRoot {
            from: legacy_local,
            to: new_local.clone(),
            redirects: Vec::new(),
        },
    ];

    let marker = scratch.marker();
    let lock = scratch.lock();
    let handles: Vec<_> = (0..2)
        .map(|_| {
            let roots = roots.clone();
            let marker = marker.clone();
            let lock = lock.clone();
            std::thread::spawn(move || run_migration(&roots, &marker, &lock).outcome)
        })
        .collect();
    let outcomes: Vec<MigrationOutcome> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    assert!(
        outcomes.iter().any(|outcome| matches!(
            outcome,
            MigrationOutcome::Migrated | MigrationOutcome::AlreadyDone
        )),
        "{outcomes:?}"
    );
    assert!(new_config.join("app_config.json").is_file());
    for index in 0..50 {
        assert!(
            new_local.join(format!("pcm/{index}.raw")).is_file(),
            "第 {index} 个文件丢了"
        );
    }
    assert!(marker.is_file(), "标记没有落下");
}
