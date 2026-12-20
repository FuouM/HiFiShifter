use super::*;

/// 38 字符、形状与真实 REAPER GUID 一致。
fn guid(seed: u8) -> String {
    format!("{{{seed:08X}-3333-3333-3333-333333333333}}")
}

/// 一条轨道行；`depth` 是宿主 `I_FOLDERDEPTH` 原值。
fn row(seed: u8, order: i32, depth: f64) -> RawTrackRow {
    RawTrackRow {
        guid: guid(seed),
        name: format!("track-{seed}"),
        order: order as f64,
        folder_depth: depth,
        track: seed as usize,
    }
}

fn parent_name(tree: &HostFolderTree, seed: u8) -> Option<String> {
    tree.parent_of(&guid(seed)).flatten()
}

/// 平铺工程：没有 folder，谁都不该凭空有父级。
#[test]
fn flat_project_has_no_parents() {
    let tree =
        build_folder_tree([row(1, 1, 0.), row(2, 2, 0.), row(3, 3, 0.)].into_iter()).unwrap();
    for seed in [1, 2, 3] {
        assert_eq!(parent_name(&tree, seed), None, "seed={seed}");
    }
    assert!(tree.descendant_nodes(&guid(1)).is_empty());
}

/// 最常见的形状：父轨 `1`，其后轨道是子轨，最后一条子轨 `-1` 收口。
#[test]
fn folder_children_point_at_the_folder_track() {
    let tree = build_folder_tree(
        [
            row(1, 1, 1.),
            row(2, 2, 0.),
            row(3, 3, 0.),
            row(4, 4, -1.),
            row(5, 5, 0.),
        ]
        .into_iter(),
    )
    .unwrap();
    assert_eq!(parent_name(&tree, 1), None);
    assert_eq!(parent_name(&tree, 2), Some(guid(1)));
    assert_eq!(parent_name(&tree, 3), Some(guid(1)));
    assert_eq!(parent_name(&tree, 4), Some(guid(1)));
    // 收口之后的轨道回到根级 —— 这是"组边界"的关键断言。
    assert_eq!(parent_name(&tree, 5), None);
}

/// 嵌套 folder 由重复的 `1` / `-1` 表达，深度栈必须还原真实层级。
#[test]
fn nested_folders_nest() {
    let tree = build_folder_tree(
        [row(1, 1, 1.), row(2, 2, 1.), row(3, 3, -1.), row(4, 4, -1.)].into_iter(),
    )
    .unwrap();
    assert_eq!(parent_name(&tree, 1), None);
    assert_eq!(parent_name(&tree, 2), Some(guid(1)));
    // 内层子轨的父是内层 folder，不是外层 —— 压平会毁掉参数根。
    assert_eq!(parent_name(&tree, 3), Some(guid(2)));
    assert_eq!(parent_name(&tree, 4), Some(guid(1)));
}

/// 一条轨道可以同时收口多层（内层最后一条，且其父也是外层的最后一条）。
#[test]
fn one_track_can_close_several_levels() {
    let tree =
        build_folder_tree([row(1, 1, 1.), row(2, 2, 1.), row(3, 3, -2.)].into_iter()).unwrap();
    assert_eq!(parent_name(&tree, 2), Some(guid(1)));
    assert_eq!(parent_name(&tree, 3), Some(guid(2)));
    assert!(tree.descendant_nodes(&guid(1)).len() == 2);
}

/// 空 folder（自身没有 item）仍然拥有它的收口轨：这正是不展开就"看不见"的那一组。
#[test]
fn empty_folder_still_owns_its_closing_track() {
    let tree =
        build_folder_tree([row(1, 1, 1.), row(2, 2, -1.), row(3, 3, 0.)].into_iter()).unwrap();
    assert_eq!(parent_name(&tree, 2), Some(guid(1)));
    assert_eq!(parent_name(&tree, 3), None);
    assert_eq!(tree.descendant_nodes(&guid(1)).len(), 1);
}

/// 后代按**宿主轨道顺序**返回：呈现顺序依赖它，不能是栈的访问序。
#[test]
fn descendants_follow_host_track_order() {
    let tree = build_folder_tree(
        [row(1, 1, 1.), row(9, 2, 1.), row(3, 3, -1.), row(4, 4, -1.)].into_iter(),
    )
    .unwrap();
    let descendants = tree
        .descendant_nodes(&guid(1))
        .into_iter()
        .map(|node| node.guid)
        .collect::<Vec<_>>();
    assert_eq!(descendants, vec![guid(9), guid(3), guid(4)]);
}

/// 收口深度超过已开层数 = 畸形结构：明确拒绝，不静默夹到 0。
#[test]
fn closing_more_levels_than_open_is_rejected() {
    let error = build_folder_tree([row(1, 1, -1.)].into_iter()).unwrap_err();
    assert!(error.contains("malformed"), "{error}");
}

/// 正数大于 1 的含义未经真实宿主核对：拒绝而不是猜出一棵错误的树。
#[test]
fn positive_depth_above_one_is_rejected() {
    let error = build_folder_tree([row(1, 1, 2.)].into_iter()).unwrap_err();
    assert!(error.contains("unsupported host folder depth 2"), "{error}");
}

/// 非整数 / 非有限深度同样拒绝（宿主数据损坏时不能靠隐式转换蒙混过关）。
#[test]
fn fractional_and_non_finite_depths_are_rejected() {
    assert!(build_folder_tree([row(1, 1, 1.5)].into_iter()).is_err());
    assert!(build_folder_tree([row(1, 1, f64::NAN)].into_iter()).is_err());
    assert!(build_folder_tree([row(1, 1, f64::INFINITY)].into_iter()).is_err());
}

/// GUID 形状不对（宿主文本损坏）时不产出半个树。
#[test]
fn malformed_guid_is_rejected() {
    let mut broken = row(1, 1, 0.);
    broken.guid = "not-a-guid".into();
    assert!(build_folder_tree([broken].into_iter()).is_err());
}

/// 单轨读取与建树走**同一个**归一化：同一宿主值不允许在两条路径上得出不同结论。
#[test]
fn single_track_depth_normalization_matches_the_tree_builder() {
    assert_eq!(normalize_folder_depth(0.).unwrap(), 0);
    assert_eq!(normalize_folder_depth(1.).unwrap(), 1);
    assert_eq!(normalize_folder_depth(-3.).unwrap(), -3);
    assert!(normalize_folder_depth(2.).is_err());
    assert!(normalize_folder_depth(1.5).is_err());
    assert!(normalize_folder_depth(f64::NAN).is_err());
}
