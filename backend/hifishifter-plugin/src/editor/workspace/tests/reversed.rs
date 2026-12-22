use super::*;
use hifishifter_plugin_core::sync;

/// Builds the **shared geometry input** "host reports a mirrored window `[host_start,
/// +host_span]`, rate 1.0". The plugin only builds inputs; the formula lives in
/// `hifishifter_kernel::take_geometry`.
fn mirrored_geometry(media: Option<f64>, host_start: f64, host_span: f64) -> Option<(f64, f64)> {
    hifishifter_kernel::take_geometry::TakeGeometry {
        start_offset_sec: host_start,
        item_length_sec: host_span,
        play_rate_signed: 1.0,
        media_duration_sec: media,
        section: None,
        reversed: Some(true),
        loop_enabled: false,
    }
    .forward_source_window()
    .map(|window| (window.start(), window.end()))
}

/// F-4 measured: source length 2.0, asymmetric trim `[0.25, 1.25]`, host reports
/// `D_STARTOFFS=0.75` (mirrored) after reversal. Restore must yield forward `[0.25, 1.25]` and be
/// **idempotent**, or rebuilds would accumulate mirroring.
#[test]
fn a_reversed_host_window_is_mirrored_back_to_the_forward_window() {
    // Host [0.75, 0.75+1.0], source length 2.0 => forward [2.0-1.75, 2.0-0.75] = [0.25, 1.25].
    assert_eq!(mirrored_geometry(Some(2.0), 0.75, 1.0), Some((0.25, 1.25)));
    // Idempotent: reads only host facts, not the clip's current window.
    assert_eq!(mirrored_geometry(Some(2.0), 0.75, 1.0), Some((0.25, 1.25)));
}

/// **Out-of-range values must be clamped**: a long item / short media puts mirrored endpoints
/// outside the media, which would write an out-of-range window (negative start / past the end).
#[test]
fn an_out_of_range_reversed_host_window_is_clamped_into_the_media() {
    // Window past the media end: forward [-0.5, 0.5] => clamped to [0, 0.5].
    assert_eq!(mirrored_geometry(Some(2.0), 1.5, 1.0), Some((0.0, 0.5)));
    // Window fully outside the media => zero length, not negative.
    assert_eq!(mirrored_geometry(Some(2.0), 5.0, 1.0), Some((0.0, 0.0)));
}

/// **No window when the total media length is unknown.** The old code "fell back to the raw
/// reading", using a mirrored quantity as a forward start (content shifted by `2*soffs - D`).
/// Plugin and standalone app now give the same answer: unknown => `None`, the caller keeps the
/// host mirrored coordinates and leaves a reading.
#[test]
fn an_unknown_media_duration_yields_no_window() {
    assert_eq!(
        mirrored_geometry(None, 0.75, 1.0),
        None,
        "轴未知时不得把镜像量当成正向起点"
    );
}

/// **Invariant: the media duration for the reversed mirror restore comes from the ARA source
/// duration, not from PCM authorization.** The clip's own duration fields are only written once
/// authorized, and after splitting an item with a reversed take neither half has a region, so the
/// restore got no D and the kernel mirrored again (offset; the standalone app was fine).
#[test]
fn a_reversed_clip_without_authorized_media_still_restores_its_forward_window() {
    use hifishifter_kernel::state::Clip;
    // Unauthorized reversed clip: no media identity fields at all.
    let mut unclaimed: Clip = serde_json::from_value(serde_json::json!({
        "id":"ara-item-{11111111-1111-1111-1111-111111111111}","track_id":"track",
        "name":"half","start_sec":0,"length_sec":1,
        "takes":[{"id":"take","source_start_sec":0.75,"source_end_sec":1.75}]
    }))
    .unwrap();
    unclaimed.set_duration_sec(None);
    unclaimed.set_duration_frames(None);
    unclaimed.set_source_sample_rate(None);
    for take in &mut unclaimed.takes {
        take.duration_sec = None;
        take.duration_frames = None;
        take.source_sample_rate = None;
    }
    assert!(
        hifishifter_kernel::state::clip_source_media_duration_sec(&unclaimed).is_none(),
        "前提：未授权片段自身拿不到媒体时长（这正是缺陷的起点）"
    );

    // ARA source duration 2.0 available => the restore holds as usual.
    let media = reversed_media_duration(Some(2.0), &unclaimed);
    assert_eq!(media, Some(2.0));
    assert_eq!(
        mirrored_geometry(media, 0.75, 1.0),
        Some((0.25, 1.25)),
        "宿主镜像窗口 [0.75, 1.75] + 源长 2.0 ⇒ 正向 [0.25, 1.25]"
    );

    // Without even the ARA source duration `reversed_media_duration` returns None: the caller
    // leaves a trace and the shared solve gives no window (no invented media length).
    assert_eq!(reversed_media_duration(None, &unclaimed), None);
    assert_eq!(
        mirrored_geometry(None, 0.75, 1.0),
        None,
        "没有轴就没有窗口：这一轮不呈现该片段，等宿主读数补齐"
    );
}

/// **Regression: an unclaimed split half must also get the total media length.** The previous test
/// passes the duration straight into `reversed_forward_window`, bypassing the index; this one pins
/// the audio-source-id path of `media_duration_indexes` (the clip is still `ara-clip-N`, no GUID
/// key, only `source_path`).
#[test]
fn unclaimed_split_halves_resolve_media_duration_by_audio_source_id() {
    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"a","name":"A","order":0}],
        "clips":[
            // Unclaimed: id is still `ara-clip-N`, no item GUID key.
            {"id":"ara-clip-7","track_id":"a","name":"half","start_sec":0,"length_sec":1,
             "takes":[{"id":"take","source_path":"src-A","source_start_sec":0.75,
                       "source_end_sec":1.75,"duration_sec":2.0}]},
            // Claimed control: both the GUID key and the source key must exist.
            {"id":"ara-item-{G}","track_id":"a","name":"claimed","start_sec":1,"length_sec":1,
             "takes":[{"id":"take","source_path":"src-B","source_start_sec":0,
                       "source_end_sec":1,"duration_sec":3.0}]}
        ],
        "bpm":120,"project_sec":2
    }))
    .unwrap();
    for clip in &mut timeline.clips {
        clip.normalize_takes();
    }
    let (by_item, by_source) = media_duration_indexes(&timeline);
    assert!(
        by_source.get("src-A").copied() == Some(2.0),
        "未认领的半段必须能按音频源 id 取到媒体总长（这是分割偏移的根因）"
    );
    assert_eq!(by_item.get("{G}").copied(), Some(3.0));
    assert_eq!(by_source.get("src-B").copied(), Some(3.0));
}

/// Split derivation: only a right half **without its own source** borrows the parent's media;
/// sourced clips are not overwritten. Regression: only the inventory path did this, so the
/// rendered right half was source-less silence.
#[test]
fn derive_split_media_lends_the_parent_media_only_to_a_sourceless_right_half() {
    let model = ModelHandle::new();
    let document = model.session();
    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"a","name":"A","order":0}],
        "clips":[
            {"id":"ara-item-{P}","track_id":"a","name":"L","start_sec":0,"length_sec":0.25,
             "takes":[{"id":"tl","source_path":"shared-source","source_end_sec":0.25}]},
            {"id":"ara-item-{R}","track_id":"a","name":"R","start_sec":0.25,"length_sec":0.25,
             "takes":[{"id":"tr","source_end_sec":0.25}]},
            {"id":"ara-item-{O}","track_id":"a","name":"O","start_sec":0.5,"length_sec":0.25,
             "takes":[{"id":"to","source_path":"own-source","source_end_sec":0.25}]}
        ],
        "bpm":120,"project_sec":1
    }))
    .unwrap();
    for clip in &mut timeline.clips {
        clip.normalize_takes();
    }
    let lineage = std::collections::HashMap::from([
        ("{R}".to_string(), "{P}".to_string()),
        ("{O}".to_string(), "{P}".to_string()),
    ]);
    derive_split_media(&mut timeline, &lineage, &|id: &str| id.to_owned());

    let right = timeline
        .clips
        .iter()
        .find(|clip| clip.id == "ara-item-{R}")
        .unwrap();
    assert_eq!(
        right.source_path().as_deref(),
        Some("shared-source"),
        "无源右半段必须借到父段媒体（渲染路径过去没有这一步）"
    );
    assert!(
        right
            .takes
            .iter()
            .all(|take| take.source_path.as_deref() == Some("shared-source")),
        "active take 也要带上，否则下一次 normalize_takes 会把扁平字段清空"
    );
    // A clip that already has a source is not overwritten.
    let own = timeline
        .clips
        .iter()
        .find(|clip| clip.id == "ara-item-{O}")
        .unwrap();
    assert_eq!(own.source_path().as_deref(), Some("own-source"));
    document.close();
}

/// **Regression (root cause of an incident): the reversed mirror restore must also work on the
/// editor timeline (with the GUI namespace prefix).** Only `project_host_take_facts_locked` does
/// the restore and it used `strip_prefix("ara-item-")`, always `None` for ids carrying
/// `hfs-ui-{pid}-{n}-` (see `EditorSession::rewrite_ids`), so the UI kept host mirrored
/// coordinates (0.75) while the render path restored 0.25.
#[test]
fn reversed_facts_project_onto_a_namespaced_editor_timeline() {
    let model = ModelHandle::new();
    let document = model.session();
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    // `enable_takes` also supplies the non-null `PCM_source` sentinel needed for direction reads.
    host.enable_takes(0);
    host.take_reversed.set(true);
    host.section_reports.set(true);
    // Host readings: item length 1.0, rate 1.0, reversed mirror start 0.75 (media length 2.0).
    host.set_value("D_POSITION", 0.0);
    host.set_value("D_LENGTH", 1.0);
    host.set_value("D_STARTOFFS", 0.75);
    host.set_value("D_PLAYRATE", 1.0);

    let api = Arc::new(host.client());
    let track = api.ui_track(&|| true).expect("host inventory");
    let guid = track.items[0].geometry.item_id.clone();
    Arc::make_mut(
        &mut *document
            .ui_tracks
            .lock_or_recover_ranked(sync::LockRank::UiTracks),
    )
    .insert(track.guid.clone(), track);

    // Document timeline: one ARA clip; total media length comes from the ARA source.
    let mut mapped: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"t","name":"T","order":0}],
        "clips":[{"id":format!("ara-item-{guid}"),"track_id":"t","name":"c","start_sec":0,
                  "length_sec":1.0,"takes":[{"id":"take","source_path":"src",
                  "source_start_sec":0.75,"source_end_sec":1.75,"duration_sec":2.0}]}],
        "bpm":120,"project_sec":1
    }))
    .unwrap();
    for clip in &mut mapped.clips {
        clip.normalize_takes();
    }
    *document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline) = Some(mapped);

    // Editor timeline: ids carry the GUI namespace prefix, same shape as `rewrite_ids(to_ui=true)`.
    let namespace = "hfs-ui-1-1-";
    let mut editor: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":format!("{namespace}t"),"name":"T","order":0}],
        "clips":[{"id":format!("{namespace}ara-item-{guid}"),
                  "track_id":format!("{namespace}t"),"name":"c","start_sec":0,
                  "length_sec":1.0,"takes":[{"id":format!("{namespace}take"),
                  "source_path":"src","source_start_sec":0.75,"source_end_sec":1.75,
                  "duration_sec":2.0}]}],
        "bpm":120,"project_sec":1
    }))
    .unwrap();
    for clip in &mut editor.clips {
        clip.normalize_takes();
    }

    // Assertions run inside `catch_unwind`: `UiItem`'s `HostClipTarget` holds an `Arc<NativeHost>`
    // and dropping it after the fixture would call into freed memory (an access violation masks
    // the real assertion failure). Clean up first, then let the failure propagate.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        document.project_host_take_facts_locked(&mut editor);
        let clip = &editor.clips[0];
        assert!(clip.reversed(), "方向必须投影到带前缀的时间线上");
        assert!(
            (clip.source_start_sec() - 0.25).abs() < 1e-9,
            "镜像必须复原成正向起点，got {}",
            clip.source_start_sec()
        );
        assert!(
            (clip.source_end_sec() - 1.25).abs() < 1e-9,
            "镜像必须复原成正向终点，got {}",
            clip.source_end_sec()
        );

        // Idempotent: repeated projection must not accumulate mirroring.
        document.project_host_take_facts_locked(&mut editor);
        let clip = &editor.clips[0];
        assert!((clip.source_start_sec() - 0.25).abs() < 1e-9);
        assert!((clip.source_end_sec() - 1.25).abs() < 1e-9);
    }));
    document.close();
    drop(model);
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}
