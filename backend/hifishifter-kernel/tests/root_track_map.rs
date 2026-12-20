//! Equivalence check of `TimelineState::root_track_map` against `resolve_root_track_id`.
//!
//! Design notes: docs/backend/hifishifter-kernel/tests/root_track_map.md

use hifishifter_kernel::state::{TimelineState, Track};

/// Builds a track-only timeline from `(id, parent_id)` edges.
fn timeline_with_track_edges(edges: &[(&str, Option<&str>)]) -> TimelineState {
    let mut tl = TimelineState::default();
    let template: Track = tl
        .tracks
        .first()
        .cloned()
        .expect("default TimelineState carries a root track to clone as a template");
    tl.tracks.clear();
    for (id, parent) in edges {
        let mut track = template.clone();
        track.id = (*id).to_string();
        track.parent_id = parent.map(|p| p.to_string());
        tl.tracks.push(track);
    }
    tl
}

/// Consumer-side equivalent: fall back to the id itself when missing (what `resolve_root_track_id`
/// returns for unknown ids).
fn lookup(tl: &TimelineState, id: &str) -> Option<String> {
    let roots = tl.root_track_map();
    Some(roots.get(id).copied().unwrap_or(id).to_string())
}

/// All acyclic tree shapes must agree case by case.
#[test]
fn root_track_map_matches_resolve_root_track_id() {
    let cases: &[&[(&str, Option<&str>)]] = &[
        // single root
        &[("a", None)],
        // two roots
        &[("a", None), ("b", None)],
        // three-level chain
        &[("a", None), ("b", Some("a")), ("c", Some("b"))],
        // two trees + interleaved order
        &[
            ("a", None),
            ("b", None),
            ("c", Some("b")),
            ("d", Some("c")),
            ("e", Some("a")),
        ],
        // missing parent: the chain ends here (returns itself)
        &[("a", None), ("b", Some("missing"))],
        // empty parent_id: treated as a root
        &[("a", None), ("b", Some(""))],
        // child appears before parent (forward reference)
        &[("child", Some("parent")), ("parent", None)],
        // deep chain
        &[
            ("t0", None),
            ("t1", Some("t0")),
            ("t2", Some("t1")),
            ("t3", Some("t2")),
            ("t4", Some("t3")),
        ],
        // deep chain declared in reverse: the leaf is met first while building
        &[
            ("t4", Some("t3")),
            ("t3", Some("t2")),
            ("t2", Some("t1")),
            ("t1", Some("t0")),
            ("t0", None),
        ],
    ];

    for edges in cases {
        let tl = timeline_with_track_edges(edges);
        let roots = tl.root_track_map();
        for (id, _) in edges.iter() {
            assert_eq!(
                Some(roots.get(id).copied().unwrap_or(id).to_string()),
                tl.resolve_root_track_id(id),
                "mismatch for id={id} edges={edges:?}"
            );
        }
    }
}

/// Contract for unknown and empty ids: the map misses, while `resolve_root_track_id` returns itself
/// and `None` respectively; consumers must complete it with `unwrap_or(id)`.
#[test]
fn unknown_and_empty_ids_keep_the_original_contract() {
    let tl = timeline_with_track_edges(&[("a", None), ("b", Some("a"))]);
    let roots = tl.root_track_map();

    assert_eq!(tl.resolve_root_track_id("unknown"), Some("unknown".into()));
    assert_eq!(roots.get("unknown").copied(), None);
    assert_eq!(lookup(&tl, "unknown"), Some("unknown".into()));

    assert_eq!(tl.resolve_root_track_id(""), None);
    assert_eq!(roots.get("").copied(), None);
}

/// Cycles must terminate and land on a member of the tree. Not compared with
/// `resolve_root_track_id`, whose landing point on a cycle depends on the parity of its
/// `safety > 2048` stop and has no semantics to rely on.
#[test]
fn cycles_terminate_and_land_inside_the_tree() {
    let cases: &[&[(&str, Option<&str>)]] = &[
        &[("a", Some("a"))],
        &[("a", Some("b")), ("b", Some("a"))],
        &[("a", None), ("b", Some("c")), ("c", Some("b"))],
    ];

    for edges in cases {
        let tl = timeline_with_track_edges(edges);
        let roots = tl.root_track_map();
        for (id, _) in edges.iter() {
            let root = roots.get(id).copied().expect("cycle member must be mapped");
            assert!(
                edges.iter().any(|(member, _)| member == &root),
                "root {root} must be a member of the tree for id={id}"
            );
        }
    }
}
