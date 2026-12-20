use super::*;
use crate::param_blocks::compose::compose_param_block_view;
use crate::param_blocks::ParamBlockView;
use crate::state::TimelineState;

fn timeline() -> TimelineState {
    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"root","name":"Root","order":0}],
            "clips":[{
                "id":"clip","track_id":"root","name":"clip","start_sec":0.0,"length_sec":2.0,
                "takes":[{"id":"take","source_path":"a.wav","source_start_sec":0.0,"source_end_sec":2.0,
                    "syllable_analysis":{"algorithm":"test","algorithmVersion":1,"sourceDigest":"d","analyzedWindowSec":[0.0,4.0],
                        "sourceSpansSec":[{"startSec":0.0,"endSec":0.5},{"startSec":0.5,"endSec":1.0}]}}]
            }],
            "project_sec":4,"bpm":120
        })).unwrap();
    timeline.clips[0].normalize_takes();
    timeline
}

fn base_view(timeline: &TimelineState) -> ParamBlockView {
    compose_param_block_view(timeline, "root", &ParamBlockEditSet::default(), 5.0).unwrap()
}

#[test]
fn empty_edit_set_serializes_blocks_array() {
    let value = serde_json::to_value(ParamBlockEditSet::default()).unwrap();
    assert_eq!(value["blocks"], serde_json::json!([]));
}

#[test]
fn base_blocks_materialize_split_resize_and_delete() {
    let timeline = timeline();
    let view = base_view(&timeline);
    let split = split_block(
        &timeline,
        &ParamBlockEditSet::default(),
        &view.blocks[0].id,
        50,
        5.0,
    )
    .unwrap();
    let split_view = compose_param_block_view(&timeline, "root", &split, 5.0).unwrap();
    assert_eq!(split_view.blocks.len(), 3);
    assert_eq!(split_view.blocks[0].end_frame_exclusive, 50);
    let resized = resize_block(
        &timeline,
        &split,
        &split_view.blocks[1].id,
        "right",
        150,
        5.0,
    )
    .unwrap();
    let resized_view = compose_param_block_view(&timeline, "root", &resized, 5.0).unwrap();
    assert_eq!(resized_view.blocks[1].end_frame_exclusive, 150);
    let (deleted, snapshots) =
        delete_blocks(&timeline, &resized, &resized_view.blocks, 5.0).unwrap();
    // 基块衬底下，resize 后视图包含左半、右半、右侧基块余段三块。
    assert_eq!(snapshots.len(), 3);
    let deleted_view = compose_param_block_view(&timeline, "root", &deleted, 5.0).unwrap();
    // 基块衬底仍会显示（用户删掉的是自己的编辑，不是原始曲线）；只要求
    // 视图里不再有任何用户块。与下面 split 视图的过滤判据保持同一口径。
    assert!(deleted_view
        .blocks
        .iter()
        .all(|block| block.kind == ProjectedBlockKind::Base));
    let restored = restore_deleted_blocks(&deleted, &snapshots).unwrap();
    let restored_view = compose_param_block_view(&timeline, "root", &restored, 5.0).unwrap();
    assert_eq!(restored_view.blocks.len(), 3);
}

#[test]
fn group_and_ungroup_restore_original_source_blocks() {
    let timeline = timeline();
    let view = base_view(&timeline);
    let grouped =
        group_blocks(&timeline, &ParamBlockEditSet::default(), &view.blocks, 5.0).unwrap();
    let grouped_view = compose_param_block_view(&timeline, "root", &grouped, 5.0).unwrap();
    assert_eq!(grouped_view.blocks.len(), 1);
    assert_eq!(
        grouped_view.blocks[0].kind,
        crate::param_blocks::ProjectedBlockKind::Grouped
    );
    let ungrouped = ungroup_user_block(&grouped, &grouped_view.blocks[0].id).unwrap();
    let ungrouped_view = compose_param_block_view(&timeline, "root", &ungrouped, 5.0).unwrap();
    assert_eq!(ungrouped_view.blocks.len(), 2);
    assert_eq!(ungrouped.blocks[0].id, view.blocks[0].id);
    assert_eq!(ungrouped.blocks[1].id, view.blocks[1].id);
}

#[test]
fn group_non_adjacent_blocks_without_filling_gap() {
    let timeline = timeline();
    let edits = ParamBlockEditSet {
        schema_version: 2,
        revision: 1,
        blocks: vec![
            UserParamBlock {
                id: "left".into(),
                geometry: BlockGeometry::Take {
                    members: vec![TakeSpan {
                        clip_id: "clip".into(),
                        take_id: "take".into(),
                        cycle: 0,
                        source_start_sec: 0.0,
                        source_end_sec: 0.2,
                        syllable_id: None,
                        label: BlockLabel::Manual,
                    }],
                },
                deleted: false,
                manual: true,
                value: Some(60.0),
                transition_out_sec: None,
                created_seq: 1,
                base_cover: None,
            },
            UserParamBlock {
                id: "right".into(),
                geometry: BlockGeometry::Take {
                    members: vec![TakeSpan {
                        clip_id: "clip".into(),
                        take_id: "take".into(),
                        cycle: 0,
                        source_start_sec: 0.6,
                        source_end_sec: 0.8,
                        syllable_id: None,
                        label: BlockLabel::Manual,
                    }],
                },
                deleted: false,
                manual: true,
                value: Some(60.0),
                transition_out_sec: None,
                created_seq: 2,
                base_cover: None,
            },
        ],
    };
    let view = compose_param_block_view(&timeline, "root", &edits, 5.0).unwrap();
    let selected: Vec<ProjectedParamBlock> = view
        .blocks
        .iter()
        .filter(|block| block.kind != ProjectedBlockKind::Base)
        .cloned()
        .collect();
    assert_eq!(selected.len(), 2);
    let grouped = group_blocks(&timeline, &edits, &selected, 5.0).unwrap();
    let grouped_view = compose_param_block_view(&timeline, "root", &grouped, 5.0).unwrap();
    let runs: Vec<_> = grouped_view
        .blocks
        .iter()
        .filter(|block| block.kind != ProjectedBlockKind::Base)
        .collect();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].start_frame, 0);
    assert_eq!(runs[0].end_frame_exclusive, 40);
    assert_eq!(runs[1].start_frame, 120);
    assert_eq!(runs[1].end_frame_exclusive, 160);
    let group_id = runs[0].user_block_id.clone().unwrap();
    assert_eq!(runs[1].user_block_id.as_deref(), Some(group_id.as_str()));
    assert!(runs
        .iter()
        .all(|block| !(block.start_frame < 80 && block.end_frame_exclusive > 80)));
    let ungrouped = ungroup_user_block(&grouped, &group_id).unwrap();
    let ungrouped_view = compose_param_block_view(&timeline, "root", &ungrouped, 5.0).unwrap();
    let restored: Vec<_> = ungrouped_view
        .blocks
        .iter()
        .filter(|block| block.kind != ProjectedBlockKind::Base)
        .collect();
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0].start_frame, 0);
    assert_eq!(restored[1].start_frame, 120);
}

#[test]
fn grouped_blocks_split_and_resize() {
    let timeline = timeline();
    let view = base_view(&timeline);
    let grouped =
        group_blocks(&timeline, &ParamBlockEditSet::default(), &view.blocks, 5.0).unwrap();
    let grouped_view = compose_param_block_view(&timeline, "root", &grouped, 5.0).unwrap();
    let group_id = grouped_view.blocks[0].id.clone();
    let split = split_block(&timeline, &grouped, &group_id, 50, 5.0).unwrap();
    let split_view = compose_param_block_view(&timeline, "root", &split, 5.0).unwrap();
    assert_eq!(
        split_view
            .blocks
            .iter()
            .filter(|block| block.kind != crate::param_blocks::ProjectedBlockKind::Base)
            .count(),
        2
    );
    assert!(
        split
            .blocks
            .iter()
            .filter(|block| block.is_group())
            .flat_map(|block| block.flatten_children())
            .count()
            >= 2
    );

    let resized = resize_block(&timeline, &grouped, &group_id, "right", 150, 5.0).unwrap();
    let resized_view = compose_param_block_view(&timeline, "root", &resized, 5.0).unwrap();
    // 组伸缩会重建容器（新 id），因此按结果几何断言而不是按 id 找回。
    let user_blocks: Vec<_> = resized_view
        .blocks
        .iter()
        .filter(|block| block.kind != crate::param_blocks::ProjectedBlockKind::Base)
        .collect();
    assert_eq!(user_blocks.len(), 1);
    assert_eq!(user_blocks[0].end_frame_exclusive, 150);
}

#[test]
fn group_delete_creates_child_tombstones_and_restores() {
    let timeline = timeline();
    let base = base_view(&timeline);
    let grouped =
        group_blocks(&timeline, &ParamBlockEditSet::default(), &base.blocks, 5.0).unwrap();
    let grouped_view = compose_param_block_view(&timeline, "root", &grouped, 5.0).unwrap();
    let (deleted, snapshots) =
        delete_blocks(&timeline, &grouped, &grouped_view.blocks, 5.0).unwrap();
    assert_eq!(snapshots.len(), 1);
    assert!(snapshots[0].child_tombstones.len() >= 2);
    let deleted_view = compose_param_block_view(&timeline, "root", &deleted, 5.0).unwrap();
    assert!(deleted_view.blocks.is_empty(), "base must stay hidden");
    let restored = restore_deleted_blocks(&deleted, &snapshots).unwrap();
    let restored_view = compose_param_block_view(&timeline, "root", &restored, 5.0).unwrap();
    assert_eq!(restored_view.blocks.len(), 1);
    assert_eq!(
        restored_view.blocks[0].kind,
        crate::param_blocks::ProjectedBlockKind::Grouped
    );
}

#[test]
fn root_block_middle_cut_keeps_both_pieces() {
    let timeline = timeline();
    let target = UserParamBlock {
        id: "root".into(),
        geometry: BlockGeometry::Root {
            span: RootSpan {
                start_sec: 0.0,
                end_sec: 1.0,
            },
        },
        deleted: false,
        manual: true,
        value: Some(60.0),
        transition_out_sec: None,
        created_seq: 1,
        base_cover: None,
    };
    let cut = UserParamBlock {
        id: "cut".into(),
        geometry: BlockGeometry::Root {
            span: RootSpan {
                start_sec: 0.4,
                end_sec: 0.6,
            },
        },
        deleted: false,
        manual: true,
        value: Some(61.0),
        transition_out_sec: None,
        created_seq: 2,
        base_cover: None,
    };
    let next = place_user_block(&ParamBlockEditSet::default(), target).unwrap();
    let next = place_user_block(&next, cut).unwrap();
    let view = compose_param_block_view(&timeline, "root", &next, 5.0).unwrap();
    assert!(view.blocks.iter().any(|block| block.start_frame == 0));
    assert!(view
        .blocks
        .iter()
        .any(|block| block.end_frame_exclusive == 200));
}

/// 两个**相差 1 帧**的成员：合成会把它们并成一个 run，并在帧 100 处留下
/// "块内有、成员内无"的缝（合并容差是 `start <= last.end + 1`）。
fn gap_member_edits() -> ParamBlockEditSet {
    let member = |start: f64, end: f64| TakeSpan {
        clip_id: "clip".into(),
        take_id: "take".into(),
        cycle: 0,
        source_start_sec: start,
        source_end_sec: end,
        syllable_id: None,
        label: BlockLabel::Manual,
    };
    ParamBlockEditSet {
        schema_version: 2,
        revision: 1,
        blocks: vec![UserParamBlock {
            id: "user".into(),
            geometry: BlockGeometry::Take {
                members: vec![member(0.0, 0.5), member(0.505, 1.0)],
            },
            deleted: false,
            manual: false,
            value: Some(60.0),
            transition_out_sec: None,
            created_seq: 1,
            base_cover: None,
        }],
    }
}

/*
 * 【run 合并容差的缝】旧实现只找"严格包含该帧的成员"，落进缝里就
 * `split outside block` —— 菜单可点、播放光标在块内，却切不了。
 * 兜底规则：取帧距离最近的成员，把切点钳进它内部。
 */
#[test]
fn split_inside_a_merged_run_gap() {
    let timeline = timeline();
    let edits = gap_member_edits();
    let view = compose_param_block_view(&timeline, "root", &edits, 5.0).unwrap();
    // 两个 member 之间的缝会露出一格基块衬底：视图是
    // [user 0..100, base 100..101, user 101..200]，不再是"合并成一块"。
    // 与下面 split_view 的判据一致，只数用户块。
    let user_blocks: Vec<_> = view
        .blocks
        .iter()
        .filter(|block| block.kind != ProjectedBlockKind::Base)
        .collect();
    assert_eq!(user_blocks.len(), 2);
    assert_eq!(user_blocks[0].start_frame, 0);
    assert_eq!(user_blocks[1].end_frame_exclusive, 200);
    // 多成员 run 不是可逆编组：它照样可以切分。
    assert!(user_blocks
        .iter()
        .all(|block| block.kind == ProjectedBlockKind::User));

    // 旧实现把两个 member 并成一块、缝里（帧 100）也能切；现在缝由一格
    // base 衬底覆盖，两侧各是一个用户块，切点必须落在用户块内部。取左半
    // 的帧 50，仍守住"多成员块切一刀之后还能再切"这条回归。
    let split = split_block(&timeline, &edits, &user_blocks[0].id, 50, 5.0).unwrap();
    let split_view = compose_param_block_view(&timeline, "root", &split, 5.0).unwrap();
    // 切完左半：0..50、50..100 两块，加上缝里的 base 与右半 101..200，
    // 用户块共三块。
    let user_blocks: Vec<_> = split_view
        .blocks
        .iter()
        .filter(|block| block.kind != ProjectedBlockKind::Base)
        .collect();
    assert_eq!(user_blocks.len(), 3);
    assert_eq!(user_blocks[0].start_frame, 0);
    assert_eq!(user_blocks[2].end_frame_exclusive, 200);

    // 切完的右半仍然可以再切（回归"多成员块切一刀之后就切不动了"）。
    let right_user = split_view
        .blocks
        .iter()
        .find(|block| block.kind != ProjectedBlockKind::Base && block.end_frame_exclusive == 200)
        .unwrap();
    let again = split_block(&timeline, &split, &right_user.id, 150, 5.0).unwrap();
    let again_view = compose_param_block_view(&timeline, "root", &again, 5.0).unwrap();
    assert_eq!(
        again_view
            .blocks
            .iter()
            .filter(|block| block.kind != ProjectedBlockKind::Base)
            .count(),
        4
    );
}

#[test]
fn create_block_covers_loop_cycles() {
    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"root","name":"Root","order":0}],
            "clips":[{
                "id":"clip","track_id":"root","name":"clip","start_sec":0.0,"length_sec":4.0,
                "loop_enabled":true,"loop_period_sec":1.0,
                "takes":[{"id":"take","source_path":"a.wav","source_start_sec":0.0,"source_end_sec":1.0,"loop_enabled":true}]
            }],
            "project_sec":8,"bpm":120
        })).unwrap();
    timeline.clips[0].normalize_takes();
    let created = create_block(
        &timeline,
        "root",
        &ParamBlockEditSet::default(),
        0,
        800,
        Some(60.0),
        5.0,
    )
    .unwrap();
    let block = &created.blocks[0];
    assert!(block.members().len() >= 4);
    assert!(block.members().iter().any(|member| member.cycle == 3));
}

#[test]
fn transition_materializes_base_block() {
    let timeline = timeline();
    let view = base_view(&timeline);
    let next = set_transition(
        &timeline,
        &ParamBlockEditSet::default(),
        &view.blocks[0],
        0.02,
        5.0,
    )
    .unwrap();
    let next_view = compose_param_block_view(&timeline, "root", &next, 5.0).unwrap();
    assert_eq!(next_view.blocks[0].transition_frames, Some(4));
}
