use super::*;

/// Test helper: re-encode through the container (plain JSON would be read as a v4 file).
fn repack(value: &serde_json::Value) -> Vec<u8> {
    crate::state_codec::encode(value).unwrap()
}
fn host() -> TimelineState {
    serde_json::from_value(serde_json::json!({"tracks":[{"id":"track","name":"host","order":0}],"clips":[],"bpm":120,"project_sec":1})).unwrap()
}
/// A real user curve (an empty root is dropped by `sanitize`, so it cannot serve as a fixture).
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

/// Invariant: the user data digest ignores `revision`; the encoded bytes must still change.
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
    // Real user data changes must change the digest, or dedup would swallow a real undo.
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

/// Invariant: plug-in per-clip properties are re-seeded at the common projection entry
/// (`session.timeline` is replaced on every `ensure_loaded`). Keys are `ara-item-{guid}`.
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

/// The syllable cache survives `encode` / `restore` and is re-seeded into the Take.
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
    // Cold restore applies only when `needs_rebind == false` and nothing is unbound; this checks
    // the plain archive round trip plus seeding, without faking host identity.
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

/// Capturing before save must bring the live timeline's analysis into the EditState table.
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

/// Empty and invalid span lists must not enter the archive table: an empty list is not
/// cacheable, and an invalid single span would make `validate` reject the whole restore.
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

/// An empty copy in the archive must not wipe the more authoritative live analysis.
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
/// A live empty/muted track only pauses regions, losing no curves or persisted members; cold
/// restore still rejects empty identities.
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
    // A live empty track may be muted: keep the confirmed identity; cold restore above still
    // rejects empty/ambiguous identities.
    state
        .reconcile(&BTreeMap::from([("track".into(), vec![])]))
        .unwrap();
    assert_eq!(state.bindings, original);
    assert_eq!(state.tracks[0].volume, 0.25);
}

/// T-D1: one extra region must not invalidate a whole track's identity. A host split adds a
/// region; the unique overlap must be accepted.
/// A track not seen this round must keep its data instead of being deleted (irreversible).
#[test]
fn a_temporarily_missing_track_keeps_its_parameters() {
    let mut state = EditState {
        params: BTreeMap::from([("a".to_owned(), params_fixture())]),
        tracks: vec![track_fixture("a")],
        bindings: BTreeMap::from([("a".to_owned(), vec![("mod-a".into(), "src".into())])]),
        ..EditState::default()
    };
    // The host delivered only another track this round (or nothing).
    let current = TrackBindings::from([(
        "other".to_owned(),
        vec![("mod-b".to_owned(), "src".to_owned())],
    )]);
    state.reconcile(&current).unwrap();
    assert!(state.params.contains_key("a"), "数据必须留着");
    assert!(state.tracks.iter().any(|track| track.id == "a"));
    assert!(state.unbound.contains("a"), "留着但不套用");
    // `apply` must skip it: guessing ownership is much worse than "not shown this round".
    let mut host = host();
    host.tracks.push(track_fixture("a"));
    state.apply(&mut host);
    assert!(!host.params_by_root_track.contains_key("a"));
}

/// When the host rebuilds a region sequence, the root track is "renamed", not "deleted".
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

    // The host destroyed and rebuilt the sequence: same identity, new id.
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

/// Two equally similar candidates are still not guessed (same red line as cold restore).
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

/// An empty binding graph is not evidence: it only means nothing was seen this round.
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
    // The host delivered two regions of the same source this time (the post-split shape).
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

/// T-D2: when the host rebuilt the modification but the source is unchanged, match uniquely by
/// source. Accepted only for a unique largest overlap (a file may be shared by two tracks).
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

/// Counterpart of T-D1: two tracks tied for the largest overlap are still rejected; "ties are
/// not guessed" is what protects the user once set equality is relaxed.
#[test]
fn equal_overlap_between_two_tracks_is_still_refused() {
    let mut edited = host();
    edited.tracks[0].volume = 0.25;
    let mut state = EditState::default().merge(&host(), &edited, 0).unwrap();
    // Two regions were saved.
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
    // Split into two tracks, each with one region: both overlap 1 and neither is equal, so it
    // must be rejected (picking one would attach parameters to another track).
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
    // Generation 1 (indexed by session track ordinal, no persistent identity) must be rejected
    // explicitly, via the "version differs from the current generation" path.
    let mut legacy = crate::state_codec::decode(&state.encode().unwrap()).unwrap();
    legacy["version"] = serde_json::json!(1);
    let error = state.restore(&repack(&legacy)).unwrap_err();
    assert!(error.contains("cannot be read"), "{error}");
    assert_eq!(state.revision, 1, "拒绝旧state保留现有编辑");
}

/// Other archive generations are rejected with an actionable message; the assertion references
/// `STATE_VERSION` rather than a literal.
#[test]
fn a_foreign_state_version_is_rejected_with_an_actionable_message() {
    let mut state = EditState::default();
    let value = crate::state_codec::decode(&state.encode().unwrap()).unwrap();
    assert_eq!(
        value["version"].as_u64(),
        Some(EditState::STATE_VERSION),
        "存档必须写当前版本号"
    );
    // Old v11 payload (may exist on developer machines): rejected, without overwriting state.
    let mut legacy = value.clone();
    legacy["version"] = serde_json::json!(11);
    let error = state.restore(&repack(&legacy)).unwrap_err();
    assert!(error.contains("cannot be read"), "{error}");
    assert!(error.contains("no migration"), "{error}");
    // Missing version: rejected too (version 0 != STATE_VERSION).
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

/// I3-3: round-trip symmetry: any edit must be readable by itself. An empty track (no region,
/// hence no identity) must not make the whole archive fail.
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
    // Saving again still carries all three (data is not dropped for lacking an identity).
    let again = EditState::default().encode().unwrap();
    assert!(!again.is_empty());
    assert_eq!(restored.params.len(), 3);
}

/// Pitch source keys must work across two id spaces: the editor timeline (ids prefixed
/// `hfs-ui-{pid}-{n}-`) and the document timeline (bare host identity).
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

/// Other half of I3-3: an entry without identity must not be applied to a same-named live track
/// (`ara-track-N` is a per-session slot number).
#[test]
fn a_track_without_regions_is_kept_but_never_applied_by_slot_number() {
    let mut state = EditState::default();
    state.tracks.push(track_fixture("ara-track-2"));
    state.tracks[0].volume = 0.25;
    state
        .params
        .insert("ara-track-2".to_owned(), params_fixture());
    // Live graph: the track exists but has no region, so its identity is empty and the archive
    // has no record either.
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

/// The archive writes only the project-time authority: display arrays / the old atlas must not
/// flow back as edits.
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

/// The commit gate must not wipe static parameters the client did not mention (three-state
/// merge): `merge_params` used to clone `incoming.extra_params` wholesale.
#[test]
fn a_commit_keeps_static_parameters_it_was_not_told_about() {
    let host = host();
    let mut state = EditState::default();
    let mut existing = TrackParamsState::default();
    existing.extra_params.insert("breath_enabled".into(), 1.0);
    existing.extra_params.insert("synth_mode".into(), 2.0);
    state.params.insert("track".into(), existing);

    // The client sends only `synth_mode`.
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

/// Explicit deletion is the only way to remove a key, and the intent does not linger online.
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

/// The same content must encode to the same bytes (`restore_digest` decides undo overwrites).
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
