use super::*;

/// 音高互转必须能从**呈现 id** 找到宿主 take。
///
/// 【为什么这是回归】编辑器时间线的 id 带 `hfs-ui-{pid}-{n}-` 前缀
/// （`EditorSession::rewrite_ids`），而 `host_edit_target` 认的是**裸**宿主身份
/// （`ara-item-{guid}`）。漏掉剥前缀时`pitch_bridge_target` 恒失败 —— 两个方向
/// 都是"点了没反应 + clip has no unique directly bound host take"（现场日志里每
/// 一次音高互转都是这一句），而菜单、能力位、命令分发看起来全都正常。
#[test]
fn the_pitch_bridge_accepts_a_presented_clip_id() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .clips[0]
        .clone();
    let native = clip
        .id
        .strip_prefix(&editor.namespace)
        .expect("夹具 clip 必须是呈现 id（带 namespace）")
        .to_owned();
    // 前提：裸 id 本来就解析得到 —— 否则这条用例证明不了"前缀"这一层。
    assert!(
        pitch_bridge_target(&editor, &native).is_ok(),
        "裸 id 必须能解析到宿主 take"
    );
    assert!(
        pitch_bridge_target(&editor, &clip.id).is_ok(),
        "呈现 id 必须先剥掉 namespace 再交给 host_edit_target"
    );
    document.close();
}

/// 【导出不得清空 HiFiShifter 的音高线】take 音高是源级属性，ARA 渲染结果在它之后
/// —— 包络不会作用到插件渲染出来的音频上，清空只会让用户"转换完就听不见音高"。
/// 同时钉住「需重置 Item 音高偏移」那一半：`D_PITCH` 必须归零。
#[test]
fn exporting_the_take_envelope_keeps_the_hifishifter_line() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    host.set_value("D_PITCH", 2.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let (clip_id, root) = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        let track_id = timeline.clips[0].track_id.clone();
        // 窗口拉长到 8 帧（5 ms 一帧）：旧实现的 `restore_authority_frames` 会正好
        // 覆盖这 8 帧，所以这条用例对"顺手清空"是敏感的。
        let clip = timeline
            .clips
            .iter_mut()
            .find(|clip| clip.id == clip_id)
            .unwrap();
        clip.start_sec = 0.0;
        clip.length_sec = 0.04;
        let root = timeline.resolve_root_track_id(&track_id).unwrap();
        timeline.ensure_params_for_root(&root);
        (clip_id, root)
    };

    // 【必须走权威】`params_by_root_track` 只是派生缓存，直接改会被下一次合成抹掉
    // （见 `midi_import` 的同一条注释）；这里写入的编辑才是"用户的音高线"。
    editor
        .write_authority_frames(&root, "pitch", 0, &[2.0_f32; 8], None, true)
        .expect("插件宿主必须应答权威写口")
        .expect("权威写入必须成功");
    let read_line = || {
        editor
            .read_authority_frames(&root, "pitch", 0, 8, None, Some(true), None)
            .expect("插件宿主必须应答权威读口")
            .expect("权威读取必须成功")
    };
    let before = read_line();
    assert!(
        before.edit.iter().all(|value| (*value - 2.0).abs() < 1e-6),
        "夹具必须真的写入一段音高线：{:?}",
        before.edit
    );

    export_host_take_pitch(&editor, &json!({ "clipIds": [clip_id.clone()] })).unwrap();

    assert_eq!(
        host.item_value("D_PITCH"),
        Some(0.),
        "Item 音高偏移必须归零（包络成为 REAPER 侧唯一来源）"
    );
    let after = read_line();
    assert_eq!(
        after.edit, before.edit,
        "导出 take 音高包络**不得**改动 HiFiShifter 的音高线"
    );
    assert_eq!(after.edited, before.edited);
    document.close();
}

/// 【导入不得删掉宿主的数据】`PITCHENV` 与 `D_PITCH` 只在插件旁路时才作用于那段
/// 音频，与插件渲染互不叠加 —— 导入是复制，不是把 REAPER 侧的东西搬走。
#[test]
fn importing_the_take_pitch_leaves_the_host_envelope_alone() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    let chunk = "<ITEM\nPOSITION 0\nLENGTH 0.00009070294784580499\nSEL 1\n\
                     IGUID {11111111-1111-1111-1111-111111111111}\n\
                     SOFFS 0\nPLAYRATE 1 1 0\nGUID {22222222-2222-2222-2222-222222222222}\n\
                     <SOURCE WAVE\nFILE \"ara://source\"\n>\n\
                     <PITCHENV\nACT 1 -1\nVIS 1 1 1\nLANEHEIGHT 0 0\nARM 0\n\
                     DEFSHAPE 0 12 -1\nPT 0.00000000000000000 4.00000000000000000 0\n>\n>\n";
    host.enable_item_state(chunk);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    host.set_value("D_PITCH", 3.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let (clip_id, root) = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        let track_id = timeline.clips[0].track_id.clone();
        let root = timeline.resolve_root_track_id(&track_id).unwrap();
        timeline.ensure_params_for_root(&root);
        (clip_id, root)
    };
    // 【预热：必须先跑掉"第一次解析宿主身份"】那一步会重建一次 `ui_tracks`，并把
    // 派生参数缓存按基线重装一遍 —— 注入的值会被它抹掉。不预热，这条用例就会随
    // 线程时序红绿不定（注入 → 重建 → 命令读到全 0）。
    pitch_bridge_target(&editor, &clip_id).expect("夹具的宿主身份必须可解析");
    // 【为什么要重试】夹具没有分析基线，而会话 actor 每 100 ms 会按文档视图
    // **整条重装**参数 entry：注入原线与命令执行之间被它打断时，这一轮会
    // 算成"没有原线"而跳过。真实环境里原线由分析发布、不会被这样抹掉；
    // 重试只让用例判"导入链路通不通"，不去赌两个线程的时序。
    let mut result = serde_json::Value::Null;
    for _ in 0..3 {
        {
            let mut timeline = editor
                .timeline
                .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
            timeline.ensure_params_for_root(&root);
            let params = timeline.params_by_root_track.get_mut(&root).unwrap();
            params.frame_period_ms = 5.0;
            params.pitch_orig = vec![60.0; 8];
            params.pitch_edit = vec![60.0; 8];
        }
        result = import_host_take_pitch(&editor, &json!({ "clipIds": [clip_id.clone()] })).unwrap();
        if result["framesWritten"].as_u64().unwrap_or(0) > 0 {
            break;
        }
    }
    assert!(
        result["framesWritten"].as_u64().unwrap() > 0,
        "导入必须真的写帧：{result}"
    );
    assert_eq!(
        host.item_state_chunk.borrow().as_str(),
        chunk,
        "导入不得改写宿主 take 的状态（包络原样保留）"
    );
    assert_eq!(
        host.item_value("D_PITCH"),
        Some(3.),
        "导入不得把宿主 Item 音高偏移归零"
    );
    document.close();
}

/// 【填充是可逆的】导回来的包络在"没有原线"的帧上必须被**跳过**，而不是写回填充值。
///
/// 导出侧会把辅音处的偏移填成邻域值（让宿主的连续控制信号不跳变）。如果导入不跳过
/// 这些帧，用户"导出 → 导入"来回一次就会在辅音上得到一条被移调的音高线 —— 而那是
/// 他从没画过的东西，且**没有任何界面能让他看见**。
///
/// 两条导入路径都靠 `pitch_orig > 0` 挡住：本命令（`commands.rs` 的逐帧判据）与
/// pending 回退（`schedule.rs` 的 `pending_pitch_offset` 应用）。这条用例钉住前者。
#[test]
fn importing_a_filled_envelope_leaves_unvoiced_frames_alone() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    // 恒为 +4 的包络：正是"填充之后"的样子（辅音处不再掉回 0）。
    let chunk = "<ITEM\nPOSITION 0\nLENGTH 0.00009070294784580499\nSEL 1\n\
                     IGUID {11111111-1111-1111-1111-111111111111}\n\
                     SOFFS 0\nPLAYRATE 1 1 0\nGUID {22222222-2222-2222-2222-222222222222}\n\
                     <SOURCE WAVE\nFILE \"ara://source\"\n>\n\
                     <PITCHENV\nACT 1 -1\nVIS 1 1 1\nLANEHEIGHT 0 0\nARM 0\n\
                     DEFSHAPE 0 12 -1\nPT 0.00000000000000000 4.00000000000000000 0\n>\n>\n";
    host.enable_item_state(chunk);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    host.set_value("D_PITCH", 0.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let (clip_id, root) = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        let track_id = timeline.clips[0].track_id.clone();
        let root = timeline.resolve_root_track_id(&track_id).unwrap();
        timeline.ensure_params_for_root(&root);
        (clip_id, root)
    };
    // 预热：必须先跑掉"第一次解析宿主身份"（它会按宿主重建一次时间线，把此前写的
    // 片段几何与派生参数一起冲掉）。
    pitch_bridge_target(&editor, &clip_id).expect("夹具的宿主身份必须可解析");
    {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        // 【几何必须在预热之后写】否则被上面那次重建还原成宿主的 D_LENGTH
        // （4 样本 ⇒ 1 帧），这条用例就退化成"只导一帧"。
        if let Some(clip) = timeline.clips.iter_mut().find(|clip| clip.id == clip_id) {
            clip.start_sec = 0.0;
            clip.length_sec = 0.04; // 8 帧（5 ms 一帧）
        }
        timeline.ensure_params_for_root(&root);
        let params = timeline.params_by_root_track.get_mut(&root).unwrap();
        params.frame_period_ms = 5.0;
        // 帧 2..5 没有 F0（辅音）；其余有声。编辑线 = 原线（用户还没编辑过）。
        params.pitch_orig = vec![60.0, 60.0, 0.0, 0.0, 0.0, 60.0, 60.0, 60.0];
        params.pitch_edit = params.pitch_orig.clone();
    }

    // 【为什么要重试】与会话 actor 抢同一个参数 entry（见上一条用例的说明）：
    // 注入原线与命令执行之间被 actor 的整条重装打断时，这一轮会算成"没有原线"
    // 而把 8 帧全跳过。真实环境里原线由分析发布、不会被这样抹掉。
    let mut result = serde_json::Value::Null;
    for _ in 0..3 {
        {
            let mut timeline = editor
                .timeline
                .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
            timeline.ensure_params_for_root(&root);
            let params = timeline.params_by_root_track.get_mut(&root).unwrap();
            params.frame_period_ms = 5.0;
            params.pitch_orig = vec![60.0, 60.0, 0.0, 0.0, 0.0, 60.0, 60.0, 60.0];
            params.pitch_edit = params.pitch_orig.clone();
        }
        result = import_host_take_pitch(&editor, &json!({ "clipIds": [clip_id.clone()] })).unwrap();
        if result["framesWritten"].as_u64().unwrap_or(0) > 0 {
            break;
        }
    }
    assert_eq!(
        result["framesSkipped"].as_u64(),
        Some(3),
        "没有 F0 的帧必须被跳过，实际 {result}"
    );
    assert_eq!(
        result["framesWritten"].as_u64(),
        Some(5),
        "有声帧必须照常写入，实际 {result}"
    );
    document.close();
}

/// 批量作用域：一个 id 在时间线上根本不存在，不该让整批失败；严格模式必须报错。
///
/// 【为什么两种模式都要钉】宽容模式是"全部片段"能用的前提（工程在命令执行途中被
/// 宿主改动、片段被删掉都会走到这里），而严格模式是单条片段的正确语义 —— 用户点的
/// 是那一条，静默跳过等于"点了没反应"。同一段代码两种行为，只有成对断言才守得住。
#[test]
fn a_batch_skips_an_unknown_clip_id_but_a_single_clip_still_fails() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    host.set_value("D_PITCH", 2.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip_id = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        let track_id = timeline.clips[0].track_id.clone();
        let root = timeline.resolve_root_track_id(&track_id).unwrap();
        timeline.ensure_params_for_root(&root);
        let params = timeline.params_by_root_track.get_mut(&root).unwrap();
        params.frame_period_ms = 5.0;
        params.pitch_orig = vec![60.0; 8];
        params.pitch_edit = vec![60.0; 8];
        clip_id
    };

    // 【顺序不能反】夹具把 `pitch_orig` 直接写进派生缓存，而命令会在宿主线程上刷新
    // 一次文档（缓存按权威重建）。因此**需要读到那段音高**的那次调用必须排在最前面；
    // 严格模式那次在收集阶段就因为未知 id 失败了，根本不读参数线。
    let result = import_host_take_pitch(
        &editor,
        &json!({ "clipIds": [clip_id.clone(), "ghost-clip"], "tolerant": true }),
    )
    .expect("宽容模式不该因为一条片段失败");
    // 【只断言"跳过了谁"，不断言"写了几帧"】夹具把 `pitch_orig` 直接写进派生缓存，
    // 而命令会在宿主线程上刷新一次文档（缓存按权威重建）—— 写帧数因此取决于一次
    // 线程竞态。跳过名单不依赖参数线，是这条用例真正要钉的东西。
    assert_eq!(result["clips"].as_u64(), Some(2), "{result}");
    assert_eq!(result["unresolved"][0], "ghost-clip", "{result}");
    assert_eq!(
        result["unresolved"].as_array().map(|items| items.len()),
        Some(1),
        "{result}"
    );

    let strict = import_host_take_pitch(
        &editor,
        &json!({ "clipIds": [clip_id.clone(), "ghost-clip"] }),
    );
    assert!(
        strict.is_err(),
        "严格模式必须报错而不是静默跳过：{strict:?}"
    );
    document.close();
}

/// 片段在时间线上、但没有任何宿主 take 绑定它（take 被宿主删掉、或它来自另一个
/// 实例）：批量作用域必须把它报进 `unresolved`，而不是让整批失败。
///
/// 【为什么这条与上一条分开】上一条走的是"id 不在时间线上"的分支（收集阶段就
/// 查不到片段）；这一条走的是"片段在、宿主身份解析失败"的分支 —— 两条路各有
/// 自己的失败点，合成一条用例只会让断言落在先命中的那一条上。
#[test]
fn a_clip_without_a_host_take_is_reported_but_does_not_fail_the_batch() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    host.set_value("D_PITCH", 2.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip_id = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        // 第二条片段：时间线上存在，但没有任何宿主 take 绑定它。
        let mut ghost = timeline.clips[0].clone();
        ghost.id = "ghost-clip".into();
        timeline.clips.push(ghost);
        clip_id
    };

    let result = import_host_take_pitch(
        &editor,
        &json!({ "clipIds": [clip_id.clone(), "ghost-clip"], "tolerant": true }),
    )
    .expect("一条解析不到宿主 take 的片段不该让整批失败");
    assert_eq!(result["clips"].as_u64(), Some(2), "{result}");
    assert_eq!(result["unresolved"][0], "ghost-clip", "{result}");
    assert_eq!(
        result["unresolved"].as_array().map(|items| items.len()),
        Some(1),
        "{result}"
    );
    document.close();
}

/// 批量导入**不得**把"take 上没有音高"当成"音高是 0"。
///
/// 【为什么这是最危险的一条】导入的语义是 `pitch_edit = pitch_orig + take 音高`。
/// take 上没有音高时这个式子退化成"把音高线重置成原线" —— 对单条片段那是用户
/// 明确点下的意图，对"全部片段"就是把工程里所有没碰过音高的编辑一次抹掉。
#[test]
fn a_batch_import_leaves_lines_alone_when_the_take_has_no_pitch() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    // `single_take_chunk` 既没有 `<PITCHENV>`，`D_PITCH` 也是 0 —— 正是绝大多数
    // 真实片段的形状。
    host.enable_item_state(&host.single_take_chunk());
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    host.set_value("D_PITCH", 0.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip_id = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        let track_id = timeline.clips[0].track_id.clone();
        let root = timeline.resolve_root_track_id(&track_id).unwrap();
        timeline.ensure_params_for_root(&root);
        let params = timeline.params_by_root_track.get_mut(&root).unwrap();
        params.frame_period_ms = 5.0;
        params.pitch_orig = vec![60.0; 8];
        // 用户画过的两个半音：批量导入一旦把它重置成 60，这条断言就会失败。
        params.pitch_edit = vec![62.0; 8];
        clip_id
    };

    let tolerant = import_host_take_pitch(
        &editor,
        &json!({ "clipIds": [clip_id.clone()], "tolerant": true }),
    )
    .unwrap();
    assert_eq!(tolerant["framesWritten"].as_u64(), Some(0), "{tolerant}");
    assert_eq!(tolerant["clipsConverted"].as_u64(), Some(0), "{tolerant}");
    // 【这一条才是判据】没有 guard 时这条片段会被正常处理（帧因为没有原线而被跳过），
    // 但它**不会**出现在 `unresolved` 里。名单里有它，说明"take 上没有音高"被识别
    // 出来并主动放过了。
    assert_eq!(tolerant["unresolved"][0], clip_id, "{tolerant}");
    document.close();
}

/// 批量导出时"分析还没落地"的片段**不得**被当成全 0 曲线。
///
/// 【为什么这是数据丢失】全 0 曲线经 `build_take_pitch_points` 得到空断点，而空
/// 断点 = 删除整个 `<PITCHENV>`。批量跑一遍，工程里所有还没分析完的片段都会失去
/// 用户在 REAPER 里画好的包络 —— 而报告只会说"写了 N 条"。
///
/// 【为什么判据是 `pitch_orig_key` 而不是"原线全 0"】全 0 也可能是"分析完了，
/// 这段确实没有音高"；那种情况下写出空包络是**正确**的（让 REAPER 侧回到不变调）。
#[test]
fn a_batch_export_leaves_the_host_envelope_alone_until_analysis_lands() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    let chunk = "<ITEM\nPOSITION 0\nLENGTH 0.00009070294784580499\nSEL 1\n\
                     IGUID {11111111-1111-1111-1111-111111111111}\n\
                     SOFFS 0\nPLAYRATE 1 1 0\nGUID {22222222-2222-2222-2222-222222222222}\n\
                     <SOURCE WAVE\nFILE \"ara://source\"\n>\n\
                     <PITCHENV\nACT 1 -1\nVIS 1 1 1\nLANEHEIGHT 0 0\nARM 0\n\
                     DEFSHAPE 0 12 -1\nPT 0.00000000000000000 4.00000000000000000 0\n>\n>\n";
    host.enable_item_state(chunk);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    host.set_value("D_PITCH", 3.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip_id = {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        let clip_id = timeline.clips[0].id.clone();
        let track_id = timeline.clips[0].track_id.clone();
        let root = timeline.resolve_root_track_id(&track_id).unwrap();
        // 只建参数线、**不填** `pitch_orig`：模拟"分析还没跑完"。
        timeline.ensure_params_for_root(&root);
        clip_id
    };

    let tolerant = export_host_take_pitch(
        &editor,
        &json!({ "clipIds": [clip_id.clone()], "tolerant": true }),
    )
    .unwrap();
    assert_eq!(tolerant["clipsConverted"].as_u64(), Some(0), "{tolerant}");
    assert_eq!(tolerant["unresolved"][0], clip_id, "{tolerant}");
    assert_eq!(
        host.item_state_chunk.borrow().as_str(),
        chunk,
        "批量模式同样不得改动宿主 take"
    );
    assert_eq!(
        host.item_value("D_PITCH"),
        Some(3.),
        "没写成时连 D_PITCH 都不能归零"
    );
    document.close();
}
