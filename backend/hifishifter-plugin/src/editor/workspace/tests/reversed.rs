use super::*;
use hifishifter_plugin_core::sync;

/// 构造"宿主报镜像窗口 `[host_start, +host_span]`、速率 1.0"的**共享几何输入**。
///
/// 【为什么在插件侧只造输入】插件不再有自带的镜像公式 —— 它已收口到
/// `hifishifter_kernel::take_geometry`（公式本身由内核的用例覆盖）。这里测的是
/// "喂进去的宿主读数对不对"，也就是投影层唯一的职责。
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

/// F-4 实测：源长 2.0、非对称裁切 `[0.25, 1.25]`、倒放后宿主报 `D_STARTOFFS=0.75`
/// （镜像坐标）。复原必须得到正向窗口 `[0.25, 1.25]`，且**幂等**（同输入同输出），
/// 否则重建会累积镜像 = 又变正放。
#[test]
fn a_reversed_host_window_is_mirrored_back_to_the_forward_window() {
    // 宿主 [0.75, 0.75+1.0]，源长 2.0 ⇒ 正向 [2.0−1.75, 2.0−0.75] = [0.25, 1.25]。
    assert_eq!(mirrored_geometry(Some(2.0), 0.75, 1.0), Some((0.25, 1.25)));
    // 幂等：只读宿主事实，不读 clip 当前窗口，重复调用结果相同。
    assert_eq!(mirrored_geometry(Some(2.0), 0.75, 1.0), Some((0.25, 1.25)));
}

/// **越界必须夹紧**：长 item / 短媒体时镜像端点会落到媒体之外，不夹紧就写出一个
/// 越界窗口（负起点 / 超出媒体末端）。独立 App 的同类钳制同样不是静默的。
#[test]
fn an_out_of_range_reversed_host_window_is_clamped_into_the_media() {
    // 宿主窗口整体越过媒体末端：正向 [2.0−2.5, 2.0−1.5] = [−0.5, 0.5] ⇒ 夹到 [0, 0.5]。
    assert_eq!(mirrored_geometry(Some(2.0), 1.5, 1.0), Some((0.0, 0.5)));
    // 窗口完全在媒体之外 ⇒ 两端夹到同一端点，退化为零长度而不是负长度。
    assert_eq!(mirrored_geometry(Some(2.0), 5.0, 1.0), Some((0.0, 0.0)));
}

/// **媒体总长未知时不给窗口** —— 旧实现"退回原始读数"，把镜像量当成正向起点用。
///
/// 【为什么这条是本轮推翻的旧结论之一】旧用例把"退回 soffs"钉成了正确
/// （`(0.75, 1.0)` 的输入得到 `(0.0, 0.75)`），而那正是插件与 App 分歧的现场：
/// 正确窗口是 `[0.25, 1.25]`，退回之后整段内容平移 `2·soffs − D`。两侧现在给
/// **同一个**答案：不知道就不给（`None`），由调用方保留宿主镜像坐标并留读数。
#[test]
fn an_unknown_media_duration_yields_no_window() {
    assert_eq!(
        mirrored_geometry(None, 0.75, 1.0),
        None,
        "轴未知时不得把镜像量当成正向起点"
    );
}

/// **不变量：倒放镜像复原所需的媒体时长来自 ARA 源时长，不依赖"是否已授权 PCM"。**
///
/// 【为什么这是回归测试】`clip.duration_sec` / `duration_frames` /
/// `source_sample_rate` 只在 `sync_host_takes` 搬媒体身份时才写入 —— 也就是要求该
/// 片段已被 ARA 授权。分割含倒放 Take 的 Item 时，两半都还没有自己的 region，
/// 三个字段全空 ⇒ 复原拿不到 D ⇒ 保留宿主**镜像**坐标 ⇒ 内核再取一次镜像 =
/// 内容偏移/变正放（用户报障："分割含倒放 Take 的 Item 时 Take 的偏移计算有误"，
/// 独立 App 正常）。ARA 的源时长在映射阶段就存在，与授权无关。
#[test]
fn a_reversed_clip_without_authorized_media_still_restores_its_forward_window() {
    use hifishifter_kernel::state::Clip;
    // 未授权的倒放片段：没有任何"媒体身份"字段。
    let mut unclaimed: Clip = serde_json::from_value(serde_json::json!({
        "id":"ara-item-{11111111-1111-1111-1111-111111111111}","track_id":"track",
        "name":"half","start_sec":0,"length_sec":1,
        "takes":[{"id":"take","source_start_sec":0.75,"source_end_sec":1.75}]
    }))
    .unwrap();
    unclaimed.duration_sec = None;
    unclaimed.duration_frames = None;
    unclaimed.source_sample_rate = None;
    for take in &mut unclaimed.takes {
        take.duration_sec = None;
        take.duration_frames = None;
        take.source_sample_rate = None;
    }
    assert!(
        hifishifter_kernel::state::clip_source_media_duration_sec(&unclaimed).is_none(),
        "前提：未授权片段自身拿不到媒体时长（这正是缺陷的起点）"
    );

    // ARA 源时长 2.0 可用 ⇒ 复原照常成立。
    let media = reversed_media_duration(Some(2.0), &unclaimed);
    assert_eq!(media, Some(2.0));
    assert_eq!(
        mirrored_geometry(media, 0.75, 1.0),
        Some((0.25, 1.25)),
        "宿主镜像窗口 [0.75, 1.75] + 源长 2.0 ⇒ 正向 [0.25, 1.25]"
    );

    // 连 ARA 源时长也没有时，`reversed_media_duration` 明确返回 None ——
    // 调用方据此留痕，共享解算不给窗口（而不是编造一个媒体长）。
    assert_eq!(reversed_media_duration(None, &unclaimed), None);
    assert_eq!(
        mirrored_geometry(None, 0.75, 1.0),
        None,
        "没有轴就没有窗口：这一轮不呈现该片段，等宿主读数补齐"
    );
}

/// **回归：未认领的分割半段也要能拿到媒体总长。**
///
/// 【为什么这条必须单独存在】上一条测试把时长**直接传进** `reversed_forward_window`，
/// 绕过了索引 —— 于是"用 ARA 源时长"这个修复看似成立，实际在分割瞬间仍然落空：
/// 两个新 region 还没有 item GUID，`media_by_item` 里根本没有它们（`a252a119` 的
/// 缺陷）。这条钉住 `media_duration_indexes` 的**音频源 id 通路**：clip 仍是
/// `ara-clip-N`（未认领，无 GUID 键），只有 `source_path` 可用。
#[test]
fn unclaimed_split_halves_resolve_media_duration_by_audio_source_id() {
    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"a","name":"A","order":0}],
        "clips":[
            // 未认领：id 仍是 `ara-clip-N`，没有 item GUID 键。
            {"id":"ara-clip-7","track_id":"a","name":"half","start_sec":0,"length_sec":1,
             "takes":[{"id":"take","source_path":"src-A","source_start_sec":0.75,
                       "source_end_sec":1.75,"duration_sec":2.0}]},
            // 已认领的对照项：GUID 键与源键都该有。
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

/// 分割派生：只有**自己没源**的右半段才借父段媒体；已有源的片段不被覆盖。
///
/// 【为什么这是回归测试】此前只有清单路径做了这件事（`sync_host_takes` 的
/// `inherited_media`），渲染路径没有 ⇒ 界面显示正常、渲染出来的右半段却是无源静音。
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
        right.source_path.as_deref(),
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
    // 自己已经有源的片段不被覆盖。
    let own = timeline
        .clips
        .iter()
        .find(|clip| clip.id == "ara-item-{O}")
        .unwrap();
    assert_eq!(own.source_path.as_deref(), Some("own-source"));
    document.close();
}

/// **回归（本次事故的根因）：倒放的镜像复原必须在编辑器（带 GUI namespace
/// 前缀）时间线上也生效。**
///
/// 【为什么这是根因】全仓只有 `project_host_take_facts_locked` 会做镜像复原，
/// 而它按 `strip_prefix("ara-item-")` 取宿主身份 —— 编辑器时间线的 id 带
/// `hfs-ui-{pid}-{n}-` 前缀（见 `EditorSession::rewrite_ids`），`strip_prefix`
/// 恒为 `None` ⇒ **整条投影静默空转**。于是界面上的倒放窗口停留在宿主镜像坐标
/// （0.75），而渲染路径（无前缀）复原成 0.25 —— 用户看到"倒放 Offset 逻辑不对、
/// 方向与 REAPER 相反"。
#[test]
fn reversed_facts_project_onto_a_namespaced_editor_timeline() {
    let model = ModelHandle::new();
    let document = model.session();
    let host = crate::host::MockHost::new();
    host.enable_media();
    host.clear_markers();
    // `enable_takes` 同时给出方向读取所需的非空 `PCM_source` 哨兵。
    host.enable_takes(0);
    host.take_reversed.set(true);
    host.section_reports.set(true);
    // 宿主读数：item 长 1.0、速率 1.0、倒放镜像起点 0.75（媒体总长 2.0）。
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

    // 文档时间线：一条 ARA clip。媒体总长来自 ARA 源（映射阶段就有，与授权无关）。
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

    // 编辑器时间线：id 带 GUI namespace 前缀 —— 与 `rewrite_ids(to_ui=true)` 同形。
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

    // 【为什么把断言包进 `catch_unwind`】`UiItem` 里的 `HostClipTarget` 持有
    // `Arc<NativeHost>`；若它比夹具活得久，析构会经 vtable 回访**已释放**的夹具
    // （测试进程 STATUS_ACCESS_VIOLATION，断言失败被 AV 盖掉，看不出真实原因）。
    // 本文件其它用例插入的轨道 `items.clear()`，恰好绕开了这一点。这里先收尾、
    // 再让断言失败照常冒泡 —— 于是失败时看到的是断言消息，不是访问违例。
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        document.project_host_take_facts_locked(&mut editor);
        let clip = &editor.clips[0];
        assert!(clip.reversed, "方向必须投影到带前缀的时间线上");
        assert!(
            (clip.source_start_sec - 0.25).abs() < 1e-9,
            "镜像必须复原成正向起点，got {}",
            clip.source_start_sec
        );
        assert!(
            (clip.source_end_sec - 1.25).abs() < 1e-9,
            "镜像必须复原成正向终点，got {}",
            clip.source_end_sec
        );

        // 幂等：重复投影不得累积镜像（累积 = 又变正放）。
        document.project_host_take_facts_locked(&mut editor);
        let clip = &editor.clips[0];
        assert!((clip.source_start_sec - 0.25).abs() < 1e-9);
        assert!((clip.source_end_sec - 1.25).abs() < 1e-9);
    }));
    document.close();
    drop(model);
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}
