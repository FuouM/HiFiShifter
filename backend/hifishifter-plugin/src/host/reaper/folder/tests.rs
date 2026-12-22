use super::*;

fn guid(seed: u8) -> String {
    format!("{{{seed:08X}-3333-3333-3333-333333333333}}")
}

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

#[test]
fn flat_project_has_no_parents() {
    let tree =
        build_folder_tree([row(1, 1, 0.), row(2, 2, 0.), row(3, 3, 0.)].into_iter()).unwrap();
    for seed in [1, 2, 3] {
        assert_eq!(parent_name(&tree, seed), None, "seed={seed}");
    }
    assert!(tree.descendant_nodes(&guid(1)).is_empty());
}

/// Most common shape: parent `1`, children after it, the last child `-1` closes the folder.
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
    // The track after the close is back at root level: the key "group boundary" assertion.
    assert_eq!(parent_name(&tree, 5), None);
}

/// Nested folders are repeated `1` / `-1`; the depth stack must restore the real hierarchy.
#[test]
fn nested_folders_nest() {
    let tree = build_folder_tree(
        [row(1, 1, 1.), row(2, 2, 1.), row(3, 3, -1.), row(4, 4, -1.)].into_iter(),
    )
    .unwrap();
    assert_eq!(parent_name(&tree, 1), None);
    assert_eq!(parent_name(&tree, 2), Some(guid(1)));
    // An inner child's parent is the inner folder, not the outer one; flattening breaks roots.
    assert_eq!(parent_name(&tree, 3), Some(guid(2)));
    assert_eq!(parent_name(&tree, 4), Some(guid(1)));
}

/// One track can close several levels (last inner track whose parent is also last of the outer).
#[test]
fn one_track_can_close_several_levels() {
    let tree =
        build_folder_tree([row(1, 1, 1.), row(2, 2, 1.), row(3, 3, -2.)].into_iter()).unwrap();
    assert_eq!(parent_name(&tree, 2), Some(guid(1)));
    assert_eq!(parent_name(&tree, 3), Some(guid(2)));
    assert!(tree.descendant_nodes(&guid(1)).len() == 2);
}

/// An empty folder (no items) still owns its closing track: the group invisible unless expanded.
#[test]
fn empty_folder_still_owns_its_closing_track() {
    let tree =
        build_folder_tree([row(1, 1, 1.), row(2, 2, -1.), row(3, 3, 0.)].into_iter()).unwrap();
    assert_eq!(parent_name(&tree, 2), Some(guid(1)));
    assert_eq!(parent_name(&tree, 3), None);
    assert_eq!(tree.descendant_nodes(&guid(1)).len(), 1);
}

/// Descendants come back in host track order; presentation depends on it, not stack visit order.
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

/// Closing more levels than are open is malformed: reject, do not clamp to 0.
#[test]
fn closing_more_levels_than_open_is_rejected() {
    let error = build_folder_tree([row(1, 1, -1.)].into_iter()).unwrap_err();
    assert!(error.contains("malformed"), "{error}");
}

/// Positive values above 1 are unverified on a real host: reject rather than guess a wrong tree.
#[test]
fn positive_depth_above_one_is_rejected() {
    let error = build_folder_tree([row(1, 1, 2.)].into_iter()).unwrap_err();
    assert!(error.contains("unsupported host folder depth 2"), "{error}");
}

/// Non-integer / non-finite depths are rejected too (corrupt host data must not pass by casting).
#[test]
fn fractional_and_non_finite_depths_are_rejected() {
    assert!(build_folder_tree([row(1, 1, 1.5)].into_iter()).is_err());
    assert!(build_folder_tree([row(1, 1, f64::NAN)].into_iter()).is_err());
    assert!(build_folder_tree([row(1, 1, f64::INFINITY)].into_iter()).is_err());
}

#[test]
fn malformed_guid_is_rejected() {
    let mut broken = row(1, 1, 0.);
    broken.guid = "not-a-guid".into();
    assert!(build_folder_tree([broken].into_iter()).is_err());
}

/// Single-track read and tree building share one normalization: no path may disagree.
#[test]
fn single_track_depth_normalization_matches_the_tree_builder() {
    assert_eq!(normalize_folder_depth(0.).unwrap(), 0);
    assert_eq!(normalize_folder_depth(1.).unwrap(), 1);
    assert_eq!(normalize_folder_depth(-3.).unwrap(), -3);
    assert!(normalize_folder_depth(2.).is_err());
    assert!(normalize_folder_depth(1.5).is_err());
    assert!(normalize_folder_depth(f64::NAN).is_err());
}
