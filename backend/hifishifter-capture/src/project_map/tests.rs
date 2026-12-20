use super::*;

fn cell(segments: &[ProjectMapSegment]) -> ProjectMapCell {
    let cell = ProjectMapCell::default();
    cell.publish(7, segments);
    cell
}

fn segment(tape_start: i64, tape_end: i64, project_start: i64, take: u64) -> ProjectMapSegment {
    ProjectMapSegment {
        tape_start,
        tape_end,
        project_start,
        take,
    }
}

/// **不变量：宿主读数落在片段之外时，工程位置跟着片段走。**
///
/// 【现场原形】片段起点 28.000 s（= 1 344 000 帧），宿主 `projectTimeSamples` 被
/// VEGAS 留在 893 720（18.62 s）。锚点必须答 1 344 000，而不是 893 720，也不是 0。
#[test]
fn project_position_follows_the_clip_when_the_playhead_is_outside_it() {
    const RATE: i64 = 48_000;
    let cell = cell(&[segment(0, 1_581_056, 28 * RATE, 1)]);
    let anchor = cell
        .anchor(893_720, AnchorPolicy::Auto)
        .expect("必须有锚点");
    assert_eq!(anchor.source, AnchorSource::Clip);
    assert_eq!(anchor.project(0), Some(28 * RATE));
    assert_eq!(anchor.project(RATE), Some(29 * RATE));
    // 宿主读数在窗口之外时只是一个无用的数：不参与换算。
    assert_eq!(
        cell.anchor(0, AnchorPolicy::Auto).map(|a| a.project(0)),
        Some(Some(28 * RATE))
    );
}

/// **不变量：宿主读数是片段内的播放头时，锚点跟着播放头。**
///
/// 【现场原形】VEGAS 预览：片段在 15.000 s，播放头在 33.625 s（1 614 000），预卷
/// 从播放头开始喂 9 040 帧。第五轮把喂入域 0 锚在片段起点 ⇒ 整段预卷读的是
/// `[15.000 s, 15.188 s]`，而宿主正在播 `[33.625 s, 33.813 s]` —— 用户听到的
/// 就是"片段起点的处理结果"，直到 kPlaying 升起、喂入流切回传输域才恢复。
#[test]
fn a_preview_that_starts_mid_item_anchors_on_the_playhead() {
    const RATE: i64 = 48_000;
    const CLIP_START: i64 = 15 * RATE;
    const PLAYHEAD: i64 = 1_614_000; // 33.625 s
    let cell = cell(&[segment(0, 1_568_768, CLIP_START, 1)]);
    let anchor = cell
        .anchor(PLAYHEAD, AnchorPolicy::Auto)
        .expect("必须有锚点");
    assert_eq!(anchor.source, AnchorSource::Playhead);
    assert_eq!(anchor.project(0), Some(PLAYHEAD));
    assert_eq!(anchor.project(9_040), Some(PLAYHEAD + 9_040));
    assert_eq!(
        anchor.project(1_568_768),
        None,
        "越过片段末尾的帧没有映射，必须退回直通"
    );
}

/// **不变量：从片段起点起播时，两条判据给出同一个数。**
///
/// 【为什么这条要留】它是"新规则不改变旧行为"的那一半：片段起点 = 播放头时，
/// 播放头锚点与片段锚点逐帧相同。第五轮的全部现场都是这个形状，所以那批用例
/// **不可能**发现缺陷 —— 这条把"为什么"钉在测试里。
#[test]
fn a_preview_at_the_item_start_is_unchanged() {
    const RATE: i64 = 48_000;
    const START: i64 = 15 * RATE;
    let cell = cell(&[segment(0, 960_000, START, 1)]);
    let playhead = cell.anchor(START, AnchorPolicy::Auto).unwrap();
    let clip = cell.anchor(START, AnchorPolicy::Clip).unwrap();
    assert_eq!(playhead.source, AnchorSource::Playhead);
    assert_eq!(clip.source, AnchorSource::Clip);
    for tape in [0_i64, 1, RATE, 960_000 - 1] {
        assert_eq!(
            playhead.project(tape),
            clip.project(tape),
            "从片段起点起播时两个锚点必须同值（tape={tape}）"
        );
    }
}

/// 没有映射时回答 `None` —— 调用方据此退回直通。
#[test]
fn an_empty_table_answers_none() {
    let cell = ProjectMapCell::default();
    assert!(cell.anchor(0, AnchorPolicy::Auto).is_none());
    assert!(cell.is_empty());
}

/// 落在所有片段之外时回答 `None`。
#[test]
fn a_tape_frame_outside_every_segment_answers_none() {
    let cell = cell(&[segment(0, 960, 5_000, 1)]);
    let anchor = cell.anchor(5_000, AnchorPolicy::Auto).expect("必须有锚点");
    assert!(anchor.project(960).is_none(), "片段末尾之外没有映射");
    assert!(anchor.project(-1).is_none(), "负的喂入帧没有意义");
    let before = cell.anchor(-1, AnchorPolicy::Auto).expect("必须有锚点");
    assert_eq!(before.source, AnchorSource::Clip);
    assert!(before.project(-1).is_none());
}

/// 多 take：宿主读数落在哪一片，就选哪一片；落在两片之外时退回工程上最早的一片。
#[test]
fn the_hint_disambiguates_two_takes() {
    // 两个 take 的磁带帧号都从 0 起（各自一份源），工程位置不同。
    let cell = cell(&[segment(0, 1_000, 10_000, 1), segment(0, 1_000, 40_000, 2)]);
    let second = cell.anchor(40_500, AnchorPolicy::Auto).unwrap();
    assert_eq!(second.take, 2, "读数在第二片里，必须选第二片");
    assert_eq!(second.source, AnchorSource::Playhead);
    assert_eq!(second.project(0), Some(40_500));

    let first = cell.anchor(10_500, AnchorPolicy::Auto).unwrap();
    assert_eq!(first.take, 1);
    assert_eq!(first.project(0), Some(10_500));

    let fallback = cell.anchor(0, AnchorPolicy::Auto).unwrap();
    assert_eq!(fallback.take, 1, "读数落在两片之外时按工程顺序取最早的一片");
    assert_eq!(fallback.source, AnchorSource::Clip);
    assert_eq!(fallback.project(0), Some(10_000));
}

/// 重新发布之后旧读数立刻失效（代次与内容一起换）。
#[test]
fn republishing_replaces_the_table() {
    let cell = cell(&[segment(0, 1_000, 10_000, 1)]);
    assert_eq!(cell.revision(), 7);
    cell.publish(9, &[segment(0, 2_000, 20_000, 2)]);
    assert_eq!(cell.revision(), 9);
    assert_eq!(
        cell.anchor(20_000, AnchorPolicy::Auto)
            .map(|a| a.project(1_500)),
        Some(Some(21_500))
    );
    // 旧表覆盖磁带 [0, 1000)；新表覆盖 [0, 2000)。2 500 帧只在新表之外 ——
    // 它必须解析不到任何东西，而不是退回旧片段的起点。
    assert!(
        cell.anchor(10_000, AnchorPolicy::Auto)
            .and_then(|a| a.project(2_500))
            .is_none(),
        "旧片段必须消失"
    );
}

/// 表超过容量时截断，而不是越界。
#[test]
fn a_table_bigger_than_the_capacity_is_truncated() {
    let segments = (0..PROJECT_MAP_SLOTS as i64 + 4)
        .map(|index| segment(index * 100, index * 100 + 100, index * 1_000, 1))
        .collect::<Vec<_>>();
    let cell = cell(&segments);
    assert_eq!(cell.len(), PROJECT_MAP_SLOTS);
    assert!(cell
        .anchor(0, AnchorPolicy::Auto)
        .and_then(|a| a.project(PROJECT_MAP_SLOTS as i64 * 100 + 10))
        .is_none());
}

/// **开关的三种取值各自能被观测。** 现场要靠它一键对照"渲染是不是也跟着播放头跑"。
#[test]
fn the_policy_switches_the_anchor_source() {
    const RATE: i64 = 48_000;
    const START: i64 = 15 * RATE;
    let cell = cell(&[segment(0, 960_000, START, 1)]);
    let playhead = START + 5 * RATE;
    assert_eq!(
        cell.anchor(playhead, AnchorPolicy::Auto).unwrap().source,
        AnchorSource::Playhead
    );
    assert_eq!(
        cell.anchor(playhead, AnchorPolicy::Clip).unwrap().source,
        AnchorSource::Clip
    );
    assert_eq!(
        cell.anchor(playhead, AnchorPolicy::Clip)
            .unwrap()
            .project(0),
        Some(START)
    );
    // 宿主读数在片段之外时，强制播放头仍然按播放头建锚（那是这条开关的用途）。
    let outside = START - 100_000;
    let forced = cell.anchor(outside, AnchorPolicy::Playhead).unwrap();
    assert_eq!(forced.source, AnchorSource::Playhead);
    assert_eq!(forced.project(0), Some(outside));
}
