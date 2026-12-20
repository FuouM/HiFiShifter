use super::*;

/// 测试用的"改一份存档再读回"：走容器编码，而不是手搓 JSON。
///
/// 【为什么不能 `serde_json::to_vec`】v5 的载荷是 `HFS5` 容器；直接写 JSON 会
/// 被当成 v4 旧档（version 4 才按裸 JSON 读），而这些夹具的版本号是 5。
fn repack(value: &serde_json::Value) -> Vec<u8> {
    crate::state_codec::encode(value).unwrap()
}
fn host() -> TimelineState {
    serde_json::from_value(serde_json::json!({"tracks":[{"id":"track","name":"host","order":0}],"clips":[],"bpm":120,"project_sec":1})).unwrap()
}
/// 一条**真实的**用户曲线。
///
/// 【为什么不能插一个空根】`archive_payload` 会先走 `absorb_display_only_curves`
/// → `ParamAuthority::sanitize`，而它最后一步就是 `roots.retain(!is_empty)`。
/// 空根根本到不了载荷里，用它当夹具会把"加了一根"伪装成"什么都没变"。
fn curve_authority(roots: &[&str]) -> ParamAuthority {
    let mut authority = ParamAuthority::default();
    authority.frame_period_ms = 10.0;
    for root in roots {
        authority
            .write_range(root, "pitch", 0, &[2.0, 3.0], &[true, true], 0.0)
            .expect("write");
    }
    authority
}
#[test]
fn edits_preserve_host_geometry_and_reject_stale_writer() {
    let mut client = host();
    client.tracks[0].volume = 0.5;
    client.project_sec = 400.;
    let state = EditState::default().merge(&host(), &client, 0).unwrap();
    let mut rendered = host();
    state.apply(&mut rendered);
    assert_eq!(rendered.tracks[0].volume, 0.5);
    assert_eq!(rendered.project_sec, 1.);
    assert!(state.merge(&host(), &client, 0).is_err());
}

/// **不变量：用户数据摘要不随 `revision` 变化。**
///
/// 【为什么这是回归测试】摘要此前取的是 `encode()` 的字节，而 `revision` 在字节里，
/// 并且我们**每合入一次就把它 +1**。于是"这份载荷与在线状态是同一份用户数据吗"
/// 恒为假：宿主按一次 Ctrl+Z 把同一份组件状态交给现场 52 个实例，每个实例都判定
/// "这和我现在的不一样"，各跑一次全量合入（克隆整份 `EditState`、枚举宿主 item、
/// 重合成全部根轨）—— 用户看到的是"宿主卡住好久"。
///
/// 【为什么编码字节必须仍然随 revision 变】它是持久化格式的一部分：旧存档靠它判
/// 新旧，`merge` 靠它做乐观并发校验。归零只发生在"这是不是同一份用户数据"这个
/// 问题上，不能顺手把格式改掉。
#[test]
fn the_digest_ignores_the_revision() {
    let mut state = EditState::default();
    state.authority = curve_authority(&["root"]);
    let digest = state.user_data_digest().expect("digest");
    state.revision += 1;
    assert_eq!(
        state.user_data_digest(),
        Some(digest),
        "revision 是乐观并发的水位，不是用户数据"
    );
    let encoded_at_one = state.encode().expect("encode");
    state.revision += 1;
    assert_ne!(
        state.encode().expect("encode"),
        encoded_at_one,
        "存档字节必须仍然体现 revision，否则旧档判不了新旧"
    );
    assert_eq!(
        state.user_data_digest(),
        Some(digest),
        "revision 走多远都不该改变摘要"
    );
    // 真正的用户数据一动，摘要必须跟着变 —— 否则去重会吞掉一次真实的撤销。
    state
        .authority
        .write_range("other", "pitch", 0, &[1.0], &[true], 0.0)
        .expect("write");
    assert_ne!(
        state.user_data_digest(),
        Some(digest),
        "根集合变了就不再是同一份用户数据"
    );
}

/// **不变量：插件自有逐片段属性必须在共同投影入口重新播种。**
///
/// 【为什么这是回归测试】`session.timeline` 每次 `ensure_loaded` 都被整体替换；
/// 不落在"有权威来源 + 在共同投影入口重新播种"的地方，颜色会在下一次重建后消失、
/// 共振峰变形会失效（它还是渲染输入）。键是 `ara-item-{guid}`，与投影里的 clip id
/// 同口径，冷重建后仍能对上。
#[test]
fn clip_local_properties_are_reseeded_by_apply() {
    let mut edits = EditState::default();
    edits.clip_local.insert(
        "ara-item-{11111111-1111-1111-1111-111111111111}".into(),
        ClipLocalState {
            color: Some("#abcdef".into()),
            formant_morph: Some(hifishifter_kernel::state::ClipFormantMorph {
                enabled: true,
                ..Default::default()
            }),
        },
    );
    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks":[{"id":"track","name":"host","order":0}],
        "clips":[{"id":"ara-item-{11111111-1111-1111-1111-111111111111}",
                  "track_id":"track","name":"c","start_sec":0,"length_sec":1,
                  "takes":[{"id":"t","source_start_sec":0,"source_end_sec":1}]}],
        "bpm":120,"project_sec":1
    }))
    .unwrap();
    let before = timeline.clips[0].color.clone();
    assert_ne!(before, "#abcdef", "前提：宿主时间线没有这条颜色");
    edits.apply(&mut timeline);
    assert_eq!(timeline.clips[0].color, "#abcdef");
    assert!(
        timeline.clips[0].formant_morph.is_some(),
        "共振峰变形是渲染输入，必须随投影播种"
    );
}

fn syllable_analysis() -> hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis {
    hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis {
        algorithm: hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM.into(),
        algorithm_version: hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM_VERSION,
        source_digest: "digest".into(),
        source_spans_sec: vec![
            hifishifter_kernel::pitch_analysis::SyllableSpan {
                start_sec: 0.1,
                end_sec: 0.3,
                midi_note: None,
                event_id: None,
            },
            hifishifter_kernel::pitch_analysis::SyllableSpan {
                start_sec: 0.3,
                end_sec: 0.6,
                midi_note: None,
                event_id: None,
            },
        ],
        analyzed_window_sec: [0.0, 0.0],
    }
}

/// 音节缓存跨 `encode` / `restore` 往返，且在共同投影入口重新播种到 Take。
#[test]
fn take_syllable_analysis_survives_plugin_state_round_trip() {
    let mut edits = EditState::default();
    edits.take_syllables.insert(
        TakeSyllableKey {
            clip_id: "clip-a".into(),
            take_id: "take-a".into(),
        },
        syllable_analysis(),
    );
    // 冷恢复路径只有在 `needs_rebind == false` 且无 unbound 时才应套用；
    // 这里直接验证纯存档往返 + 播种，不伪造宿主身份。
    let keys = TakeSyllableKey {
        clip_id: "clip-a".into(),
        take_id: "take-a".into(),
    };
    assert_eq!(edits.take_syllables.get(&keys), Some(&syllable_analysis()));
    let bytes = edits.encode().expect("encode");
    let value = crate::state_codec::decode(&bytes).unwrap();
    assert_eq!(value["version"], EditState::STATE_VERSION);
    let mut restored = EditState::default();
    restored.restore(&bytes).expect("restore");
    assert_eq!(restored.take_syllables.len(), 1);

    let mut timeline = host();
    timeline.clips = vec![serde_json::from_value(serde_json::json!({
        "id":"clip-a","track_id":"track","name":"clip","start_sec":0,"length_sec":1,
        "takes":[{"id":"take-a","source_start_sec":0,"source_end_sec":1}],
        "active_take_id":"take-a"
    }))
    .unwrap()];
    timeline.normalize_clip_takes();
    restored.needs_rebind = false;
    restored.unbound.clear();
    restored.apply(&mut timeline);
    assert_eq!(
        timeline.clips[0].active_take().syllable_analysis,
        Some(syllable_analysis())
    );
}

/// 保存前收索引必须把 live 时间线上的分析带进 EditState 的权威表。
#[test]
fn capture_collects_live_take_syllables() {
    let mut edits = EditState::default();
    let mut timeline = host();
    timeline.clips = vec![serde_json::from_value(serde_json::json!({
        "id":"clip-a","track_id":"track","name":"clip","start_sec":0,"length_sec":1,
        "takes":[{"id":"take-a","source_start_sec":0,"source_end_sec":1,
                  "syllable_analysis": syllable_analysis()}],
        "active_take_id":"take-a"
    }))
    .unwrap()];
    edits.capture_take_syllables(&timeline);
    assert!(edits.take_syllables.contains_key(&TakeSyllableKey {
        clip_id: "clip-a".into(),
        take_id: "take-a".into(),
    }));
}

/// 空区间与非法区间都不得进存档表：分析提交闸把"没检出区间"定义为
/// "保留现有缓存"，空区间不是可缓存的结果；非法单区间更会卡死恢复路径
/// （validate 整份拒绝）。此前 `windows(2).all` 对空表与单元素表空转成真，
/// 两类都被当成合法收进来。
#[test]
fn capture_refuses_empty_and_invalid_span_analyses() {
    let mut edits = EditState::default();
    let mut empty = syllable_analysis();
    empty.source_spans_sec.clear();
    let mut reversed = syllable_analysis();
    reversed.source_spans_sec.clear();
    reversed
        .source_spans_sec
        .push(hifishifter_kernel::pitch_analysis::SyllableSpan {
            start_sec: 0.3,
            end_sec: 0.1,
            midi_note: None,
            event_id: None,
        });
    let mut timeline = host();
    timeline.clips = vec![serde_json::from_value(serde_json::json!({
        "id":"clip-a","track_id":"track","name":"clip","start_sec":0,"length_sec":1,
        "takes":[
            {"id":"take-empty","source_start_sec":0,"source_end_sec":1,
             "syllable_analysis": empty},
            {"id":"take-reversed","source_start_sec":0,"source_end_sec":1,
             "syllable_analysis": reversed}
        ],
        "active_take_id":"take-empty"
    }))
    .unwrap()];
    edits.capture_take_syllables(&timeline);
    assert!(
        edits.take_syllables.is_empty(),
        "{:?}",
        edits.take_syllables
    );
}

/// 存档里的空副本不得抹掉 live 上更权威的分析：跳过套用，而不是整体覆盖。
#[test]
fn an_archived_empty_analysis_never_clobbers_a_live_one() {
    let mut edits = EditState::default();
    let mut empty = syllable_analysis();
    empty.source_spans_sec.clear();
    edits.take_syllables.insert(
        TakeSyllableKey {
            clip_id: "clip-a".into(),
            take_id: "take-a".into(),
        },
        empty,
    );
    let mut timeline = host();
    timeline.clips = vec![serde_json::from_value(serde_json::json!({
        "id":"clip-a","track_id":"track","name":"clip","start_sec":0,"length_sec":1,
        "takes":[{"id":"take-a","source_start_sec":0,"source_end_sec":1,
                  "syllable_analysis": syllable_analysis()}],
        "active_take_id":"take-a"
    }))
    .unwrap()];
    timeline.normalize_clip_takes();
    edits.needs_rebind = false;
    edits.unbound.clear();
    edits.apply(&mut timeline);
    assert_eq!(
        timeline.clips[0].active_take().syllable_analysis,
        Some(syllable_analysis()),
        "live 的非空分析必须原样保留"
    );
}
#[test]
fn invalid_curve_and_unknown_track_are_rejected() {
    let mut client = host();
    client.params_by_root_track.insert(
        "track".into(),
        TrackParamsState {
            pitch_edit: vec![f32::NAN],
            ..Default::default()
        },
    );
    assert!(EditState::default().merge(&host(), &client, 0).is_err());
    client.params_by_root_track.clear();
    client.tracks[0].id = "foreign".into();
    assert!(EditState::default().merge(&host(), &client, 0).is_err());
}
/// live空轨/mute只暂停区域，不丢曲线或持久成员；冷恢复空身份仍拒绝。
#[test]
fn ui_inventory_live_empty_members_keep_parameters_and_previous_persistent_identity() {
    let mut client = host();
    client.params_by_root_track.insert(
        "track".into(),
        TrackParamsState {
            frame_period_ms: 5.,
            pitch_edit: vec![61., 63.],
            ..Default::default()
        },
    );
    let mut state = EditState::default().merge(&host(), &client, 0).unwrap();
    let members = vec![("mod".into(), "source".into())];
    state
        .reconcile(&BTreeMap::from([("track".into(), members.clone())]))
        .unwrap();
    state
        .reconcile(&BTreeMap::from([("track".into(), vec![])]))
        .unwrap();
    assert_eq!(state.params["track"].pitch_edit, [61., 63.]);
    assert_eq!(state.bindings["track"], members);
    let mut restored = EditState::default();
    restored.restore(&state.encode().unwrap()).unwrap();
    assert!(restored
        .reconcile(&BTreeMap::from([("track".into(), vec![])]))
        .is_err());
}

#[test]
fn local_view_merge_preserves_other_track_curves_and_volume_after_restore() {
    let a = host();
    let mut b = host();
    b.tracks[0].id = "other".into();
    let mut edited_a = a.clone();
    edited_a.tracks[0].volume = 0.5;
    edited_a.params_by_root_track.insert(
        "track".into(),
        TrackParamsState {
            frame_period_ms: 5.0,
            pitch_edit_user_modified: true,
            pitch_edit: vec![61.0, 63.0],
            ..Default::default()
        },
    );
    let first = EditState::default().merge(&a, &edited_a, 0).unwrap();
    let mut edited_b = b.clone();
    edited_b.tracks[0].volume = 0.25;
    edited_b.params_by_root_track.insert(
        "other".into(),
        TrackParamsState {
            frame_period_ms: 5.0,
            pitch_edit: vec![70.0],
            ..Default::default()
        },
    );
    let mut second = first.merge(&b, &edited_b, 1).unwrap();
    let identities = BTreeMap::from([
        ("track".into(), vec![("mod-a".into(), "source".into())]),
        ("other".into(), vec![("mod-b".into(), "source".into())]),
    ]);
    second.reconcile(&identities).unwrap();
    assert_eq!(second.params["track"].pitch_edit, [61.0, 63.0]);
    assert_eq!(
        second
            .tracks
            .iter()
            .find(|t| t.id == "track")
            .unwrap()
            .volume,
        0.5
    );
    let mut restored = EditState::default();
    restored.restore(&second.encode().unwrap()).unwrap();
    restored.reconcile(&identities).unwrap();
    let mut applied = a.clone();
    restored.apply(&mut applied);
    assert_eq!(
        applied.params_by_root_track["track"].pitch_edit,
        [61.0, 63.0]
    );
    assert_eq!(applied.tracks[0].volume, 0.5);
}

#[test]
fn duplicate_track_ids_cannot_impersonate_a_complete_authorized_view() {
    let mut known = host();
    let mut other = known.tracks[0].clone();
    other.id = "other".into();
    known.tracks.push(other);
    let mut client = known.clone();
    client.tracks[1] = client.tracks[0].clone();
    assert!(EditState::default().merge(&known, &client, 0).is_err());
}

#[test]
fn restored_edits_refuse_ambiguous_empty_and_missing_host_identity_without_rebinding() {
    let mut edited = host();
    edited.tracks[0].volume = 0.25;
    let mut state = EditState::default().merge(&host(), &edited, 0).unwrap();
    let original = BTreeMap::from([("track".into(), vec![("mod".into(), "source".into())])]);
    state.reconcile(&original).unwrap();
    let bytes = state.encode().unwrap();
    for current in [
        BTreeMap::new(),
        BTreeMap::from([("new".into(), vec![])]),
        BTreeMap::from([
            ("a".into(), vec![("mod".into(), "source".into())]),
            ("b".into(), vec![("mod".into(), "source".into())]),
        ]),
    ] {
        let mut restored = EditState::default();
        restored.restore(&bytes).unwrap();
        assert!(restored
            .reconcile(&current)
            .unwrap_err()
            .contains("identity"));
        let mut timeline = host();
        restored.apply(&mut timeline);
        assert_eq!(timeline.tracks[0].volume, 1.0, "未解决身份不套用临时序号");
        assert!(restored.needs_rebind);
    }
    // live 空轨可能是 mute，沿已确认的身份保留；上述冷恢复仍拒绝空/歧义身份。
    state
        .reconcile(&BTreeMap::from([("track".into(), vec![])]))
        .unwrap();
    assert_eq!(state.bindings, original);
    assert_eq!(state.tracks[0].volume, 0.25);
}

/// **T-D1：多一条 region 不该让整条轨的身份失效。**
///
/// 【为什么这是症状三的主回归】保存的身份是"这条轨上所有 region 的对"。宿主分割
/// 一次就多一条，而旧判据要求逐项相等 —— 于是存档从此再也合不进来，用户每次编辑
/// 都看到"没能读回上次保存的参数"。交集唯一时接受，才符合"身份是同一批源"的事实。
/// **这一轮看不到的轨必须留着数据，而不是被删掉。**
///
/// 【为什么这是"移动一下 item / 切个屏回来，参数全没了"的回归测试】轨道 id 来自
/// 宿主的 **realtime key**，而宿主重建 region sequence 时它必然改变。旧实现在
/// live 分支里对"查不到的旧轨"直接 `continue` ⇒ 不建 mapping ⇒ 下面被 filter 掉。
/// 删除是**不可逆**的数据销毁；保留只让这条记录这一轮不参与投影。
#[test]
fn a_temporarily_missing_track_keeps_its_parameters() {
    let mut state = EditState {
        params: BTreeMap::from([("a".to_owned(), params_fixture())]),
        tracks: vec![track_fixture("a")],
        bindings: BTreeMap::from([("a".to_owned(), vec![("mod-a".into(), "src".into())])]),
        ..EditState::default()
    };
    // 宿主这一轮只交出了另一条轨（或者什么都没交出来）。
    let current = TrackBindings::from([(
        "other".to_owned(),
        vec![("mod-b".to_owned(), "src".to_owned())],
    )]);
    state.reconcile(&current).unwrap();
    assert!(state.params.contains_key("a"), "数据必须留着");
    assert!(state.tracks.iter().any(|track| track.id == "a"));
    assert!(state.unbound.contains("a"), "留着但不套用");
    // `apply` 必须跳过它：猜归属比"这一轮不显示"严重得多。
    let mut host = host();
    host.tracks.push(track_fixture("a"));
    state.apply(&mut host);
    assert!(!host.params_by_root_track.contains_key("a"));
}

/// **宿主重建 region sequence 时，根轨是"改名"而不是"被删"。**
///
/// 【为什么这条是"分割后整轨掉回默认"的回归】根轨 id 来自宿主的 realtime key，
/// 重建序列时必然改变。旧实现把它当成"轨被删了"：数据留着、这一轮不套用 ——
/// 于是新 id 上没有旧数组，投影一旦不完整，`merge_root_projection` 的"新根整份
/// 装入"就会把一条默认值数组盖到整条轨上。
#[test]
fn a_rebuilt_sequence_renames_the_track_instead_of_unbinding() {
    let mut edited = host();
    edited.tracks[0].volume = 0.25;
    let mut state = EditState::default().merge(&host(), &edited, 0).unwrap();
    state.params.insert("track".to_owned(), params_fixture());
    state
        .reconcile(&BTreeMap::from([(
            "track".into(),
            vec![("mod".into(), "source".into())],
        )]))
        .unwrap();
    let revision = state.revision;

    // 宿主销毁并重建了序列：身份不变，id 变了。
    let current = BTreeMap::from([(
        "track-rebuilt".into(),
        vec![("mod".into(), "source".into())],
    )]);
    state.reconcile(&current).unwrap();

    assert!(state.unbound.is_empty(), "这不是'认不出'，是'改名'");
    assert!(state.params.contains_key("track-rebuilt"));
    assert!(state.tracks.iter().any(|track| track.id == "track-rebuilt"));
    assert_eq!(state.tracks[0].volume, 0.25, "值必须跟着走");
    assert!(
        state.revision > revision,
        "改名必须推进 revision，让下一次读重新拿一份带新键的基线"
    );
}

/// **两条候选同样像时仍然不猜**（红线与冷恢复一致）。
#[test]
fn a_rebuilt_sequence_with_two_equal_candidates_is_still_refused() {
    let mut edited = host();
    edited.tracks[0].volume = 0.25;
    let mut state = EditState::default().merge(&host(), &edited, 0).unwrap();
    state
        .reconcile(&BTreeMap::from([(
            "track".into(),
            vec![("mod".into(), "source".into())],
        )]))
        .unwrap();
    let current = BTreeMap::from([
        ("one".to_owned(), vec![("mod".into(), "source".into())]),
        ("two".to_owned(), vec![("mod".into(), "source".into())]),
    ]);
    state.reconcile(&current).unwrap();
    assert!(state.unbound.contains("track"), "平局必须留在 unbound");
    assert!(!state.params.contains_key("one"));
    assert!(!state.params.contains_key("two"));
}

/// **一张空的绑定图不是证据**：它只说明"这一轮什么都没看到"。
#[test]
fn an_empty_binding_graph_never_erases_the_edit_state() {
    let state = EditState {
        params: BTreeMap::from([("a".to_owned(), params_fixture())]),
        tracks: vec![track_fixture("a")],
        bindings: BTreeMap::from([("a".to_owned(), vec![("mod-a".into(), "src".into())])]),
        ..EditState::default()
    };
    let mut live = state.clone();
    live.reconcile(&TrackBindings::new()).unwrap();
    assert_eq!(live.params.len(), 1, "空图不得清空参数");
    assert_eq!(live.tracks.len(), 1);
    assert!(live.unbound.is_empty(), "什么都没看到 ≠ 认不出这一条");
}
#[test]
fn an_extra_region_does_not_invalidate_the_track_identity() {
    let mut edited = host();
    edited.tracks[0].volume = 0.25;
    let mut state = EditState::default().merge(&host(), &edited, 0).unwrap();
    state
        .reconcile(&BTreeMap::from([(
            "track".into(),
            vec![("mod".into(), "source".into())],
        )]))
        .unwrap();
    let bytes = state.encode().unwrap();
    let mut restored = EditState::default();
    restored.restore(&bytes).unwrap();
    // 宿主这次交付了**两条**同源 region（分割后的形状）。
    let current = BTreeMap::from([(
        "track".into(),
        vec![
            ("mod".into(), "source".into()),
            ("mod-2".into(), "source".into()),
        ],
    )]);
    restored.reconcile(&current).unwrap();
    assert_eq!(restored.tracks[0].volume, 0.25);
    assert!(!restored.needs_rebind);
}

/// **T-D2：modification 被宿主重建、源没变时，按源唯一匹配。**
///
/// 【为什么要这一档】REAPER 重建 item 会给新的 modification id，而音频源还是同一个
/// 文件。只按 (modification, source) 对匹配等于"每次重建都失联"；只按源匹配又要
/// 防止同一文件被两条轨共用 —— 所以只在唯一最大时接受。
#[test]
fn a_rebuilt_modification_still_matches_by_source_when_unique() {
    let mut edited = host();
    edited.tracks[0].volume = 0.25;
    let mut state = EditState::default().merge(&host(), &edited, 0).unwrap();
    state
        .reconcile(&BTreeMap::from([(
            "track".into(),
            vec![("mod".into(), "source".into())],
        )]))
        .unwrap();
    let bytes = state.encode().unwrap();
    let mut restored = EditState::default();
    restored.restore(&bytes).unwrap();
    let current = BTreeMap::from([(
        "track".into(),
        vec![("mod-rebuilt".into(), "source".into())],
    )]);
    restored.reconcile(&current).unwrap();
    assert_eq!(restored.tracks[0].volume, 0.25);
}

/// **T-D1 的反面：两条轨并列最大时仍然拒绝。**
///
/// 【为什么必须有这一条】放宽"集合相等"之后，唯一还能保护用户的是"平局不猜"。
/// 两个候选同样像，说明这一轮的图不足以区分它们。
#[test]
fn equal_overlap_between_two_tracks_is_still_refused() {
    let mut edited = host();
    edited.tracks[0].volume = 0.25;
    let mut state = EditState::default().merge(&host(), &edited, 0).unwrap();
    // 保存的是**两条** region。
    state
        .reconcile(&BTreeMap::from([(
            "track".into(),
            vec![
                ("mod".into(), "source".into()),
                ("mod-2".into(), "source-2".into()),
            ],
        )]))
        .unwrap();
    let bytes = state.encode().unwrap();
    let mut restored = EditState::default();
    restored.restore(&bytes).unwrap();
    // 现场拆成两条轨，各带其中一条 —— 交集都是 1、没有任何一条"逐项相等"，
    // 所以必须拒绝（"挑一个"等于把参数挂到别人的轨上）。
    let current = BTreeMap::from([
        ("a".into(), vec![("mod".into(), "source".into())]),
        ("b".into(), vec![("mod-2".into(), "source-2".into())]),
    ]);
    let error = restored.reconcile(&current).unwrap_err();
    assert!(error.contains("identit"), "{error}");
    assert!(restored.needs_rebind, "拒绝后必须保留待绑标记");
}

#[test]
fn live_membership_change_updates_saved_identity_and_legacy_nonempty_state_is_rejected() {
    let mut edited = host();
    edited.tracks[0].volume = 0.25;
    let mut state = EditState::default().merge(&host(), &edited, 0).unwrap();
    let mut identity =
        BTreeMap::from([("track".into(), vec![("mod-one".into(), "source".into())])]);
    state.reconcile(&identity).unwrap();
    identity
        .get_mut("track")
        .unwrap()
        .push(("mod-two".into(), "source".into()));
    state.reconcile(&identity).unwrap();
    assert_eq!(state.tracks[0].volume, 0.25);
    assert_eq!(state.bindings["track"].len(), 2);
    // 第 1 代（按会话轨序号索引、没有持久身份）必须被明确拒绝 —— 它现在走的是
    // "版本不等于当前代际"那一条，而不是一条单独的 legacy 分支（那条分支永远
    // 到不了：版本检查在它之前就返回了）。
    let mut legacy = crate::state_codec::decode(&state.encode().unwrap()).unwrap();
    legacy["version"] = serde_json::json!(1);
    let error = state.restore(&repack(&legacy)).unwrap_err();
    assert!(error.contains("cannot be read"), "{error}");
    assert_eq!(state.revision, 1, "拒绝旧state保留现有编辑");
}

/// **【第五轮】存档只有一个版本号，别的代际一律拒绝并给出可行动的话。**
///
/// VST 版从未发布 ⇒ 没有需要兼容的旧存档 ⇒ 版本阶梯与全部迁移都已删除。
/// 这条用例同时钉住"写的是**当前**版本号"与"读别的代际时不静默"。
///
/// 【为什么断言改成 `STATE_VERSION` 而不是字面量】上一轮把字面量 1 写死在这里，
/// 而 `restore` 又把 `version == 1` 当成旧格式拒绝 —— 两边各自"正确"，合起来
/// 就是 `restore(encode(s))` 永远失败（用户：存档一次、参数线回退一次）。
/// 断言直接引用常量，这类自相矛盾就不可能再被"两边都通过"掩盖。
#[test]
fn a_foreign_state_version_is_rejected_with_an_actionable_message() {
    let mut state = EditState::default();
    let value = crate::state_codec::decode(&state.encode().unwrap()).unwrap();
    assert_eq!(
        value["version"].as_u64(),
        Some(EditState::STATE_VERSION),
        "存档必须写当前版本号"
    );
    // 旧 v11 载荷（开发者机子上可能存在）：明确拒绝，且**不覆盖**在线状态。
    let mut legacy = value.clone();
    legacy["version"] = serde_json::json!(11);
    let error = state.restore(&repack(&legacy)).unwrap_err();
    assert!(error.contains("cannot be read"), "{error}");
    assert!(error.contains("no migration"), "{error}");
    // 缺版本：同样是拒绝（version 0 != STATE_VERSION）。
    let mut missing = value.clone();
    missing.as_object_mut().unwrap().remove("version");
    assert!(state
        .restore(&repack(&missing))
        .unwrap_err()
        .contains("cannot be read"));
}

fn params_fixture() -> TrackParamsState {
    serde_json::from_value(serde_json::json!({"frame_period_ms": 5.0})).unwrap()
}
fn track_fixture(id: &str) -> Track {
    serde_json::from_value(serde_json::json!({"id": id, "name": id, "order": 0})).unwrap()
}

/// **I3-3：往返对称 —— 任意一份编辑都必须能被自己读回来。**
///
/// 【为什么这条曾经不成立】`encode` 与 `restore` 对"没有身份"用了两套严格度：
/// 写的那一侧允许 `reconcile` 留下空绑定，读的那一侧却要求每条都有非空绑定，
/// 于是 `restore(encode(s))` 对 `s` 报错。而 `encode` 自己也会因为同一条记录
/// 失败 —— 它的调用方 `encode_archive` 把失败降级成**空载荷**，宿主据此把用户的
/// 全部参数写成"没有编辑"。一条空轨就足够触发：它没有 region ⇒ 没有身份。
#[test]
fn encode_then_restore_round_trips_every_key() {
    let mut state = EditState::default();
    for id in ["T_empty", "T_a", "T_b"] {
        state.tracks.push(track_fixture(id));
        state.params.insert(id.to_owned(), params_fixture());
    }
    state
        .bindings
        .insert("T_a".into(), vec![("m1".into(), "s1".into())]);
    state
        .bindings
        .insert("T_b".into(), vec![("m2".into(), "s2".into())]);
    let bytes = state.encode().expect("一条空轨不得让整份存档失败");
    let mut restored = EditState::default();
    restored
        .restore(&bytes)
        .expect("自己写的存档必须自己读得回来");
    let keys = |value: &EditState| value.params.keys().cloned().collect::<BTreeSet<_>>();
    assert_eq!(keys(&restored), keys(&state));
    assert_eq!(restored.tracks.len(), state.tracks.len());
    assert_eq!(
        restored.unbound,
        BTreeSet::from(["T_empty".to_owned()]),
        "只有真正没有身份的那一条进 unbound"
    );
    // 再存一次仍然带着全部三条（数据不因"认不出是谁的"而被丢掉）。
    let again = EditState::default().encode().unwrap();
    assert!(!again.is_empty());
    assert_eq!(restored.params.len(), 3);
}

/// **音高来源键必须跨两个 id 空间**。
///
/// 写入口是编辑器时间线（clip/take id 带 `hfs-ui-{pid}-{n}-` 前缀），读入口是
/// 文档时间线（宿主裸身份）。键一旦按写入侧的形状存下来，读入口就永远查不到 ——
/// 用户看到的是"把 MIDI Take 转成音高参考块，下一次刷新又变回 MIDI Take"。
#[test]
fn pitch_source_keys_are_identical_across_editor_and_document_id_spaces() {
    let editor_clip = "hfs-ui-4242-7-ara-item-{11111111-2222-3333-4444-555555555555}";
    let editor_take = "hfs-ui-4242-7-{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}";
    let document_clip = "ara-item-{11111111-2222-3333-4444-555555555555}";
    let document_take = "{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}";
    assert_eq!(
        midi_take_key(editor_clip, editor_take),
        midi_take_key(document_clip, document_take),
        "同一份设置必须落在同一个键上"
    );
    assert_eq!(
        midi_clip_pitch_source_key(editor_clip),
        midi_clip_pitch_source_key(document_clip)
    );
    assert_ne!(
        midi_clip_pitch_source_key(document_clip),
        midi_take_key(document_clip, document_take),
        "片段级默认来源与 take 级显式选择是两把键，不得混同"
    );
}

/// **I3-3 的另一半：没有身份的条目不得被"套用"到一条同名的 live 轨上。**
///
/// 【为什么这条是红线】`ara-track-N` 是会话内的槽位号，跨会话并不稳定。
/// 按它猜归属会把参数挂到别人的轨道上 —— 那比"少恢复一条"严重得多。
/// 正确的处置是：数据留着、不套用、在诊断里报成 `unbound=N`。
#[test]
fn a_track_without_regions_is_kept_but_never_applied_by_slot_number() {
    let mut state = EditState::default();
    state.tracks.push(track_fixture("ara-track-2"));
    state.tracks[0].volume = 0.25;
    state
        .params
        .insert("ara-track-2".to_owned(), params_fixture());
    // live 图：这条轨存在，但没有任何 region ⇒ 身份是空向量，存档里也没有记录。
    state
        .reconcile(&BTreeMap::from([("ara-track-2".into(), vec![])]))
        .expect("没有身份不是失败");
    assert!(state.unbound.contains("ara-track-2"));
    assert!(state.bindings.is_empty(), "不得凭空造一个身份");
    assert_eq!(state.params.len(), 1, "数据必须留着");
    state.encode().expect("存档必须成功");
    let mut timeline: TimelineState = serde_json::from_value(serde_json::json!({
        "tracks": [{"id": "ara-track-2", "name": "t", "order": 0}],
        "clips": [], "bpm": 120, "project_sec": 1
    }))
    .unwrap();
    state.apply(&mut timeline);
    assert_eq!(timeline.tracks[0].volume, 1.0, "按槽位号猜归属是红线");
    assert!(timeline.params_by_root_track.is_empty());
}

/// 存档只写项目时间 authority：显示数组/旧 atlas 不得回灌成编辑。
#[test]
fn round_trip_keeps_explicit_runs_and_drops_display_arrays() {
    let mut state = EditState::default();
    state.tracks.push(track_fixture("track"));
    state
        .authority
        .write_range("track", "pitch", 2, &[61.0, 62.0], &[true, true], 0.0)
        .unwrap();
    state.params.insert(
        "track".into(),
        TrackParamsState {
            frame_period_ms: 5.0,
            pitch_edit: vec![99.0; 8],
            ..Default::default()
        },
    );
    let bytes = state.encode().unwrap();
    let value = crate::state_codec::decode(&bytes).unwrap();
    assert_eq!(value["version"].as_u64(), Some(EditState::STATE_VERSION));
    assert!(
        value["edits"]["atlas"]["authorities"]
            .as_object()
            .is_none_or(|map| map.is_empty()),
        "authority 存在时 atlas 不得再写"
    );
    assert!(
        value["edits"]["params"]["track"]["pitch_edit"]
            .as_array()
            .is_none_or(Vec::is_empty),
        "显示数组不得进入存档"
    );
    let mut restored = EditState::default();
    restored.restore(&bytes).unwrap();
    assert_eq!(
        restored.authority.roots["track"].runs["pitch_edit"][0].values,
        [61.0, 62.0]
    );
    assert_eq!(
        restored.authority.roots["track"].runs["pitch_edit"][0]
            .placement
            .start_sec,
        0.01
    );
}

#[test]
fn duplicate_saved_track_identities_cannot_collapse_into_one_rebuilt_track() {
    let mut edited = host();
    edited.tracks[0].volume = 0.25;
    let mut state = EditState::default().merge(&host(), &edited, 0).unwrap();
    let identity = vec![("mod".into(), "source".into())];
    state
        .reconcile(&BTreeMap::from([("track".into(), identity.clone())]))
        .unwrap();
    let mut saved = crate::state_codec::decode(&state.encode().unwrap()).unwrap();
    let mut duplicate = saved["edits"]["tracks"][0].clone();
    duplicate["id"] = serde_json::json!("other-old-track");
    saved["edits"]["tracks"]
        .as_array_mut()
        .unwrap()
        .push(duplicate);
    saved["edits"]["bindings"]["other-old-track"] = serde_json::to_value(&identity).unwrap();
    let mut restored = EditState::default();
    restored.restore(&repack(&saved)).unwrap();
    assert!(
        restored
            .reconcile(&BTreeMap::from([("new-track".into(), identity)]))
            .is_err(),
        "保存数据中的重复身份不能合并串轨"
    );
    assert!(restored.needs_rebind);
}

/// **提交闸不能把客户端没提到的静态参数抹掉**（第五轮 P1 的三态合并）。
///
/// 【回归对象】`merge_params` 此前整份克隆 `incoming.extra_params`，而条目本身
/// 是清表之后 `or_default()` 造出来的 —— 客户端只送来它关心的那几个键时，其余
/// 设置会被一起抹掉。症状与"显示合成丢参数"完全相同：开关自己弹回去。
#[test]
fn a_commit_keeps_static_parameters_it_was_not_told_about() {
    let host = host();
    let mut state = EditState::default();
    let mut existing = TrackParamsState::default();
    existing.extra_params.insert("breath_enabled".into(), 1.0);
    existing.extra_params.insert("synth_mode".into(), 2.0);
    state.params.insert("track".into(), existing);

    // 客户端只送来 synth_mode 一项。
    let mut client = host.clone();
    let mut sent = TrackParamsState {
        frame_period_ms: 5.0,
        ..Default::default()
    };
    sent.extra_params.insert("synth_mode".into(), 3.0);
    client.params_by_root_track.insert("track".into(), sent);
    let merged = state.merge(&host, &client, 0).unwrap();
    assert_eq!(
        merged.params["track"].extra_params.get("synth_mode"),
        Some(&3.0)
    );
    assert_eq!(
        merged.params["track"].extra_params.get("breath_enabled"),
        Some(&1.0),
        "客户端没提到的键被抹掉了"
    );
}

/// 显式删除是唯一的移除方式，且删除意图不残留到在线状态上。
#[test]
fn an_explicit_removal_is_the_only_way_to_drop_a_static_parameter() {
    let host = host();
    let mut state = EditState::default();
    let mut existing = TrackParamsState::default();
    existing.extra_params.insert("breath_enabled".into(), 1.0);
    existing.extra_params.insert("synth_mode".into(), 2.0);
    state.params.insert("track".into(), existing);

    let mut client = host.clone();
    let mut sent = TrackParamsState {
        frame_period_ms: 5.0,
        ..Default::default()
    };
    sent.extra_params_removed.insert("breath_enabled".into());
    client.params_by_root_track.insert("track".into(), sent);
    let merged = state.merge(&host, &client, 0).unwrap();
    assert!(
        !merged.params["track"]
            .extra_params
            .contains_key("breath_enabled"),
        "显式删除必须生效"
    );
    assert_eq!(
        merged.params["track"].extra_params.get("synth_mode"),
        Some(&2.0)
    );
    assert!(
        merged.params["track"].extra_params_removed.is_empty(),
        "删除意图只对本次合并有效，不得落到在线状态上"
    );
}

/// **同一份内容必须编码成同一串字节**（第五轮 P2 的判据基础）。
///
/// 【为什么这条是正确性而不是性能】`restore_digest` 是"这份载荷与在线状态是否
/// 相同"的判据，而那个问题决定一次宿主撤销回放要不要覆盖在线权威。`HashMap`
/// 的迭代顺序每个实例各不相同，不排序就会让同一份内容排出两串不同的字节 ——
/// 一次**回退**于是会被判成一次**前进**。
#[test]
fn the_state_digest_does_not_depend_on_map_insertion_order() {
    fn state(order: [&str; 3]) -> EditState {
        let mut state = EditState::default();
        let mut params = TrackParamsState {
            frame_period_ms: 5.0,
            ..Default::default()
        };
        for key in order {
            params.extra_params.insert(key.to_string(), 1.0);
        }
        state.params.insert("track".into(), params);
        state
    }
    let forward = state(["breath_enabled", "synth_mode", "hifigan_tension"]);
    let backward = state(["hifigan_tension", "synth_mode", "breath_enabled"]);
    assert_eq!(
        forward.encode().unwrap(),
        backward.encode().unwrap(),
        "同一份内容排出了两串不同的字节 —— 摘要从此不能当判据"
    );
}
