use super::*;

/// 一份与探针 Task 1 采集形状一致的文档：一条源、一条修改、一条序列、两条 region。
///
/// region 0 表达拉伸（`durationMod=1.0` / `durationPlay=2.0` ⇒ rate 0.5），
/// region 1 不拉伸（rate 1.0）。
fn probe_shaped_document() -> AraDocument {
    ara_document_from_json(
        r#"{
                "documentName": "session",
                "audioSources": [
                    { "persistentID": "C:/audio/one.wav", "name": "one", "sampleRate": 48000.0,
                      "sampleCount": 144000, "durationSeconds": 3.0, "channelCount": 2,
                      "sampleAccessEnabled": true }
                ],
                "musicalContexts": [
                    { "name": "ctx", "regionSequences": [
                        { "name": "Track A", "orderIndex": 0, "playbackRegionCount": 2 }
                    ] }
                ],
                "audioModifications": [
                    { "persistentID": "mod-1", "audioSourcePersistentID": "C:/audio/one.wav" }
                ],
                "playbackRegions": [
                    { "name": "clip a", "audioSourcePersistentID": "C:/audio/one.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 0.5, "durationInModificationTime": 1.0,
                      "startInPlaybackTime": 4.0, "durationInPlaybackTime": 2.0,
                      "isTimestretchEnabled": false },
                    { "audioSourcePersistentID": "C:/audio/one.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 1.5, "durationInModificationTime": 0.5,
                      "startInPlaybackTime": 6.0, "durationInPlaybackTime": 0.5 }
                ]
            }"#,
    )
    .expect("probe-shaped document parses")
}

fn assert_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "expected {expected}, got {actual}"
    );
}

/// take 的 `playback_rate` 在 JSON 里是 **f32**（内核模型的列类型），
/// 所以按 f32 精度比较，不能用 f64 的 1e-9。
fn assert_rate(actual: f32, expected: f64) {
    assert!(
        (f64::from(actual) - expected).abs() < 1e-6,
        "expected {expected}, got {}",
        actual
    );
}

/// **Cubase 15 的现场读数**：48 kHz / 1526332 帧素材放进 44.1 kHz 工程。
///
/// `durationMod = durationPlay = 34.610703`，而 34.610703 × 44100 恰好等于源帧数 ——
/// 宿主把修改时长按**工程**速率折算。真实播放速率是 44100/48000 = 0.91875：
/// 31.7986 s 的源内容要铺满 34.6107 s 的工程时间。
fn cubase_rate_mismatched_document() -> AraDocument {
    let mut doc = ara_document_from_json(
        r#"{
                "documentName": "session",
                "audioSources": [
                    { "persistentID": "C:/media/Vocal-5-1.wav", "name": "vocal",
                      "sampleRate": 48000.0, "sampleCount": 1526332,
                      "durationSeconds": 31.798583333333334, "channelCount": 2,
                      "sampleAccessEnabled": true }
                ],
                "musicalContexts": [
                    { "name": "ctx", "regionSequences": [
                        { "name": "Vocal", "orderIndex": 0, "playbackRegionCount": 1 }
                    ] }
                ],
                "audioModifications": [
                    { "persistentID": "mod-1", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav" }
                ],
                "playbackRegions": [
                    { "name": "vocal", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 0.0, "durationInModificationTime": 34.610703,
                      "startInPlaybackTime": 0.0, "durationInPlaybackTime": 34.610703 }
                ]
            }"#,
    )
    .expect("rate-mismatched document parses");
    doc.project_sample_rate = Some(44100.0);
    doc
}

/// **Cubase 15 连续分割的现场读数**：同一条源，七条半段的 `startMod` / `durPlay`
/// 直接取自 2026-10-13 真机日志（22:21–22:22 会话）。见
/// [`tests::a_nonzero_modification_start_is_converted_into_source_seconds`]。
fn cubase_split_document() -> AraDocument {
    let mut doc = ara_document_from_json(
        r#"
            {
                "documentName": "session",
                "audioSources": [
                    { "persistentID": "C:/media/Vocal-5-1.wav", "name": "vocal",
                      "sampleRate": 48000.0, "sampleCount": 1526332,
                      "durationSeconds": 31.798583333333334, "channelCount": 2,
                      "sampleAccessEnabled": true }
                ],
                "musicalContexts": [
                    { "name": "ctx", "regionSequences": [
                        { "name": "Vocal", "orderIndex": 0, "playbackRegionCount": 8 }
                    ] }
                ],
                "audioModifications": [
                    { "persistentID": "mod-1", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav" }
                ],
                "playbackRegions": [
                    { "name": "s10", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 10.0, "durationInModificationTime": 24.610703,
                      "startInPlaybackTime": 10.0, "durationInPlaybackTime": 24.610703 },
                    { "name": "s16", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 16.0, "durationInModificationTime": 18.610703,
                      "startInPlaybackTime": 16.0, "durationInPlaybackTime": 18.610703 },
                    { "name": "s20", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 20.0, "durationInModificationTime": 14.610703,
                      "startInPlaybackTime": 20.0, "durationInPlaybackTime": 14.610703 },
                    { "name": "s22", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 22.0, "durationInModificationTime": 12.610703,
                      "startInPlaybackTime": 22.0, "durationInPlaybackTime": 12.610703 },
                    { "name": "s26", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 26.0, "durationInModificationTime": 8.610703,
                      "startInPlaybackTime": 26.0, "durationInPlaybackTime": 8.610703 },
                    { "name": "s28", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 28.0, "durationInModificationTime": 6.610703,
                      "startInPlaybackTime": 28.0, "durationInPlaybackTime": 6.610703 },
                    { "name": "s30", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 30.0, "durationInModificationTime": 4.610703,
                      "startInPlaybackTime": 30.0, "durationInPlaybackTime": 4.610703 },
                    { "name": "s32", "audioSourcePersistentID": "C:/media/Vocal-5-1.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 32.0, "durationInModificationTime": 2.610703,
                      "startInPlaybackTime": 32.0, "durationInPlaybackTime": 2.610703 }
                ]
            }"#,
    )
    .expect("split document parses");
    doc.project_sample_rate = Some(44100.0);
    doc
}

/// 宿主通报工程速率时，48 kHz 素材进 44.1 kHz 工程必须得到 0.91875 的播放速率，
/// 且**不能**再夹源窗口 —— 31.7986 s 的源内容要完整消费。
///
/// 【为什么这是回归测试】此前 `playback_rate = durationMod / durationPlay`，两个数同在
/// 工程速率域，比值恒为 1；真实速率被抹平后，素材按自身速率播完、剩下的工程时间留白，
/// 用户听感是"ARA 前后不一致"。而夹窗口那个缓解恰好相反：它保音高、丢内容。
#[test]
fn a_rate_mismatched_source_is_stretched_not_clamped_when_the_host_reports_the_project_rate() {
    let doc = cubase_rate_mismatched_document();
    assert_eq!(
        resolve_project_rate(&doc).origin,
        ProjectRateOrigin::Host,
        "宿主通报的速率必须优先于推导"
    );
    assert!(
        has_observed_time_stretch(&doc),
        "两个时长相等但速率不是 1：这条 region 确实在拉伸"
    );

    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    let clip = &outcome.timeline.clips[0];
    let take = &clip.takes[0];
    assert_rate(take.playback_rate, 44100.0 / 48000.0);
    assert_close(take.source_start_sec, 0.0);
    // 源窗口是**折算后**的消费跨度：34.610703 × 0.91875 ≈ 31.7986 s，正好整条源。
    // 用 1e-5 而不是 1e-9：`playback_rate` 经 JSON 落到 f32，回读时已损失一位。
    assert!(
        (take.source_end_sec - 31.798583333333334).abs() < 1e-5,
        "got {}",
        take.source_end_sec
    );
    assert_close(clip.length_sec, 34.610703);
}

/// **Cubase 15 连续分割的现场读数**：48 kHz / 31.798583 s 素材放进 44.1 kHz 工程，
/// 一条 region 在 10 / 16 / 20 / 22 / 26 / 28 / 30 s 处被分割后的七条半段。
///
/// 【为什么必须钉住这一条】前三轮（共 75 项）把"分割报错 / 片段消失"归因于祖先歧义与
/// 身份派生，全部修完、日志证明生效，用户仍然报错 —— 因为真因是这里：
/// `source_span_start` 取了**工程秒**的 `startInModificationTime` 却当成**源秒**用。
/// 越界量 = `startMod × (1 − 44100/48000)`，实测七条依次是
/// 0.8125 / 1.3000 / 1.6250 / 1.7875 / 2.1125 / 2.2750 / 2.4375 s，与上式**误差为 0**。
/// 起点 ≥ 31.1 s 的片段因此整条被判"落在源外"而跳过（"片段失踪"）。
///
/// 【为什么既有测试没抓到】所有既有夹具的 `startInModificationTime` 都是 0，而
/// `0 × 0.91875 = 0` —— 缺陷在起点为 0 时完全不可见。本测试是全仓第一个起点非零的夹具。
#[test]
fn a_nonzero_modification_start_is_converted_into_source_seconds() {
    let doc = cubase_split_document();
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    assert_eq!(outcome.timeline.clips.len(), 8);

    let ratio = 44100.0 / 48000.0;
    // 八条半段的 `startMod + durPlay` 都等于整条素材的工程秒长度 34.610703，
    // 所以折算后**每一条的源窗终点都恰好落在源尾**，一条都不该被夹、更不该被跳过。
    //
    // 【为什么最后一条是 32.0 s】它是"片段失踪"的边界：`32.0 > 31.798583`（源长），
    // 所以**起点不折算**时 `source_span_start` 会被夹成源尾、与 `source_span_end` 相等，
    // 整条被判 `SourceWindowOutsideSource` 跳过 —— 这正是用户看到的"分割后片段失踪"。
    for (clip, (start_mod, dur_play)) in outcome.timeline.clips.iter().zip([
        (10.0, 24.610703),
        (16.0, 18.610703),
        (20.0, 14.610703),
        (22.0, 12.610703),
        (26.0, 8.610703),
        (28.0, 6.610703),
        (30.0, 4.610703),
        (32.0, 2.610703),
    ]) {
        let take = &clip.takes[0];
        // 时间线位置与长度是**工程秒**，原样透传（只有源窗需要折算）。
        assert!((clip.start_sec - start_mod).abs() < 1e-6);
        assert!((clip.length_sec - dur_play).abs() < 1e-6);
        let expected_start = start_mod * ratio;
        assert!(
            (take.source_start_sec - expected_start).abs() < 1e-6,
            "startMod={start_mod}: expected source_start={expected_start}, got {}",
            take.source_start_sec
        );
        // 终点是整条源（34.610703 × 0.91875 = 31.798583）—— 折算把起点带上之后，
        // 它不再越界；越界曾经正是"片段失踪"的成因。
        assert!(
            (take.source_end_sec - 31.798583333333334).abs() < 1e-5,
            "startMod={start_mod}: expected source_end≈31.7986, got {}",
            take.source_end_sec
        );
        assert_rate(take.playback_rate, ratio);
        // 位置（不是时长）决定窗口起点，所以 playback_rate 的拉伸分量不参与它。
        assert!(
            take.source_end_sec <= 31.798583333333334 + 1e-6,
            "startMod={start_mod}: window must stay inside the source"
        );
    }
}

/// 拿不到工程速率时**不猜**：退回夹窗口 + 保音高的既有降级，并记下现场数字。
#[test]
fn a_rate_mismatched_source_falls_back_to_clamping_when_no_project_rate_is_known() {
    let mut doc = cubase_rate_mismatched_document();
    doc.project_sample_rate = None;
    // 推导路径被 `startInModificationTime > 0` 之外的判据挡住前先确认：
    // 这条 region 覆盖整条源，所以推导**会**成功 —— 要测"未知"必须连源帧数一并抹掉。
    doc.audio_sources[0].sample_count = 0;
    assert_eq!(
        resolve_project_rate(&doc).origin,
        ProjectRateOrigin::Unknown
    );

    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    let take = &outcome.timeline.clips[0].takes[0];
    // 速率退回宿主比值（1.0），源窗口夹到源的真实长度。
    assert_rate(take.playback_rate, 1.0);
    assert_close(take.source_end_sec, 31.798583333333334);
}

/// 宿主没通报工程速率时**不猜** —— 这条契约曾经被违反过，必须钉住。
///
/// 【为什么不能推导】`sampleCount / durationMod` 看似给出工程速率，但它在数学上
/// **不可识别**：源跨度折算后恒等于 `sampleCount / sr`，与推导值无关（见
/// [`resolve_project_rate`] 的推导）。也就是说"素材率 ≠ 工程率的整条 region"与
/// "被裁剪过的 region"给出的数据**完全一样**。真实反例是 REAPER 夹具：44100 Hz /
/// 88200 帧、region 取 0.5 s，推导给出 176400 Hz 并据此把源窗口放大 4 倍，
/// 参数曲线锚点随之整体错位（`source_parameter_atlas_moves_and_stretches_…`
/// 因此由 0.5 步进变成 0.125 步进）。
///
/// 所以这里断言：没有宿主通报就没有速率，映射退回夹窗口 + 保音高。
#[test]
fn no_project_rate_means_no_correction_rather_than_a_guess() {
    let mut doc = cubase_rate_mismatched_document();
    doc.project_sample_rate = None;
    let resolved = resolve_project_rate(&doc);
    assert_eq!(resolved.origin, ProjectRateOrigin::Unknown);
    assert_eq!(resolved.rate, 0.0);

    let take = &ara_document_to_timeline_reporting(&doc)
        .expect("document maps")
        .timeline
        .clips[0]
        .takes[0];
    // 速率退回宿主比值，源窗口夹到源的真实长度 —— 音高保住了，尾部留白。
    assert_rate(take.playback_rate, 1.0);
    assert_close(take.source_end_sec, 31.798583333333334);
}

/// 宿主自己声明的拉伸必须**保留**，不能被速率校正抹掉。
#[test]
fn a_host_declared_stretch_survives_the_rate_correction() {
    let doc = probe_shaped_document();
    let clip = &ara_document_to_timeline(&doc).unwrap().clips[0];
    // 源率 48000、工程率未知 ⇒ 校正因子缺席，比值 0.5 原样保留。
    assert_rate(clip.takes[0].playback_rate, 0.5);
}

/// 同源同工程率下，宿主的拉伸比值与速率校正**相乘**。
#[test]
fn the_rate_correction_multiplies_the_host_ratio() {
    let mut doc = probe_shaped_document();
    doc.project_sample_rate = Some(44100.0);
    // 48 kHz 源、44.1 kHz 工程、宿主声明 0.5 ⇒ 0.5 × 44100/48000。
    let clip = &ara_document_to_timeline(&doc).unwrap().clips[0];
    assert_rate(clip.takes[0].playback_rate, 0.5 * 44100.0 / 48000.0);
}

/// 明显荒谬的工程速率必须被拒，不能拿去折算任何东西。
#[test]
fn an_implausible_reported_project_rate_is_ignored() {
    let mut doc = cubase_rate_mismatched_document();
    doc.project_sample_rate = Some(1.0);
    doc.audio_sources[0].sample_count = 0;
    assert_eq!(
        resolve_project_rate(&doc).origin,
        ProjectRateOrigin::Unknown,
        "1 Hz 不是可信的工程速率"
    );
}

/// **REAPER 现场读数（2026-12-12 18:28–18:31）**：44.1 kHz / 332.397279 s 的素材放进
/// 48 kHz 工程，两条 item 的 `SOFFS` 分别是 315.3503275 与 307.4496206。
///
/// 【为什么这两条能判死域】"修改时间是工程域"这一假设要求源窗口落在
/// `[0, 332.397279 ÷ (48000/44100) = 305.390000]` 之内 —— 而这两条都越过它，
/// 于是假设被**证伪**，域只能是源域。旧实现无条件乘 `projectRate/sourceRate`，
/// 把它们算到 343.24 s / 334.6 s 并整条丢弃（现场日志 `#16` / `#46`）。
fn reaper_late_region_document() -> AraDocument {
    let mut doc = ara_document_from_json(
        r#"{
                "documentName": "session",
                "audioSources": [
                    { "persistentID": "C:/media/take.wav", "name": "take", "sampleRate": 44100.0,
                      "sampleCount": 14658720, "durationSeconds": 332.39727891156463,
                      "channelCount": 1, "sampleAccessEnabled": true }
                ],
                "musicalContexts": [
                    { "name": "ctx", "regionSequences": [
                        { "name": "Track", "orderIndex": 0, "playbackRegionCount": 2 }
                    ] }
                ],
                "audioModifications": [
                    { "persistentID": "mod-1", "audioSourcePersistentID": "C:/media/take.wav" }
                ],
                "playbackRegions": [
                    { "name": "late", "audioSourcePersistentID": "C:/media/take.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 315.350327, "durationInModificationTime": 0.475302,
                      "startInPlaybackTime": 200.0, "durationInPlaybackTime": 0.475302 },
                    { "name": "later", "audioSourcePersistentID": "C:/media/take.wav",
                      "audioModificationPersistentID": "mod-1", "regionSequenceIndex": 0,
                      "startInModificationTime": 307.449621, "durationInModificationTime": 0.335675,
                      "startInPlaybackTime": 201.0, "durationInPlaybackTime": 0.335675 }
                ]
            }"#,
    )
    .expect("reaper-shaped document parses");
    doc.project_sample_rate = Some(48000.0);
    doc
}

/// **域 = 源域时，靠后的 region 必须原样落在源内。**
///
/// 【为什么这是本轮最关键的一条回归】用户报的"片段不显示 + 永远等待宿主音频"，
/// 真因就是这两条 region 被算到源外并整条丢弃；而它们越界的**唯一**原因是起点被
/// 无条件乘了 48000/44100 = 1.088435。
#[test]
fn reaper_source_domain_keeps_late_regions_inside_the_source() {
    let doc = reaper_late_region_document();
    assert_eq!(
        resolve_modification_domain(&doc),
        ModificationTimeDomain::Source,
        "两条越界的 startMod 证伪了工程域假设"
    );
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    assert_eq!(outcome.timeline.clips.len(), 2, "两条都必须映射出来");

    let take = &outcome.timeline.clips[0].takes[0];
    assert_close(take.source_start_sec, 315.350327);
    assert!(
        (take.source_end_sec - (315.350327 + 0.475302)).abs() < 1e-5,
        "got {}",
        take.source_end_sec
    );
    // 源域下"一秒就是一秒"：PLAYRATE 1.0 的 item 不该被再乘一次速率校正。
    assert_rate(take.playback_rate, 1.0);
}

/// **Cubase 15 的工程域仍然必须乘速率校正**（不能因为修 REAPER 把这条路径删掉）。
#[test]
fn cubase_project_domain_still_scales_the_start() {
    let doc = cubase_split_document();
    assert_eq!(
        resolve_modification_domain(&doc),
        ModificationTimeDomain::Project
    );
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    let take = &outcome.timeline.clips[0].takes[0];
    // s10：startMod = 10 ⇒ 源窗口起点 10 × 44100/48000 = 9.1875。
    assert!(
        (take.source_start_sec - 9.1875).abs() < 1e-6,
        "{}",
        take.source_start_sec
    );
    assert_rate(take.playback_rate, 44100.0 / 48000.0);
}

/// **工程率 == 源率时两种域逐位相同**：乘法是恒等，判定结果不影响任何读数。
#[test]
fn equal_rates_make_the_domain_irrelevant() {
    let mut doc = reaper_late_region_document();
    doc.project_sample_rate = Some(44100.0);
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    let take = &outcome.timeline.clips[0].takes[0];
    assert_close(take.source_start_sec, 315.350327);
    assert_rate(take.playback_rate, 1.0);
}

/// **判不出来时保持历史行为**（按工程域折算），并限流报一行读数。
///
/// 【为什么必须保留这一支】两条指纹都不成立时（短 region、没有任何整份覆盖），
/// 任何"猜一个域"的做法都会在另一台宿主上整体偏 8.8%。宁可保持改动前的行为，
/// 也不能把判据建立在不可识别的数据上。
#[test]
fn unknown_domain_keeps_the_legacy_scale_and_reports_once() {
    let mut doc = probe_shaped_document();
    doc.project_sample_rate = Some(44100.0);
    // region 0：startMod 0.5 / durMod 1.0，源 3.0 s ⇒ 两种假设都落在源内 ⇒ 无证据。
    assert_eq!(
        resolve_modification_domain(&doc),
        ModificationTimeDomain::Unknown
    );
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    let take = &outcome.timeline.clips[0].takes[0];
    assert_close(take.source_start_sec, 0.5 * 44100.0 / 48000.0);
}

/// **域判定与速率算式必须同源**：域说"源域"⇒ 速率恰为宿主比值；否则恰为比值 × 校正。
///
/// 【为什么钉这条】两者此前各判一次（`region_playback_rate` 内部自带一份指纹），
/// 判据迟早分叉 —— 本次现场就是分叉的现场。
#[test]
fn domain_resolution_agrees_with_region_playback_rate() {
    for doc in [
        reaper_late_region_document(),
        cubase_rate_mismatched_document(),
        cubase_split_document(),
    ] {
        let domain = resolve_modification_domain(&doc);
        let project_rate = resolve_project_rate(&doc).rate;
        for region in &doc.playback_regions {
            let source = doc
                .audio_sources
                .iter()
                .find(|source| source.persistent_id == region.audio_source_persistent_id)
                .expect("fixture region points at a known source");
            let host_ratio =
                region.duration_in_modification_time / region.duration_in_playback_time;
            let rate = region_playback_rate(region, source.sample_rate, project_rate, domain);
            let expected = if domain.scales_positions() {
                host_ratio * (project_rate / source.sample_rate)
            } else {
                host_ratio
            };
            assert!(
                (rate - expected).abs() < 1e-9,
                "domain={} rate={rate} expected={expected}",
                domain.as_str()
            );
        }
    }
}

#[test]
fn json_round_trip_reads_the_probe_shape() {
    let doc = probe_shaped_document();
    assert_eq!(doc.document_name, "session");
    assert_eq!(doc.audio_sources.len(), 1);
    assert_eq!(doc.audio_sources[0].persistent_id, "C:/audio/one.wav");
    assert_eq!(doc.audio_sources[0].name.as_deref(), Some("one"));
    assert!(doc.audio_sources[0].sample_access_enabled);
    assert_eq!(doc.audio_modifications[0].persistent_id, "mod-1");
    assert_eq!(doc.playback_regions[0].region_sequence_index, Some(0));
    assert_eq!(doc.playback_regions[1].name, None);
}

#[test]
fn source_rates_and_stretch_are_read_from_the_document() {
    let doc = probe_shaped_document();
    assert_eq!(source_sample_rates(&doc), vec![48000]);
    // region 0 的 mod/play 时长不等 ⇒ 观察到拉伸。
    assert!(has_observed_time_stretch(&doc));

    let untimed = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "playbackRegionCount": 1 }] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "durationInModificationTime": 1.0, "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("untimed document parses");
    assert_eq!(source_sample_rates(&untimed), vec![44100]);
    assert!(!has_observed_time_stretch(&untimed));
}

#[test]
fn mapping_projects_track_and_clip_geometry_and_take_media() {
    let doc = probe_shaped_document();
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");

    assert!(outcome.skipped.is_empty());
    assert_eq!(outcome.clip_regions, vec![0, 1]);

    assert_eq!(outcome.timeline.tracks.len(), 1);
    let track = &outcome.timeline.tracks[0];
    assert_eq!(track.id, "ara-track-0");
    assert_eq!(track.name, "Track A");
    assert_eq!(track.order, 0);

    assert_eq!(outcome.timeline.clips.len(), 2);
    let clip = &outcome.timeline.clips[0];
    assert_eq!(clip.id, "ara-clip-1");
    assert_eq!(clip.track_id, "ara-track-0");
    assert_eq!(clip.name, "clip a");
    assert_close(clip.start_sec, 4.0);
    assert_close(clip.length_sec, 2.0);

    // take 物化到扁平投影：源窗口是**正放口径**（startMod .. startMod+durMod）。
    assert_eq!(clip.source_path.as_deref(), Some("C:/audio/one.wav"));
    assert_close(clip.source_start_sec, 0.5);
    assert_close(clip.source_end_sec, 1.5);
    assert_eq!(clip.source_sample_rate, Some(48000));
    assert_eq!(clip.source_channels, Some(2));
    assert_eq!(clip.duration_sec, Some(3.0));
    // 拉伸由时长比值表达，而不是 isTimestretchEnabled 旗标。
    assert!((clip.playback_rate - 0.5).abs() < 1e-6);

    // 第二条 region 名字缺席时回退到源名，且不拉伸。
    let second = &outcome.timeline.clips[1];
    assert_eq!(second.id, "ara-clip-2");
    assert_eq!(second.name, "one");
    assert_close(second.start_sec, 6.0);
    assert!((second.playback_rate - 1.0).abs() < 1e-6);
}

#[test]
fn playback_rate_comes_from_the_duration_ratio_not_the_stretch_flag() {
    // 旗标为 false，但时长确实不等：映射仍必须按比值给出速率。
    let doc = probe_shaped_document();
    assert!(!doc.playback_regions[0].is_timestretch_enabled);
    let clip = &ara_document_to_timeline(&doc).unwrap().clips[0];
    assert!((clip.playback_rate - 0.5).abs() < 1e-6);
}

/// 宿主给的修改时长可以超出源本身，而这不是它的错：素材采样率与工程采样率不同时，
/// 宿主按**工程**速率折算修改时长。
///
/// 实测 Cubase 15：48kHz / 1526332 帧素材进 44.1kHz 工程，宿主给
/// `durationMod = durationPlay = 34.610703`，而 34.610703 × 44100 = 1526332，恰好是
/// 源帧数；乘源速率 48000 则得 1661314，凭空多出 8.2%。
///
/// 旧行为把这个越界一路带到渲染校验，被 `SnapshotError::InvalidGeometry` **致命**
/// 拒绝 —— 整条时间线一条片段都发布不出来，用户看到
/// "尚未应用：unsupported host region: InvalidGeometry"。这里钉住：越界绝不赔上整条时间线。
///
/// 【本用例为什么退回夹窗口】这个夹具没有宿主通报的工程速率（`project_sample_rate`
/// 缺席），而推导路径已被证明不可识别（见 [`resolve_project_rate`]）。所以速率保持
/// 宿主比值 1.0、源窗口夹到源长度 —— 这是**已知会丢尾部内容**的降级，但它保音高、
/// 不发明拉伸。真正带速率的那条路径由
/// `a_rate_mismatched_source_is_stretched_not_clamped_…` 覆盖。
#[test]
fn a_modification_window_beyond_the_source_is_not_fatal() {
    // 源：48000 Hz / 144000 帧 = 3.0 s。region 声明的修改窗口 3.2635 s = 144000/44100，
    // 正是"宿主按工程速率折算"的形状。
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 48000.0, "sampleCount": 144000,
                      "durationSeconds": 3.0, "channelCount": 2, "sampleAccessEnabled": true }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "playbackRegionCount": 1 }] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "startInModificationTime": 0.0, "durationInModificationTime": 3.2635,
                      "startInPlaybackTime": 0.0, "durationInPlaybackTime": 3.2635 }
                ]
            }"#,
    )
    .expect("document parses");

    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    // 关键断言：**不跳过、不失败** —— clip 必须发布出来。
    assert!(
        outcome.skipped.is_empty(),
        "a window past the source must not drop the clip: {:?}",
        outcome.skipped.iter().map(|s| s.reason).collect::<Vec<_>>()
    );
    assert_eq!(outcome.timeline.clips.len(), 1);

    let clip = &outcome.timeline.clips[0];
    // 播放几何保持宿主原值：clip 仍是 3.2635 s。
    assert_close(clip.length_sec, 3.2635);
    // 没有工程速率 ⇒ 不猜，速率保持宿主比值。
    assert_rate(clip.takes[0].playback_rate, 1.0);
    assert_close(clip.source_start_sec, 0.0);
    // 源窗口夹到源的真实长度：越界部分由渲染读成静音，而不是去读不存在的样本。
    assert_close(clip.source_end_sec, 3.0);
}

/// **身份必须来自 region key，而不是 region 在文档里的位置。**
///
/// 【为什么这是回归测试】`ara-clip-{index+1}` 是位置派生的：宿主删掉靠前一条 region
/// 之后，其后所有 clip 的 id 整体前移，而参数表（`params_by_root_track`、
/// parameter atlas、`track_bindings`）全部按 id 索引 —— 于是编辑挂到错误的 clip 上，
/// 或干脆查不到身份。这正是 Cubase 下"编辑操作不更新 ARA"的直接机理。
///
/// 这条测试构造"删掉第一条 region"前后的两份文档，断言**存活** clip 的身份不变。
#[test]
fn clip_identity_comes_from_the_region_key_not_the_position() {
    // 三条 region，key 分别是 11 / 22 / 33（同一条源、同一条修改）。
    let mut doc = ara_document_from_json(
            r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0, "sampleCount": 88200,
                      "durationSeconds": 2.0, "channelCount": 2, "sampleAccessEnabled": true }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "name": "T", "orderIndex": 0, "playbackRegionCount": 3 }] }
                ],
                "playbackRegions": [
                    { "name": "a", "audioSourcePersistentID": "s",
                      "audioModificationPersistentID": "m", "regionSequenceIndex": 0,
                      "startInModificationTime": 0.0, "durationInModificationTime": 0.5,
                      "startInPlaybackTime": 0.0, "durationInPlaybackTime": 0.5 },
                    { "name": "b", "audioSourcePersistentID": "s",
                      "audioModificationPersistentID": "m", "regionSequenceIndex": 0,
                      "startInModificationTime": 0.5, "durationInModificationTime": 0.5,
                      "startInPlaybackTime": 0.5, "durationInPlaybackTime": 0.5 },
                    { "name": "c", "audioSourcePersistentID": "s",
                      "audioModificationPersistentID": "m", "regionSequenceIndex": 0,
                      "startInModificationTime": 1.0, "durationInModificationTime": 0.5,
                      "startInPlaybackTime": 1.0, "durationInPlaybackTime": 0.5 }
                ]
            }"#,
        )
        .expect("document parses");
    let identities = MappingIdentities {
        region_keys: vec![11, 22, 33],
        sequence_ids: vec![String::new()],
        live_sequences: vec![true],
    };
    let before =
        ara_document_to_timeline_with_identities(&doc, &identities).expect("document maps");
    assert_eq!(
        before
            .timeline
            .clips
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        vec!["ara-region-11", "ara-region-22", "ara-region-33"]
    );

    // 宿主销毁了第一条 region：文档里只剩 b 与 c，而**它们的 key 不变**。
    doc.playback_regions.remove(0);
    let after = ara_document_to_timeline_with_identities(
        &doc,
        &MappingIdentities {
            region_keys: vec![22, 33],
            sequence_ids: vec![String::new()],
            live_sequences: vec![true],
        },
    )
    .expect("document maps");
    assert_eq!(
        after
            .timeline
            .clips
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        vec!["ara-region-22", "ara-region-33"],
        "删除靠前的 region 不能改变其余 clip 的身份"
    );
    // 几何也跟着走：b 仍在 0.5 s 起。
    assert_close(after.timeline.clips[0].start_sec, 0.5);
}

/// **track 的排序值取宿主的 `orderIndex`，而 region→track 归属仍按扁平位置。**
///
/// 【为什么两件事必须分开】内核按 `order` 排序显示轨道，所以 `orderIndex` 是"宿主
/// 认为的次序"；而 `region_sequence_of` 返回的是**扁平位置**下标，`track_ids` 必须
/// 按同一顺序排列，否则 region 会挂到错误的轨道上。把数组按 orderIndex 重排会同时
/// 破坏归属 —— 所以这里只改排序值。
#[test]
fn track_order_follows_the_host_order_index_while_attribution_stays_positional() {
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0, "sampleCount": 88200,
                      "durationSeconds": 2.0, "channelCount": 2, "sampleAccessEnabled": true }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [
                        { "name": "second", "orderIndex": 5, "playbackRegionCount": 1 },
                        { "name": "first", "orderIndex": 1, "playbackRegionCount": 1 }
                    ] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "regionSequenceIndex": 0, "startInModificationTime": 0.0,
                      "durationInModificationTime": 0.5, "startInPlaybackTime": 0.0,
                      "durationInPlaybackTime": 0.5 },
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "regionSequenceIndex": 1, "startInModificationTime": 0.5,
                      "durationInModificationTime": 0.5, "startInPlaybackTime": 0.5,
                      "durationInPlaybackTime": 0.5 }
                ]
            }"#,
    )
    .expect("document parses");
    let timeline = ara_document_to_timeline(&doc).expect("document maps");
    // 排序值来自 orderIndex（5 与 1），不是枚举序号（0 与 1）。
    assert_eq!(timeline.tracks[0].order, 5);
    assert_eq!(timeline.tracks[1].order, 1);
    // 而归属仍按位置：第 0 条 region 挂第 0 条 track，第 1 条挂第 1 条。
    assert_eq!(timeline.clips[0].track_id, timeline.tracks[0].id);
    assert_eq!(timeline.clips[1].track_id, timeline.tracks[1].id);
}

/// 没有身份信息时退回位置派生 —— 探针/测试夹具仍可工作。
#[test]
fn identity_falls_back_to_the_position_when_no_key_is_supplied() {
    let doc = probe_shaped_document();
    let timeline = ara_document_to_timeline(&doc).expect("document maps");
    assert_eq!(timeline.clips[0].id, "ara-clip-1");
    assert_eq!(timeline.tracks[0].id, "ara-track-0");
}

/// 整条 region 都落在源之外时跳过该 clip —— 与"源不存在"分开记因，但同样不失败。
#[test]
fn a_region_entirely_outside_the_source_keeps_the_clip_and_plays_silence() {
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 48000.0, "sampleCount": 144000,
                      "durationSeconds": 3.0, "channelCount": 2, "sampleAccessEnabled": true }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "playbackRegionCount": 1 }] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "startInModificationTime": 5.0, "durationInModificationTime": 1.0,
                      "startInPlaybackTime": 0.0, "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("document parses");

    // 【I9：整窗越界只降级一段音频，绝不让片段消失】
    //
    // 旧行为是"这条 region 不存在"：不产出行 ⇒ 装配时该 item 拿不到媒体身份 ⇒
    // 界面上一条永远"正在等待宿主完成音频分配"的占位 ⇒ 它进不了 `clip_ids` ⇒
    // 显示/分析两份投影永久不同（自激渲染的燃料）。现在它是一条**退化 clip**：
    // 有名字、有几何、有媒体身份，源窗口收成空 ⇒ 渲染输出静音。
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(
        outcome.skipped.is_empty(),
        "越界不再计入跳过：{:?}",
        outcome.skipped
    );
    assert_eq!(outcome.timeline.clips.len(), 1, "片段必须仍然存在");
    let take = &outcome.timeline.clips[0].takes[0];
    assert_close(take.source_start_sec, 3.0);
    assert_close(take.source_end_sec, 3.0);
    assert_eq!(
        SkipReason::SourceWindowOutsideSource.as_str(),
        "source_window_outside_source"
    );
}

#[test]
fn zero_length_region_is_skipped_without_failing_the_document() {
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "playbackRegionCount": 1 }] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "durationInPlaybackTime": 0.0 }
                ]
            }"#,
    )
    .expect("document parses");

    // 整份映射**不**失败（这正是"一个零长度 item 打死整个插件"的修复点）。
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(outcome.timeline.clips.is_empty());
    assert_eq!(
        outcome.skipped,
        vec![SkippedRegion {
            index: 0,
            reason: SkipReason::NonPositivePlaybackDuration,
        }]
    );
    assert_eq!(
        SkipReason::NonPositivePlaybackDuration.as_str(),
        "non_positive_duration"
    );
}

#[test]
fn unknown_source_and_modification_are_skipped_locally_with_reasons() {
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "playbackRegionCount": 2 }] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "missing", "audioModificationPersistentID": "m",
                      "durationInPlaybackTime": 1.0 },
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "missing",
                      "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("document parses");

    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert!(outcome.timeline.clips.is_empty());
    assert_eq!(
        outcome.skipped,
        vec![
            SkippedRegion {
                index: 0,
                reason: SkipReason::UnknownSource,
            },
            SkippedRegion {
                index: 1,
                reason: SkipReason::UnknownModification,
            },
        ]
    );
    assert_eq!(SkipReason::UnknownSource.as_str(), "unknown_source");
    assert_eq!(
        SkipReason::UnknownModification.as_str(),
        "unknown_modification"
    );
}

#[test]
fn clip_regions_keeps_original_indices_when_a_middle_region_is_skipped() {
    // 【为什么钉这条】调用方靠 `clip_regions` 把身份挂回 region key；一旦有 region
    // 被跳过，按顺序 zip 就会整体错位，把身份挂到错误的 clip 上。
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "playbackRegionCount": 3 }] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "startInPlaybackTime": 0.0, "durationInPlaybackTime": 1.0 },
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "startInPlaybackTime": 1.0, "durationInPlaybackTime": 0.0 },
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "startInPlaybackTime": 2.0, "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("document parses");

    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert_eq!(outcome.clip_regions, vec![0, 2]);
    assert_eq!(
        outcome.skipped,
        vec![SkippedRegion {
            index: 1,
            reason: SkipReason::NonPositivePlaybackDuration,
        }]
    );
    // clip id 也按**原文档下标**生成，跳过后不前移。
    let ids = outcome
        .timeline
        .clips
        .iter()
        .map(|clip| clip.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, vec!["ara-clip-1", "ara-clip-3"]);
}

#[test]
fn fallback_ownership_splits_by_declared_region_counts() {
    // 没有 regionSequenceIndex 的探针 dump：按各序列声明的数量顺序切分。
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [
                        { "name": "A", "playbackRegionCount": 1 },
                        { "name": "B", "playbackRegionCount": 1 }
                    ] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "startInPlaybackTime": 0.0, "durationInPlaybackTime": 1.0 },
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "startInPlaybackTime": 1.0, "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("document parses");

    let timeline = ara_document_to_timeline(&doc).expect("document maps");
    assert_eq!(timeline.tracks.len(), 2);
    assert_eq!(timeline.tracks[0].id, "ara-track-0");
    assert_eq!(timeline.tracks[1].id, "ara-track-1");
    assert_eq!(timeline.clips[0].track_id, "ara-track-0");
    assert_eq!(timeline.clips[1].track_id, "ara-track-1");
}

/// 声明数量与扁平列表对不上**不再整份失败**：按声明数量切分，多出来的 region 归到
/// 第一条序列。宿主不填 `playbackRegionCount` 时插件仍要能显示片段，而不是一片空白。
#[test]
fn declared_count_mismatch_falls_back_to_the_first_sequence() {
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "playbackRegionCount": 1 }] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "durationInPlaybackTime": 1.0 },
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("document parses");

    // 声明 1 条、实际 2 条 ⇒ 两条都落在首条序列上，映射成功而不是整份失败。
    let timeline = ara_document_to_timeline(&doc).expect("mismatch must not be fatal");
    assert_eq!(timeline.clips.len(), 2);
    assert!(timeline
        .clips
        .iter()
        .all(|clip| clip.track_id == "ara-track-0"));
}

/// 完全没有 region sequence 时，region 无轨可归 —— 如实逐条跳过，而不是整份失败。
#[test]
fn regions_without_any_sequence_are_skipped_individually() {
    let doc = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("document parses");
    let outcome = ara_document_to_timeline_reporting(&doc).expect("must not be fatal");
    assert!(outcome.timeline.clips.is_empty());
    assert_eq!(outcome.skipped.len(), 1);
    assert_eq!(outcome.skipped[0].reason, SkipReason::UnknownRegionSequence);
}

#[test]
fn explicit_region_sequence_index_wins_and_out_of_range_is_skipped() {
    // 显式边存在时**不**做声明数量一致性检查。
    let explicit = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [
                        { "playbackRegionCount": 0 },
                        { "playbackRegionCount": 0 }
                    ] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "regionSequenceIndex": 1, "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("document parses");
    let outcome = ara_document_to_timeline_reporting(&explicit).expect("explicit ownership maps");
    assert!(outcome.skipped.is_empty());
    assert_eq!(outcome.timeline.clips[0].track_id, "ara-track-1");

    // 越界的显式下标 ⇒ 该 region 被跳过，其余照常。
    let out_of_range = ara_document_from_json(
        r#"{
                "audioSources": [
                    { "persistentID": "s", "sampleRate": 44100.0 }
                ],
                "audioModifications": [
                    { "persistentID": "m", "audioSourcePersistentID": "s" }
                ],
                "musicalContexts": [
                    { "regionSequences": [{ "playbackRegionCount": 0 }] }
                ],
                "playbackRegions": [
                    { "audioSourcePersistentID": "s", "audioModificationPersistentID": "m",
                      "regionSequenceIndex": 5, "durationInPlaybackTime": 1.0 }
                ]
            }"#,
    )
    .expect("document parses");
    let outcome = ara_document_to_timeline_reporting(&out_of_range).expect("document maps");
    assert!(outcome.timeline.clips.is_empty());
    assert_eq!(
        outcome.skipped,
        vec![SkippedRegion {
            index: 0,
            reason: SkipReason::UnknownRegionSequence,
        }]
    );
    assert_eq!(
        SkipReason::UnknownRegionSequence.as_str(),
        "unknown_region_sequence"
    );
}

#[test]
fn summary_and_clip_start_lines_are_stable() {
    let doc = probe_shaped_document();
    let timeline = ara_document_to_timeline(&doc).expect("document maps");
    assert_eq!(
        summary_line(&doc, &timeline),
        "ara: sources=1 modifications=1 regionSequences=1 playbackRegions=2 clips=2"
    );
    assert_eq!(
        clip_starts_line(&timeline),
        "ara: clipStartsSec=[4.000000,6.000000] n=2"
    );
}

#[test]
fn default_bpm_is_pinned() {
    assert_eq!(default_bpm(), 120.0);
}

/// **宿主给的序列颜色必须透到轨道上。**
///
/// 【为什么值得一条测试】`ARARegionSequenceProperties::color` 是 ARA 2.0 Draft 就
/// 有的字段（`ARAInterface.h:793`），而此前它被解析后即丢弃 —— 插件里的轨道全是
/// 默认色，多轨工程里认不出谁是谁。这条钉住"读进来的颜色确实到了时间线上"。
#[test]
fn a_host_sequence_color_becomes_the_track_color() {
    // 【为什么是 `r##"`】载荷里有 `"#3366cc"`，而 `"#` 会提前结束 `r#"` 原始串。
    let doc = ara_document_from_json(
            r##"{
                "documentName": "session",
                "audioSources": [{ "persistentID": "C:/a.wav", "name": "a", "sampleRate": 48000.0,
                    "sampleCount": 48000, "durationSeconds": 1.0, "channelCount": 1,
                    "sampleAccessEnabled": true }],
                "musicalContexts": [{ "name": "ctx", "regionSequences": [
                    { "name": "Vocal", "orderIndex": 0, "color": "#3366cc",
                      "playbackRegionCount": 1 }] }],
                "audioModifications": [{ "persistentID": "m1", "audioSourcePersistentID": "C:/a.wav" }],
                "playbackRegions": [{ "name": "r", "audioSourcePersistentID": "C:/a.wav",
                    "audioModificationPersistentID": "m1", "regionSequenceIndex": 0,
                    "startInModificationTime": 0.0, "durationInModificationTime": 1.0,
                    "startInPlaybackTime": 0.0, "durationInPlaybackTime": 1.0 }]
            }"##,
        )
        .expect("document with a colored sequence parses");
    let outcome = ara_document_to_timeline_reporting(&doc).expect("document maps");
    assert_eq!(outcome.timeline.tracks.len(), 1);
    assert_eq!(
        outcome.timeline.tracks[0].color, "#3366cc",
        "宿主的序列颜色必须成为轨道颜色"
    );
}

/// **回归：一条没有任何 playback region 的 region sequence 不得变成一行轨道。**
///
/// 【现场】ARA 里用"文件 → 导入音频"：宿主为它新建了一条轨，那条轨没有被本实例
/// 采纳（不在 `ui_scope` 里），它的 item 于是永远进不了清单 —— 而 ARA 文档里那条
/// **空** region sequence 反而被映射成一行轨。用户看到的是"凭空多出一条轨道"，
/// 重载之后又消失（重载后 `ui_scope` 仍不含它，于是它不再被呈现；音频却留在
/// 错的地方）。
///
/// 【契约】映射层只按**宿主文档里真实存在的 region** 造轨：零 region 的序列在本
/// 实例里没有任何可见内容。用户在宿主里自己新建的空轨不受影响 —— 它的权威在
/// 宿主清单（`present_host_inventory` 会为 `ui_tracks` 的每一条轨建行）。
#[test]
fn a_region_sequence_with_no_playback_region_is_not_a_track() {
    let mut doc: AraDocument = serde_json::from_str(
            r#"{
                "audioSources": [{ "persistentID": "src", "sampleRate": 48000, "sampleCount": 480000 }],
                "audioModifications": [{ "persistentID": "mod", "audioSourcePersistentID": "src" }],
                "musicalContexts": [{ "regionSequences": [
                    { "name": "with regions", "orderIndex": 0 },
                    { "name": "host made it and never used it", "orderIndex": 1 }] }],
                "playbackRegions": [
                    { "audioSourcePersistentID": "src", "audioModificationPersistentID": "mod",
                      "regionSequenceRef": 11,
                      "startInModificationTime": 0.0, "durationInModificationTime": 1.0,
                      "startInPlaybackTime": 0.0, "durationInPlaybackTime": 1.0 }]
            }"#,
        )
        .expect("document parses");
    doc.sequence_refs = vec![11, 22];
    let identities = MappingIdentities {
        region_keys: vec![7],
        sequence_ids: vec!["a".into(), "b".into()],
        live_sequences: vec![true, true],
    };
    let outcome =
        ara_document_to_timeline_with_identities(&doc, &identities).expect("document maps");
    let ids: Vec<&str> = outcome
        .timeline
        .tracks
        .iter()
        .map(|track| track.id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["ara-sequence-a"],
        "零 region 的序列不得产出一行空轨：{ids:?}"
    );
    assert_eq!(
        outcome.timeline.clips.len(),
        1,
        "有 region 的那条必须照常出现"
    );
    assert_eq!(outcome.timeline.clips[0].track_id, "ara-sequence-a");
}

/// **宿主重建 region sequence 不得把同一批片段拆到两条轨。**
///
/// 【为什么这是问题四的主回归】宿主分割 item 时常 `destroyRegionSequence(旧)` +
/// `createRegionSequence(新)`。旧实现按扁平位置下标归属，新序列换 slot 后
/// 存活 region 仍指向旧槽 ⇒ 旧槽生成一条空轨、新槽生成一条有片段的轨 ——
/// 用户看到"第 1 次分割多出一条轨，第 2 次分割旧轨才消失"。
#[test]
fn a_rebuilt_region_sequence_does_not_split_one_take_across_two_tracks() {
    let mut doc: AraDocument = serde_json::from_str(
            r#"{
                "audioSources": [{ "persistentID": "src", "sampleRate": 48000, "sampleCount": 480000 }],
                "audioModifications": [{ "persistentID": "mod", "audioSourcePersistentID": "src" }],
                "musicalContexts": [{ "regionSequences": [
                    { "name": "old", "orderIndex": 0 },
                    { "name": "new", "orderIndex": 0 }] }],
                "playbackRegions": [
                    { "audioSourcePersistentID": "src", "audioModificationPersistentID": "mod",
                      "regionSequenceIndex": 1, "regionSequenceRef": 42,
                      "startInModificationTime": 0.0, "durationInModificationTime": 0.5,
                      "startInPlaybackTime": 0.0, "durationInPlaybackTime": 0.5 },
                    { "audioSourcePersistentID": "src", "audioModificationPersistentID": "mod",
                      "regionSequenceIndex": 1, "regionSequenceRef": 42,
                      "startInModificationTime": 0.5, "durationInModificationTime": 0.5,
                      "startInPlaybackTime": 0.5, "durationInPlaybackTime": 0.5 }]
            }"#,
        )
        .expect("document parses");
    // 旧序列 7 已被宿主销毁，新序列 42 存活。
    doc.sequence_refs = vec![7, 42];
    let identities = MappingIdentities {
        region_keys: vec![11, 22],
        sequence_ids: vec!["old".into(), "new".into()],
        live_sequences: vec![false, true],
    };
    let outcome =
        ara_document_to_timeline_with_identities(&doc, &identities).expect("document maps");
    assert_eq!(
        outcome.timeline.tracks.len(),
        1,
        "已销毁的序列不得留下一条空轨"
    );
    assert_eq!(outcome.timeline.clips.len(), 2, "两个半段都必须保留");
    assert!(
        outcome
            .timeline
            .clips
            .iter()
            .all(|clip| clip.track_id == "ara-sequence-new"),
        "两个半段必须落在同一条存活轨道上：{:?}",
        outcome
            .timeline
            .clips
            .iter()
            .map(|clip| clip.track_id.as_str())
            .collect::<Vec<_>>()
    );
}
