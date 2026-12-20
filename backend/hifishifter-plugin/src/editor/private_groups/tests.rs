use super::*;
/// 新会话ID变化仍沿GUID恢复；宿主原有父级不能混进私有分组，新轨始终根级。
#[test]
fn goal_feedback_private_group_guid_restore_and_delta_expansion() {
    let mut flat:TimelineState=serde_json::from_value(serde_json::json!({"tracks":[
            {"id":"a","name":"A","order":0},{"id":"b","name":"B","order":1},{"id":"new","name":"new","order":2,"parent_id":"a"}],"clips":[],"bpm":120,"project_sec":1})).unwrap();
    let a = "{11111111-1111-1111-1111-111111111111}".to_owned();
    let b = "{22222222-2222-2222-2222-222222222222}".to_owned();
    let aliases = BTreeMap::from([(a.clone(), "a".into()), (b.clone(), "b".into())]);
    let groups = TrackGroups {
        nodes: BTreeMap::from([
            (
                a.clone(),
                GroupNode {
                    parent: None,
                    order: 0,
                    compose: None,
                    algo: None,
                },
            ),
            (
                b.clone(),
                GroupNode {
                    parent: Some(a.clone()),
                    order: 1,
                    compose: None,
                    algo: None,
                },
            ),
        ]),
    };
    groups.validate().unwrap();
    for (id, values) in [("a", vec![10., 11.]), ("b", vec![20., 25.])] {
        let mut params = TrackParamsState {
            frame_period_ms: 5.,
            ..Default::default()
        };
        params.extra_curves.insert("hifigan_tension".into(), values);
        flat.params_by_root_track.insert(id.into(), params);
    }
    let mut grouped = flat.clone();
    groups.apply(&mut grouped, &aliases, &BTreeSet::new());
    assert_eq!(grouped.tracks[1].parent_id.as_deref(), Some("a"));
    assert!(grouped.tracks[2].parent_id.is_none());
    let mut edited = grouped.clone();
    edited
        .params_by_root_track
        .get_mut("a")
        .unwrap()
        .extra_curves
        .insert("hifigan_tension".into(), vec![65., 11.]);
    expand_parameter_changes(&edited, &grouped, &mut flat).unwrap();
    assert_eq!(
        flat.params_by_root_track["b"].extra_curves["hifigan_tension"],
        vec![65., 25.]
    );
    let decoded: TrackGroups =
        serde_json::from_slice(&serde_json::to_vec(&groups).unwrap()).unwrap();
    let mut cold = grouped.clone();
    cold.tracks[0].id = "cold-a".into();
    cold.tracks[1].id = "cold-b".into();
    decoded.apply(
        &mut cold,
        &BTreeMap::from([(a, "cold-a".into()), (b, "cold-b".into())]),
        &BTreeSet::new(),
    );
    assert_eq!(cold.tracks[1].parent_id.as_deref(), Some("cold-a"));
    let mut cycle = decoded;
    cycle.nodes.values_mut().next().unwrap().parent =
        Some("{22222222-2222-2222-2222-222222222222}".into());
    assert!(cycle.validate().is_err());
}

fn host_folder_fixture() -> (TimelineState, BTreeMap<String, String>, TrackGroups) {
    let a = "{11111111-1111-1111-1111-111111111111}".to_owned();
    let b = "{22222222-2222-2222-2222-222222222222}".to_owned();
    let c = "{33333333-3333-3333-3333-333333333333}".to_owned();
    let timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks": [
            {"id":"a","name":"A","order":0},
            {"id":"host-root","name":"HOST","order":1},
            {"id":"b","name":"B","order":2,"parent_id":"host-root"},
            {"id":"c","name":"C","order":3}
        ],
        "clips": [], "bpm": 120, "project_sec": 1
    }))
    .unwrap();
    let aliases = BTreeMap::from([
        (a.clone(), "a".into()),
        (b.clone(), "b".into()),
        (c.clone(), "c".into()),
    ]);
    // 私有分组同时声明 b 与 c 的父级都是 a —— 其中 b 与宿主 folder 冲突。
    let groups = TrackGroups {
        nodes: BTreeMap::from([
            (
                b.clone(),
                GroupNode {
                    parent: Some(a.clone()),
                    order: 0,
                    compose: None,
                    algo: None,
                },
            ),
            (
                c.clone(),
                GroupNode {
                    parent: Some(a.clone()),
                    order: 7,
                    compose: None,
                    algo: None,
                },
            ),
        ]),
    };
    (timeline, aliases, groups)
}

/// 宿主 folder 的父子边是权威：私有分组声明了不同的父级也不得改写。
#[test]
fn host_folder_edge_wins_over_the_private_group_edge() {
    let (mut timeline, aliases, groups) = host_folder_fixture();
    let host_folder_children = BTreeSet::from(["b".to_string()]);
    groups.apply(&mut timeline, &aliases, &host_folder_children);
    let b = timeline.tracks.iter().find(|t| t.id == "b").unwrap();
    assert_eq!(
        b.parent_id.as_deref(),
        Some("host-root"),
        "宿主 folder 边不得被私有分组改写"
    );
    // 顺序同理：宿主已覆盖的轨道由宿主决定（folder 内的实际次序）。
    assert_eq!(b.order, 2);
}

/// 宿主没有给出 folder 父级的轨道，私有分组照常生效 —— 这是"REAPER 里不是父子、
/// 但用户希望在插件里按一组处理"的场景。
#[test]
fn private_group_fills_tracks_the_host_left_alone() {
    let (mut timeline, aliases, groups) = host_folder_fixture();
    let host_folder_children = BTreeSet::from(["b".to_string()]);
    groups.apply(&mut timeline, &aliases, &host_folder_children);
    let c = timeline.tracks.iter().find(|t| t.id == "c").unwrap();
    assert_eq!(c.parent_id.as_deref(), Some("a"));
    assert_eq!(c.order, 7, "私有分组的顺序对未被宿主覆盖的轨道仍然生效");
}

/// 宿主呈现过某条轨道、但**没有**给出 folder 父级时，私有分组必须照常生效。
///
/// 这是回归防线：曾经把"宿主清单呈现过的轨道"整体当成权威，于是 folder 之外的
/// 普通轨也被剥夺了私有分组 —— 冷恢复后用户的参数组会凭空消失。
#[test]
fn tracks_outside_any_host_folder_can_still_be_grouped_privately() {
    let (mut timeline, aliases, groups) = host_folder_fixture();
    groups.apply(&mut timeline, &aliases, &BTreeSet::new());
    for id in ["b", "c"] {
        let track = timeline.tracks.iter().find(|t| t.id == id).unwrap();
        assert_eq!(track.parent_id.as_deref(), Some("a"), "track {id}");
    }
}
