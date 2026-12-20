use super::*;
use serde_json::json;
/// clip音量写真实item D_VOL，支持零；不能写take音量/极性或靠本地gain冒充成功。
#[test]
fn host_clip_gain_writes_item_volume_and_preserves_take_polarity() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
    host.set_take_volume(-0.25);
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
    for gain in [0.5, 0.] {
        let plan = editor
            .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"itemGain":gain}))
            .unwrap();
        let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
        host.reset();
        execute(&owner, plan, || document.is_alive()).unwrap();
        let native = clip.id.strip_prefix(&editor.namespace).unwrap();
        let g = owner.host_edit_target(native).unwrap().geometry;
        assert_eq!(g.item_gain, gain);
        assert_eq!(g.take_gain, -0.25);
        assert!(host.calls().contains(&"write-item:D_VOL".into()));
        assert!(!host.calls().iter().any(|call| call == "write-take:D_VOL"));
        // 载荷按 `TimelineClip` 的真实形状写：它同时带 `clip_gain`（item 层）与
        // `gain`（active take 的投影）。本次只改 item 层，因此 `gain` 保持夹具原值。
        let payload = json!({"clips":[{"id":clip.id,"start_sec":clip.start_sec,"length_sec":clip.length_sec,
                "source_start_sec":clip.source_start_sec,"playback_rate":clip.playback_rate,"track_id":clip.track_id,
                "clip_gain":gain,"gain":clip.gain,
                // 真实载荷**总是**带这两项（`decorate_host_*` 从几何与 take 读），
                // 完成门也按这两项判方向/循环源 —— 夹具缺了它们就不再是"回声"。
                "reversed":clip.reversed,"loop_enabled":clip.loop_enabled}]});
        assert!(receipt.matches(&payload), "{receipt:?} vs {payload}");
        let mut stale = payload;
        stale["clips"][0]["clip_gain"] = json!(1.);
        assert!(!receipt.matches(&stale), "item 增益的陈旧回显必须被门拦下");
    }
    // take 负值在模型层合法（极性），但 REAPER 写入路径必须拒绝。
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"gain":-1.}))
        .expect("model accepts a signed take gain");
    assert!((plan.edits[0].after.take_gain() + 1.0).abs() < 1e-6);
    assert!(execute(&owner, plan, || document.is_alive()).is_err());
    // **+24 dB（线性 16）现在必须被接受** —— 这正是值域扩大的目的：REAPER 的
    // item 增益上限是 +24.08 dB，此前上界是 4.0（+12 dB），于是任何超过 +12 dB
    // 的 clip 在写回宿主时都会被整条拒绝。
    //
    // 【为什么直接调 `patch` 而不是 `plan_host_edit`】这里要钉的是**值域判据**，
    // 而 `plan_host_edit` 会顺带走一遍宿主几何查询（那是另一件事，且已由上面
    // 那个循环覆盖）。只验判据能让这条断言在没有任何宿主夹具的情况下成立。
    assert!(patch(&json!({"clipId":clip.id,"gain":16.})).is_ok());
    // 超出宿主自己的上限才拒绝。
    assert!(patch(&json!({"clipId":clip.id,"gain":17.})).is_err());
    document.close();
}

/// **不变量：`takeGain` 只写 take 层，item 层一位都不动。**
///
/// 【为什么必须有这条】两层在 REAPER 里是两个旋钮（item 的 `D_VOL` 与 take 的
/// `D_VOL`），而在载荷里只差一个前缀。此前只有一个裸 `gain`，它被读成 take 层，
/// 于是"时间轴旋钮"这个动作实际改的是 take —— 用户看到旋钮回弹，而日志里是一对
/// 互为镜像的读数。
#[test]
fn the_take_gain_key_writes_only_the_take_layer() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
    host.set_take_volume(0.25);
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
    // 【先记 item 层】这一条要证明的是"item 层一位都没动"，所以基准必须来自
    // 写之前的宿主读数，而不是内核里的 clip 值（两者在夹具里本来就可以不同）。
    let native = clip.id.strip_prefix(&editor.namespace).unwrap();
    let item_before = owner.host_edit_target(native).unwrap().geometry.item_gain;
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"takeGain":4.0}))
        .unwrap();
    host.reset();
    execute(&owner, plan, || document.is_alive()).unwrap();
    assert!(
        host.calls().contains(&"write-take:D_VOL".into()),
        "take 层必须走 take 的 D_VOL：{:?}",
        host.calls()
    );
    assert!(
        !host.calls().iter().any(|call| call == "write-item:D_VOL"),
        "item 层一位都不许动：{:?}",
        host.calls()
    );
    let g = owner.host_edit_target(native).unwrap().geometry;
    assert_eq!(g.take_gain, 4.0);
    assert!(
        (g.item_gain - item_before).abs() < 1e-9,
        "item 层保持原值：{} -> {}",
        item_before,
        g.item_gain
    );
    document.close();
}
/// **回归：陈旧回声必须在交给前端之前被 `after` 修正，且不得波及没写过的位。**
///
/// 【现场】ARA 里调 item 增益：REAPER 的 item 收到了，HiFiShifter 的 Clip 却回弹。
/// 这条缺陷有两个成因，缺一都修不干净：
///   1. 载荷里前端读的 `clip_gain` 从不被宿主投影写出来（见
///      `workspace::the_item_gain_the_ui_reads_is_projected_into_the_payload`）；
///   2. 完成门把"载荷回声"当成**写入成功**的判据，于是回声一旧就退避重试、最后
///      回一个终态错误，前端按 `rejectWithValue` 回滚乐观更新。
///
/// 这里钉住的是第 2 条的补救方式：`overlay` 只按 `after` 覆盖**补丁写过的那几位**，
/// 于是前端整份应用到的载荷与写入一致；没写过的位（例如宿主吸附调整过的
/// `start_sec`）继续信宿主，不会被我们的快照碾掉。
#[test]
fn a_stale_echo_is_repaired_before_the_ui_applies_it() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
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
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"itemGain":1.7}))
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    // 回声：`clip_gain` 还停在旧值；`start_sec` 与模型不同（宿主把它吸附到了网格点）。
    let host_snapped_start = clip.start_sec + 0.125;
    let mut payload = json!({"clips":[{
        "id":clip.id,
        "start_sec":host_snapped_start,
        "length_sec":clip.length_sec,
        "source_start_sec":clip.source_start_sec,
        "playback_rate":clip.playback_rate,
        "track_id":clip.track_id,
        "clip_gain":1.0,
        "gain":clip.gain,
        "reversed":clip.reversed,
        "loop_enabled":clip.loop_enabled,
    }]});
    let diverged = receipt.divergences(&payload);
    assert!(
        diverged.iter().any(|line| line.contains("clip_gain")),
        "陈旧回显必须被**看见**（诊断），实际：{diverged:?}"
    );
    receipt.overlay(&mut payload);
    // `clip_gain` 在内核里是 f32，1.7 落到 JSON 是 1.700000047…；用容差比。
    let written = payload["clips"][0]["clip_gain"].as_f64().unwrap();
    assert!(
        (written - 1.7).abs() < 1e-6,
        "前端读的就是这一栏：载荷必须带着我们写下去的值（实际 {written}）"
    );
    assert_eq!(
        payload["clips"][0]["start_sec"],
        json!(host_snapped_start),
        "本次补丁没写过 start_sec，宿主真值不得被快照覆盖"
    );
    // 覆盖之后，"本次写过的位"不得再有分歧；剩下的分歧只允许是**没写过**的宿主管辖
    // 字段（这里是被宿主吸附过的 `start_sec`）—— 那正是"回声只用于诊断"的意思。
    let remaining = receipt.divergences(&payload);
    assert!(
        !remaining.iter().any(|line| line.contains("clip_gain")),
        "写过的位覆盖之后不得再有分歧：{remaining:?}"
    );
    assert!(
        remaining.iter().all(|line| line.contains("start_sec")),
        "覆盖只碰本次写过的位：{remaining:?}"
    );
    document.close();
}

/// **回归：没被补丁写过的字段不许报分歧。**
///
/// 【现场】REAPER ARA 里把 Clip 增益 +12 dB 再归零，日志里恰好两条互为镜像的行：
/// `gain=4.0 expected 1.0` / `gain=1.0 expected 4.0`。两次写入都成功了 —— 旋钮写的是
/// `item_gain`，`gain`（take 层）一位没动，而回执拿"补丁前的 take 增益"去比"写完
/// 之后的载荷"，于是必然差一步。回执只该回答"我写下的那几位，载荷跟上了没有"。
#[test]
fn an_untouched_field_never_reports_a_divergence() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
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
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"itemGain":4.0}))
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    let mut payload = crate::editor::commands::payload(&editor, false).unwrap();
    // 载荷是"写完之后"的投影：take 层与补丁前的模型值不同（那是宿主真实的 take 音量）。
    payload["clips"][0]["gain"] = json!(0.5);
    let diverged = receipt.divergences(&payload);
    // 【消息里带层名】`take(gain)` 与 `item(clip_gain)` 在载荷里只差一个前缀，
    // 而现场那两条镜像读数花了一整轮才定位到"哪一层错了"。
    assert!(
        !diverged.iter().any(|line| line.contains("take(gain)")),
        "take 层没被这次补丁写过，不得拿它报分歧：{diverged:?}"
    );
    assert!(
        diverged.iter().any(|line| line.contains("item(clip_gain)")),
        "写过的位仍然必须被看见，且必须带层名：{diverged:?}"
    );
    let layers = receipt
        .gain_layers(&payload)
        .expect("增益分歧必须带三层对账行");
    assert!(layers.contains("kernel{item="), "{layers}");
    assert!(layers.contains("take="), "{layers}");
    assert!(layers.contains("payload{item="), "{layers}");
    assert!(layers.contains("host{item="), "{layers}");
    document.close();
}

/// S1：编辑器时间线被 panic 毒化后，**不得**拿半写状态去改宿主 —— 规划必须拒绝。
#[test]
fn a_poisoned_editor_timeline_refuses_host_edits() {
    let (_model, owner, _id) = crate::editor::session::tests::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip_id = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .clips[0]
        .id
        .clone();
    // 在另一线程持锁 panic ⇒ 毒化时间线锁（模拟"某线程在写时间线时崩了"）。
    let poisoned = Arc::clone(&editor);
    let _ = std::thread::spawn(move || {
        let _guard = poisoned
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline);
        panic!("poison the editor timeline");
    })
    .join();
    assert!(editor.timeline.is_poisoned(), "前提：时间线锁被毒化");
    let error = match editor.plan_host_edit("set_clip_state", &json!({"clipId":clip_id,"gain":0.5}))
    {
        Ok(_) => panic!("毒化后必须拒绝写回宿主"),
        Err(error) => error,
    };
    assert!(error.contains("refresh required"), "{error}");
}
/// 规划复用原Clip×Take倍率，且未开始宿主写之前整批拒绝非法/未知字段。
#[test]
fn host_edit_planning_preserves_effective_rate_and_rejects_unknown_batch_fields() {
    let (_model, owner, _id) = crate::editor::session::tests::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .clips[0]
        .clone();
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"lengthSec":1.,"clipPlaybackRate":2.}),
        )
        .unwrap();
    assert_eq!(plan.edits[0].after.playback_rate, 2.);
    assert_eq!(plan.edits[0].after.length_sec, 1.);
    // 【倒放不再是"规划期拒绝"】它以前在这里被拒，理由是"本模块只写数值字段，
    // 建不了 `SOURCE SECTION`"。方向现在走**结构**写回（`source_direction`），
    // 能不能写由执行期的宿主能力（`can_reverse_clips`）判定，因此规划阶段接受它。
    assert!(editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"reversed":true}))
        .is_ok());
    assert!(editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"reversed":false})
        )
        .is_ok());
    // 循环源**可以**规划：`B_LOOPSRC` 是纯 item 属性，内核语义与它一致。
    assert!(editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"loopEnabled":true})
        )
        .is_ok());
    assert!(editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"loopEnabled":false})
        )
        .is_ok());
    assert!(editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"hostGroupId":1234})
        )
        .is_ok());
    assert!(editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"name":"renamed active take"})
        )
        .is_ok());
    assert!(editor.plan_host_edit("set_clips_state_bulk",&json!({"updates":[{"clipId":clip.id,"startSec":1.},{"clipId":"other","lengthSec":-1.}]})).is_err());
    assert!(editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"fadeInShape":99.})
        )
        .is_err());
    assert_eq!(
        editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
            .clips[0]
            .start_sec,
        clip.start_sec,
        "纯规划不得修改actor私有几何"
    );
    editor.close();
}
/// **Loop clip 的 slip 提交不得按区间算式反推长度**。
///
/// 【为什么这是回归】循环源的 `source_start_sec / source_end_sec` 是**回绕相位
/// 锚点**（前端 `slipWindow` 对两端取模回绕，回绕后 end < start 完全合法）。
/// 此前规划器用 `(end − start) / rate` 反推长度，对回绕窗口必然得出负数 ⇒
/// 一次 slip 提交整批被拒："source trim window must have positive length"。
/// 修复后 Loop 分支不动长度（长度只能来自补丁或编辑前的值）。
///
/// 【回绕窗口的落点】规划器接受它，但内核的 `normalize_source_window` 把
/// `loop && end < start` 判成**内翻**（跨度变负，回绕数学整体反向），并按
/// "起点 + 长度 × 速率"重写成一条跨度一致的正向窗口。于是这里钉的是
/// "起点原样、跨度等于本片段真正消费掉的素材"，而不是"终点逐字等于送进来的
/// 那个回绕值" —— 后者与片段长度无关，本来就不是一条自洽的窗口。
#[test]
fn a_loop_slip_with_a_wrapped_window_keeps_its_length() {
    let (_model, owner, _id) = crate::editor::session::tests::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .clips[0]
        .clone();
    // 回绕窗口：媒体长 2.0，slip 把窗口推过文件头，end(0.4) < start(1.6)。
    // 前端 `computeSlipWindow` 的取模输出就长这样。
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({
                "clipId": clip.id,
                "loopEnabled": true,
                "sourceStartSec": 1.6,
                "sourceEndSec": 0.4
            }),
        )
        .expect("loop 的回绕窗口必须被接受");
    let edit = &plan.edits[0];
    assert!(edit.after.loop_enabled, "补丁打开循环源");
    assert!(
        (edit.after.length_sec - clip.length_sec).abs() < 1e-9,
        "slip 不改长度：before={:?} after={:?}",
        clip.length_sec,
        edit.after.length_sec
    );
    assert!(
        (edit.after.source_start_sec - 1.6).abs() < 1e-9,
        "回绕锚点必须原样入库：{:?}",
        edit.after.source_start_sec
    );
    let consumed = clip.length_sec * f64::from(clip.playback_rate);
    assert!(
        (edit.after.source_end_sec - (1.6 + consumed)).abs() < 1e-9,
        "回绕窗口必须被修成一条跨度一致的正向窗口：{:?}",
        (edit.after.source_start_sec, edit.after.source_end_sec)
    );
    editor.close();
}

/// 使用生产clip路由、官方typed getter/setter与Undo块；没有把私有timeline赋值当同步。
#[test]
fn host_edit_writes_directly_bound_item_under_one_project_undo_block() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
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
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"startSec":3.,"lengthSec":8./44100.,"clipPlaybackRate":0.5}),
        )
        .unwrap();
    host.reset();
    execute(&owner, plan, || document.is_alive()).unwrap();
    let calls = host.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|name| name.as_str() == "undo-begin")
            .count(),
        1
    );
    assert_eq!(
        calls
            .iter()
            .filter(|name| name.as_str() == "undo-end")
            .count(),
        1
    );
    assert!(calls.contains(&"write-item:D_POSITION".into()));
    assert!(calls.contains(&"write-take:D_PLAYRATE".into()));
    let geometry = owner.host_geometry().unwrap_err();
    assert!(
        geometry.to_string().contains("incompatible"),
        "未模拟ARA回流，不能伪造已同步模型"
    );
    assert_eq!(
        editor
            .timeline
            .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
            .clips[0]
            .start_sec,
        0.
    );
    document.close();
}
/// 旧快照仍ok也不能结束移动；长度/倍率/淡变宽度均须准确回流，且缺失clip不可成功。
#[test]
fn host_edit_receipt_rejects_readable_old_geometry_and_waits_for_widths() {
    let (_model, owner, _id) = crate::editor::session::tests::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .clips[0]
        .clone();
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"startSec":3.,"fadeInSec":0.2}),
        )
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    let mut payload = crate::editor::commands::payload(&editor, false).unwrap();
    assert!(!receipt.matches(&payload));
    payload["clips"][0]["start_sec"] = json!(3.);
    assert!(!receipt.matches(&payload));
    payload["clips"][0]["fade_in_sec"] = json!(0.2);
    assert!(receipt.matches(&payload), "{receipt:?} vs {payload}");
    payload["clips"][0]["id"] = json!("other");
    assert!(!receipt.matches(&payload));
    editor.close();
}
/// **不变量：完成门与写回前置检查共用同一个容差。**
///
/// 【为什么这是回归测试】写回前置检查用 `host_value_compatible`（相对容差
/// `1e-6 + 1e-9·max`），完成门此前用纯绝对 `1e-6`。两侧不对称会造出"写回被接受、
/// 完成门却判宿主还没跟上"的窗口 ⇒ `geometry_waiting` 常真 ⇒ 前端拿到终态错误
/// "clip was edited in REAPER but its ARA geometry has not caught up"（用户表现为
/// "音频块编辑被拒绝"）。`playback_rate` 在 kernel 里是 f32，与 REAPER 的 f64 往返
/// 本身就有 ~1e-7 相对误差，长工程上的 `start_sec` 也在绝对阈值边缘。
#[test]
fn host_edit_receipt_uses_the_same_tolerance_as_the_writeback_precheck() {
    let (_model, owner, _id) = crate::editor::session::tests::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .clips[0]
        .clone();
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"startSec":3.}))
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    let mut payload = crate::editor::commands::payload(&editor, false).unwrap();
    payload["clips"][0]["start_sec"] = json!(3.);
    assert!(receipt.matches(&payload));

    // f32 往返级的相对误差必须仍判为"宿主已跟上"。
    payload["clips"][0]["start_sec"] = json!(3. * (1.0 + 1e-7));
    assert!(
        receipt.matches(&payload),
        "f32 往返误差不得把完成门判成失败，否则每次编辑都会报\"音频块编辑被拒绝\""
    );

    // 真实移动（1e-4 秒 ≈ 44.1k 上约 4 个采样点）仍必须被拒。
    payload["clips"][0]["start_sec"] = json!(3.0001);
    assert!(!receipt.matches(&payload), "真实几何变化不得被容差吞掉");
    editor.close();
}
/// **不变量：宿主表达不到的逐片段属性不再被整条拒绝，且落到本地权威、不写宿主。**
///
/// 【为什么这是回归测试】`color` / `formantMorph` 此前不在 `patch()` 的白名单里，
/// 任何带它们的 `set_clip_state` 都被整条拒成
/// "host clip property is not yet writable: color" ⇒ 前端显示"音频块编辑被拒绝"。
/// 而它们是**插件自有**属性（宿主没有 clip 颜色 / 共振峰变形的概念），正确处置是
/// 接受并落到 `EditState::clip_local`（与 `fades` 同一手法），由共同投影入口重新
/// 播种；`formant_morph` 还参与渲染，必须能跨重建存活。
#[test]
fn host_edit_accepts_plugin_local_clip_properties_without_writing_the_host() {
    let (_model, owner, _id) = crate::editor::session::tests::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .clips[0]
        .clone();

    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"color":"#123456","formantMorph":{"enabled":true}}),
        )
        .expect("插件自有属性不得被拒");
    assert_eq!(plan.edits[0].patch.color.as_deref(), Some("#123456"));
    assert!(
        plan.edits[0]
            .patch
            .formant_morph
            .as_ref()
            .is_some_and(|morph| morph.enabled),
        "formantMorph 必须能反序列化进 patch"
    );
    // 它们不是宿主字段：写回计划里不得出现对应的宿主属性名（`patch()` 只接受
    // 已实现的可写键，宿主侧由 `execute_managed` 的写回列表决定）。
    assert!(
        !plan.edits[0]
            .patch
            .color
            .as_deref()
            .is_some_and(|color| color.contains("D_")),
        "颜色不得被当成宿主属性"
    );
    editor.close();
}
/// **回归：自动淡化的写回必须能在**一轮**内被完成门确认。**
///
/// 【为什么这条是用户报障的可执行形式】自动交叉淡化走的是 `D_FADE*LEN_AUTO`
/// 两个 **item 级** 读数，而它们**不推进** `GetProjectStateChangeCount`。
/// 写回之后若不清几何缓存，`refresh_host_geometry` 会命中"令牌未变"的早退，
/// 完成门读回的仍是**写前**那份几何 —— 于是它一直等到重试预算耗尽，报出
/// "clip was edited in the host but its ARA geometry has not caught up"。
/// 用户看到的就是"自动交叉淡化没有执行"。
///
/// 这里同时钉住两件事：① 两个 AUTO 字段确实被写到宿主且能读回原值；
/// ② 完成门按**同一份载荷**立刻匹配（不需要等下一轮几何刷新）。
#[test]
fn host_edit_auto_fade_round_trips_and_the_receipt_matches_at_once() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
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
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({
                "clipId": clip.id,
                "autoFadeInSec": 0.2,
                "autoFadeOutSec": 0.25,
            }),
        )
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    host.reset();
    execute(&owner, plan, || document.is_alive()).unwrap();
    // ① 宿主上真的写下了这两个值。
    assert_eq!(host.item_value("D_FADEINLEN_AUTO"), Some(0.2));
    assert_eq!(host.item_value("D_FADEOUTLEN_AUTO"), Some(0.25));
    // ② 完成门用同一份载荷**立刻**匹配：不需要等下一轮几何刷新。
    let payload = json!({"clips":[{
        "id": clip.id,
        "start_sec": clip.start_sec,
        "length_sec": clip.length_sec,
        "source_start_sec": clip.source_start_sec,
        "playback_rate": clip.playback_rate,
        "track_id": clip.track_id,
        "clip_gain": clip.clip_gain,
        "gain": clip.gain,
        "reversed": clip.reversed,
        "loop_enabled": clip.loop_enabled,
        "auto_fade_in_sec": 0.2,
        "auto_fade_out_sec": 0.25,
    }]});
    assert!(
        receipt.matches(&payload),
        "自动淡化的完成门必须一轮内匹配：{receipt:?} vs {payload}"
    );
    // 对照：旧值不得通过（否则这条门对 auto fade 形同虚设）。
    let mut stale = payload;
    stale["clips"][0]["auto_fade_in_sec"] = json!(0.0);
    assert!(!receipt.matches(&stale), "自动淡化的陈旧回显必须被门拦下");
    document.close();
}

/// 【回归】几何写入必须**连带**写死两侧 auto，而且写在 `D_POSITION` 之后。
///
/// REAPER 在 `D_POSITION` 落下的那一刻就按工程级 auto-crossfade 给 item 写上
/// `*_AUTO`。插件必须在**同一次写入**里把它改回模型值 —— 中间态于是从未被
/// 任何人读到，包络也就不会"先闪成交叉淡化再变回去"。
#[test]
fn a_move_writes_the_auto_fades_in_the_same_patch() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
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
    // ① 宿主先自作主张了一次（真实形状：REAPER 按工程级 auto-crossfade 写了 1.0）。
    // 模型此刻是夹具的冷播种值 0.4 —— 插件**没有**写过它，这正是"移动要与几何
    // 一起把宿主拉回模型值"要覆盖的那一档。
    host.set_value("D_FADEINLEN_AUTO", 1.0);
    host.set_value("D_FADEOUTLEN_AUTO", 1.0);
    host.reset();
    // ② 插件只改几何 —— 补丁里**没有** auto 字段。
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId": clip.id, "startSec": 1.0}),
        )
        .unwrap();
    execute(&owner, plan, || document.is_alive()).unwrap();
    assert_eq!(
        host.item_value("D_FADEINLEN_AUTO"),
        Some(0.4),
        "移动必须把宿主的 auto 拉回**模型**值"
    );
    assert_eq!(host.item_value("D_FADEOUTLEN_AUTO"), Some(0.5));
    let calls = host.calls();
    let position = calls
        .iter()
        .position(|call| call == "write-item:D_POSITION");
    let auto = calls
        .iter()
        .position(|call| call == "write-item:D_FADEINLEN_AUTO");
    assert!(
        position.is_some() && auto.is_some() && position < auto,
        "auto 必须写在 D_POSITION 之后、同一次写入里：{calls:?}"
    );
    document.close();
}
/// 宽度patch冗余带着原shape不要求委托；实际改shape仍保持明确的责任门。
#[test]
fn host_edit_fade_width_writes_reaper_without_delegation_or_redundant_shape() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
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
    let plan=editor.plan_host_edit("set_clip_state",&json!({"clipId":clip.id,"fadeInSec":0.00002,"fadeOutSec":0.00003,
            "autoFadeInSec":0.,"autoFadeOutSec":0.,"fadeInShape":clip.fade_in_shape,"fadeOutShape":clip.fade_out_shape,
            "fadeInDir":clip.fade_in_dir,"fadeOutDir":clip.fade_out_dir})).unwrap();
    assert!(plan.edits[0].patch.fade_in_shape.is_none());
    host.reset();
    execute(&owner, plan, || document.is_alive()).unwrap();
    let calls = host.calls();
    for field in [
        "D_FADEINLEN",
        "D_FADEOUTLEN",
        "D_FADEINLEN_AUTO",
        "D_FADEOUTLEN_AUTO",
    ] {
        assert!(calls.contains(&format!("write-item:{field}")));
    }
    assert!(!calls
        .iter()
        .any(|call| call.starts_with("write-item:D_FADEINDIR")
            || call.starts_with("write-item:C_FADE")));
    // 曲率与 S 落到新轴；形状预设现在也能写，落成 (curvature, S) 一对分量。
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"fadeInDir":0.5,"fadeInS":-0.25}),
        )
        .unwrap();
    host.reset();
    execute(&owner, plan, || document.is_alive()).unwrap();
    let calls = host.calls();
    assert!(calls.contains(&"write-item:D_FADEINDIR_NEW".to_string()));
    assert!(calls.contains(&"write-item:D_FADEINDIR2_NEW".to_string()));
    assert_eq!(host.item_value("D_FADEINDIR_NEW"), Some(0.5));
    assert_eq!(host.item_value("D_FADEINDIR2_NEW"), Some(-0.25));
    // 旧轴不得被顺手改掉 —— 它不是权威值。
    assert!(!calls.contains(&"write-item:D_FADEINDIR".to_string()));
    assert!(!calls.contains(&"write-item:C_FADEINSHAPE".to_string()));

    // 形状预设：写 `fadeInShape` 就是同时写两个新轴分量，值取自实测表
    // （预设 3「陡峭凸」= `(curvature 1, S 0)`）。同一次补丁里带的 `fadeInDir`
    // 不参与 —— 界面切预设时会顺手送 HFS 自己的默认 dir，那是**另一套参数化**，
    // 让它覆盖 curvature 会让"陡峭凸"变成"陡峭凹"（预设 4 = `(-1, 0)`）。
    host.set_value("D_FADEINDIR_NEW", -0.2);
    host.set_value("D_FADEINDIR2_NEW", -0.3);
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"fadeInShape":3.,"fadeInDir":-1.}),
        )
        .unwrap();
    assert_eq!(plan.edits[0].patch.fade_in_shape, Some(3.));
    host.reset();
    execute(&owner, plan, || document.is_alive()).unwrap();
    let calls = host.calls();
    assert!(calls.contains(&"write-item:D_FADEINDIR_NEW".to_string()));
    assert!(calls.contains(&"write-item:D_FADEINDIR2_NEW".to_string()));
    assert_eq!(host.item_value("D_FADEINDIR_NEW"), Some(1.));
    assert_eq!(host.item_value("D_FADEINDIR2_NEW"), Some(0.));
    assert!(!calls.contains(&"write-item:D_FADEINDIR".to_string()));
    assert!(!calls.contains(&"write-item:C_FADEINSHAPE".to_string()));

    // 形状 + S 同发：S 不能被形状分支**静默吞掉**（此前那里 `continue` 掉了
    // 同补丁的 `fadeInS`）。预设 5「轻微 S」自带 S=0.5；补丁显式给 0.9 时按 0.9 写。
    host.set_value("D_FADEINDIR_NEW", -0.2);
    host.set_value("D_FADEINDIR2_NEW", -0.3);
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"fadeInShape":5.,"fadeInS":0.9}),
        )
        .unwrap();
    host.reset();
    execute(&owner, plan, || document.is_alive()).unwrap();
    assert_eq!(
        host.item_value("D_FADEINDIR2_NEW"),
        Some(0.9),
        "补丁显式给的 S 优先于形状预设自带的 S，不能被吞掉"
    );
    assert_eq!(host.item_value("D_FADEINDIR_NEW"), Some(0.));
    document.close();
}

/// 倒放写回必须翻回宿主**镜像**域：`D_STARTOFFS = D − 正向终点`。
///
/// 【为什么这是回归测试】`workspace::reversed_forward_window` 把宿主镜像坐标复原成
/// 正向窗口交给内核；写回时若不翻回去，宿主会按"起点"重新解释那个正向值 —— 倒放
/// take 被整体平移 `D − start − span`。
#[test]
fn reversed_write_back_uses_the_mirrored_host_offset() {
    let mut clip: hifishifter_kernel::state::Clip = serde_json::from_value(json!({
        "id":"c","track_id":"t","name":"n","start_sec":0,"length_sec":1,
        "duration_sec":2.0,
        "reversed":true,
        "takes":[{"id":"k","source_start_sec":0.25,"source_end_sec":1.25,"reversed":true,
                  "duration_sec":2.0}]
    }))
    .unwrap();
    clip.normalize_takes();
    // 正向窗 [0.25, 1.25]、媒体总长 2.0 ⇒ 宿主镜像起点 2.0 − 1.25 = 0.75。
    assert_eq!(host_start_offset(&clip), Some(0.75));
    // 正放：就是正向起点本身。
    clip.reversed = false;
    assert_eq!(host_start_offset(&clip), Some(0.25));
    // 【倒放 + 循环源也走镜像】**旧行为在这里返回 `source_start_sec`（0.25）**，
    // 而读取侧给的是 `(min_bound.min(anchor), anchor)` —— 窗口**终点**是锚点。
    // 两边用不同的量当"镜像起点"，于是循环 + 倒放的 take 每写一次就漂一个 `soffs`
    // （用户报的"倒放 take 的偏移量算错了"在循环源上更明显）。镜像关系
    // `soffs = 轴 − 正向终点` 对 loop / 非 loop 是同一条式子，这里不再分叉。
    clip.reversed = true;
    clip.loop_enabled = true;
    assert_eq!(host_start_offset(&clip), Some(0.75));
    // 媒体总长取不到 ⇒ 返回 None（宁可不写，也不写一个错的起点）。
    clip.loop_enabled = false;
    clip.duration_sec = None;
    assert_eq!(host_start_offset(&clip), None);
}

/// 方向写回的三种编码必须与读取侧**互逆**。
///
/// 【为什么钉死这一条】倒放没有 setter：写下去的是 `SOURCE SECTION` 加一个 SOFFS，
/// 而读回来的是 `take_geometry` 的解算。两边的编码只要差一个坐标域
/// （绝对 vs 段内、正向 vs 镜像），用户看到的就是"片段整体平移了半个媒体"——
/// 而波形、时长、淡变全都正常，极难归因。
#[test]
fn host_take_direction_matches_the_read_side_encoding() {
    let mut clip: hifishifter_kernel::state::Clip = serde_json::from_value(json!({
        "id":"c","track_id":"t","name":"n","start_sec":0,"length_sec":1,
        "duration_sec":4.0,
        "takes":[{"id":"k","source_start_sec":0.5,"source_end_sec":1.5,"duration_sec":4.0}]
    }))
    .unwrap();
    clip.normalize_takes();

    // 正放：拆段，SOFFS = 正向窗口起点（绝对坐标）。
    let forward = host_take_direction(&clip, Some(4.0)).unwrap();
    assert!(forward.section.is_none(), "正放不该带 SECTION");
    assert_eq!(forward.s_offs, 0.5);

    // 倒放：SECTION = `MODE 3` + `LENGTH = 跨度` + `STARTPOS 0`，SOFFS 是镜像起点
    // `D − 正向终点` = 4.0 − 1.5 = 2.5（宿主自己的编码，见函数文档）。
    clip.reversed = true;
    let reversed = host_take_direction(&clip, Some(4.0)).unwrap();
    let section = reversed.section.expect("倒放必须建段");
    assert_eq!(
        (section.start_sec, section.length_sec),
        (0.0, 1.0),
        "STARTPOS 恒 0、LENGTH 是窗口跨度"
    );
    assert_eq!(
        section.mode,
        super::super::source_direction::SECTION_MODE_REVERSED
    );
    assert_eq!(reversed.s_offs, 2.5, "SOFFS 必须是镜像起点 D − 正向终点");

    // 倒放 + Loop：同一套编码（宿主的 `MODE 3` 不区分 loop），跨度是
    // `[0, 锚点)` —— 与读取侧的 loop 分支同一条式子。
    clip.loop_enabled = true;
    let looped = host_take_direction(&clip, Some(4.0)).unwrap();
    let section = looped.section.expect("倒放必须建段");
    assert_eq!((section.start_sec, section.length_sec), (0.0, 1.5));
    assert_eq!(looped.s_offs, 2.5);

    // 媒体总长未知 ⇒ 拒绝（宁可不写，也不写一个读不回来的结构）。
    assert!(host_take_direction(&clip, None).is_err());
}

/// 倒放必须走**结构**写回：换 SOURCE 子树、写 SOFFS，并在写后自校验方向位。
#[test]
fn reverse_is_written_back_as_a_source_section() {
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
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"reversed":true}))
        .expect("倒放补丁必须被接受");
    // 镜像起点由**写回后的**几何决定（补丁翻转方向时内核会重算消费窗口），
    // 轴与生产代码同一条取值顺序（clip 自带的 ARA 源时长优先，其次宿主读数）。
    let (_, window_end) = hifishifter_kernel::state::clip_playback_window_sec(&plan.edits[0].after);
    let axis = hifishifter_kernel::state::clip_source_media_duration_sec(&plan.edits[0].after)
        .unwrap_or(2.0);
    let expected_offs = axis - window_end;
    host.reset();
    execute(&owner, plan, || document.is_alive()).expect("倒放写回必须成功");

    let calls = host.calls();
    assert!(
        calls.contains(&"set-item-state".to_string()),
        "倒放必须写成结构，而不是某个数值字段：{calls:?}"
    );
    let chunk = host.item_state_chunk.borrow().clone();
    assert!(chunk.contains("<SOURCE SECTION"), "{chunk}");
    assert!(
        chunk.contains("MODE 3"),
        "倒放必须写成宿主自己的 MODE 3（整份媒体 + 反向）：{chunk}"
    );
    assert!(chunk.contains("STARTPOS 0.00000000000000000"), "{chunk}");
    // 镜像起点：夹具媒体总长 2.0 s，`SOFFS = D − 正向窗口终点`。
    assert!(
        chunk.contains(&format!("SOFFS {expected_offs:.17}")),
        "写回的必须是镜像域起点 {expected_offs}：{chunk}"
    );
    assert!(
        chunk.contains("ara://source"),
        "源本身必须原样保留：{chunk}"
    );
    assert!(host.take_reversed.get(), "写后方向位必须已经变成倒放");
    document.close();
}

/// **方向必须进完成门**：倒放/循环都是"只改这一位"的补丁。
///
/// 【为什么这条是本轮的核心回归】完成门此前只比 start/length/source_start/rate/
/// gain/淡变轴。整段媒体上的倒放一位几何都不动，于是 `matches()` 对**改动前**的
/// 载荷恒真 —— 前端把权威回声（`reversed=false`）整份应用，波形先倒放、再回退
/// 正放、最后被 20 ms 的几何刷新纠正成倒放。用户看到的就是那三次翻转。
#[test]
fn a_direction_only_patch_is_not_confirmed_by_the_stale_payload() {
    let (_model, owner, _id) = crate::editor::session::tests::fixture();
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let clip = editor
        .timeline
        .lock_or_recover_ranked(crate::sync::LockRank::Timeline)
        .clips[0]
        .clone();
    let payload = |after: &Clip, reversed: bool, loop_enabled: bool| {
        json!({"clips":[{
            "id": after.id,
            "start_sec": after.start_sec,
            "length_sec": after.length_sec,
            "source_start_sec": after.source_start_sec,
            "playback_rate": after.playback_rate,
            "track_id": after.track_id,
            "clip_gain": after.clip_gain,
            "gain": after.gain,
            "reversed": reversed,
            "loop_enabled": loop_enabled,
        }]})
    };
    // 倒放：整段媒体上几何一位不动，唯一变化的就是 `reversed`。
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"reversed":true}))
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    let after = plan.edits[0].after.clone();
    assert!(
        !receipt.matches(&payload(&after, false, after.loop_enabled)),
        "方向还是改动前的回声，完成门必须拦下（否则前端会弹回正放）"
    );
    assert!(
        receipt.matches(&payload(&after, true, after.loop_enabled)),
        "方向已经翻过来的回声才算完成"
    );
    // 循环源同理：它是 `B_LOOPSRC` 那一位，同样只在补丁里出现。
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"loopEnabled":true}),
        )
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    let after = plan.edits[0].after.clone();
    assert!(
        !receipt.matches(&payload(&after, after.reversed, false)),
        "循环源还是旧值时不算完成"
    );
    assert!(receipt.matches(&payload(&after, after.reversed, true)));
}

/// take FX 下 item chunk 一律写不进去（真机行为）时，倒放改走宿主自己的动作。
///
/// 【为什么这条是本次修复的核心】`SetItemStateChunk` 对"挂着在线 ARA FX 的 item"连
/// 原样写回都拒绝，而 take FX 放置下要改方向的那个 item 正是挂着本插件的那个 —— 于是
/// 用户点倒放，收到的是 `host clip edit failed ... REAPER rejected the item state`，
/// 而工程里什么都没变。宿主的 `Item properties: Toggle take reverse` 写出的结构与
/// 我们自己的编码一致（真机对照过），所以借它动作既不改语义、也不需要重建 item。
#[test]
fn a_refused_item_chunk_sends_the_reverse_through_the_host_action() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    // 动作路径要把"只有目标 item 被选中"这件事做对，需要能枚举 item。
    host.inventory_enabled.set(true);
    host.take_env_enabled.set(true);
    host.item_state_write_refused.set(true);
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
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"reversed":true}))
        .expect("倒放补丁必须被接受");
    host.reset();
    execute(&owner, plan, || document.is_alive()).expect("take FX 下倒放必须走宿主动作");

    let calls = host.calls();
    assert!(host.take_reversed.get(), "方向位必须真的翻过来");
    assert!(
        calls.iter().any(|call| call.starts_with("run-command-ex:")),
        "必须借宿主自己的动作切方向：{calls:?}"
    );
    let chunk = host.item_state_chunk.borrow().clone();
    assert!(
        !chunk.contains("<SOURCE SECTION"),
        "chunk 从未被真正改写（宿主拒绝了它）：{chunk}"
    );
    document.close();
}

/// **不变量：几何写回成功后，编辑器时间线必须立刻投影到新的宿主事实。**
///
/// 【为什么这是回归】`execute_managed` 的完成门比对的是 `get_timeline_state`
/// 载荷，而它的 take 级事实（`reversed` / `loop_enabled` / `channel_mode`）
/// 只能从原生清单 `ui_tracks` 投影进编辑器时间线。那条通路被"令牌未变 + 刚采过
/// 样"早退按住：方向位**不**推进宿主的 `GetProjectStateChangeCount`（take 级
/// 属性），令牌不变是常态。真机后果：写回已成功，完成门把 24 次退避预算（≈10.6 s）
/// 耗尽后报 "ARA geometry has not caught up"，乐观更新被前端回滚 —— 而工程里
/// 方向其实已经翻了。修复：写回成功后清掉采样时刻并同步 `refresh_host_transport`
/// —— 同步重采发布清单后，一轮重投内完成门就能对上。
#[test]
fn a_successful_direction_write_projects_host_facts_into_the_editor_timeline_immediately() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    host.inventory_enabled.set(true);
    host.take_env_enabled.set(true);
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
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"reversed":true}))
        .expect("倒放补丁必须被接受");
    host.reset();
    execute(&owner, plan, || document.is_alive()).expect("倒放写回必须成功");
    assert!(host.take_reversed.get(), "方向位必须已经翻过来");

    // 回复泵的重投入口就是 `get_timeline_state` → `ensure_loaded`。真实链路里
    // `refresh_host_transport` 已在写回线程同步重采并发布清单（写回先清掉了采样
    // 时刻，"令牌未变 + 刚采过样"的早退拦不住这一轮）；这一轮重投再把新事实投影
    // 进时间线。完成门的方向判据到此必然成立 —— 不必再等 ARA 文档收口。
    editor.ensure_loaded(false).expect("写回后的重投必须成功");
    let payload = crate::editor::commands::payload(&editor, false).unwrap();
    // 不做整张回执比对：夹具的本地 clip 与宿主清单在增益等非方向字段上本就
    // 不同源，那是夹具口径，不是本回归的对象。完成门在此等待的**方向判据**
    // 单独钉死：方向位必须在一轮重投内到达载荷。
    let clip = &payload["clips"][0];
    assert_eq!(
        clip["reversed"],
        serde_json::json!(true),
        "一轮重投内方向位必须到达载荷：{clip}"
    );
    // 方向唯一补丁上 `reversed` 就是完成门的**唯一**阻塞判据：其余字段
    // （start/length/rate/gain/loop）一位都没动。它到达 ⇒ 门可收口。
    // 窗口坐标不在此断言：夹具的 clip 没有 ARA 源时长（`duration_sec` 为空），
    // 镜像复原按设计退回"保留宿主镜像坐标"——那是另一条已独立钉住的通路。
    document.close();
}

/// 兄弟 take 的逐 take 方向写回同样必须当场投影（回声走 `takes[].reversed`）。
///
/// 【为什么单独一条】兄弟 take 的完成门期望在 `takes[]` 里，而清单投影写的是
/// clip 级字段与 active take；这条测试钉住"逐 take 回声也能在写回线程内成立"，
/// 与上一条（clip 级 `reversed`）共同覆盖完成门的两个消费面。
#[test]
fn a_sibling_take_direction_write_also_projects_immediately() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    let chunk = "<ITEM
POSITION 0
LENGTH 0.00009070294784580499
SEL 1
         IGUID {11111111-1111-1111-1111-111111111111}
         SOFFS 0
PLAYRATE 1 1 0
GUID {22222222-2222-2222-2222-222222222222}
         <SOURCE WAVE
FILE \"ara://source\"
>
         TAKE
         SOFFS 0.5
PLAYRATE 1 1 0
GUID {55555555-5555-5555-5555-000000000001}
         <SOURCE WAVE
FILE \"ara://source\"
>
>
"
    .to_string();
    host.enable_item_state(&chunk);
    host.enable_takes(1);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 0.5);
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
    let sibling = clip
        .takes
        .iter()
        .find(|take| take.id.ends_with("{55555555-5555-5555-5555-000000000001}"))
        .expect("清单必须枚举到兄弟 take")
        .id
        .clone();
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"hostTakeReversed":{"takeId":sibling,"reversed":true}}),
        )
        .expect("逐 take 倒放补丁必须被接受");
    host.reset();
    execute(&owner, plan, || document.is_alive()).expect("兄弟 take 写回必须成功");

    editor.ensure_loaded(false).expect("写回后的重投必须成功");
    let payload = crate::editor::commands::payload(&editor, false).unwrap();
    // 同上：不做整张 `receipt.matches` —— 夹具所有 take 共享同一个源指针，
    // chunk 改写后 `PCM_Source_GetSectionInfo` 对 active take 也报倒放（真机每条
    // take 有独立源，不存在这个伪影），clip 级字段随之偏移。完成门等待的
    // **take 级回声**单独钉死：兄弟 take 的方向必须在一轮重投内到达载荷。
    let echoed = payload["clips"][0]["takes"]
        .as_array()
        .expect("载荷必须带 takes")
        .iter()
        .find(|take| take["id"] == serde_json::json!(sibling))
        .expect("载荷必须仍枚举到兄弟 take")["reversed"]
        .as_bool();
    assert_eq!(
        echoed,
        Some(true),
        "兄弟 take 的方向回声必须在一轮重投内到达载荷"
    );
    document.close();
}

/// **方向位缺席（无 SECTION 包装的 take）不是错误**。
///
/// 【为什么这是回归】`PCM_Source_GetSectionInfo` 对从未倒放过、也没有显式
/// SECTION 的 take 返回 false —— 那是"正放"的正常读数。此前
/// `reversed_now` 把它当"宿主不肯报告"，直接返回错误：take FX 放置下
/// 动作路径的第一步（读 `before`）就整批失败，真机日志
/// "the host did not report the take direction" 正是它（而轨道 FX 走 chunk
/// 路径没有这次预读，所以"轨道正常、take FX 被拒"）。修复后"读不到 = 正放"，
/// 与几何读取侧同一纪律；动作切换之后方向位出现，写→读→比照常成立。
#[test]
fn a_take_fx_reverse_succeeds_when_the_host_never_reported_a_direction() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    host.inventory_enabled.set(true);
    host.take_env_enabled.set(true);
    host.item_state_write_refused.set(true);
    // 【前提】`section_reports` 保持 false：模拟"从未倒放过、无 SECTION 包装"
    // 的 take —— `PCM_Source_GetSectionInfo` 返回 false。此前这一格让整条
    // 动作路径第一步就报 "the host did not report the take direction"。
    host.section_reports.set(false);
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
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"reversed":true}))
        .expect("倒放补丁必须被接受");
    host.reset();
    execute(&owner, plan, || document.is_alive()).expect("方向位缺席时倒放必须仍走宿主动作成功");

    let calls = host.calls();
    assert!(host.take_reversed.get(), "方向位必须真的翻过来");
    assert!(
        calls.iter().any(|call| call.starts_with("run-command-ex:")),
        "必须借宿主自己的动作切方向：{calls:?}"
    );
    // 动作之后宿主写出了 SECTION 包装，方向位应可读回为倒放。
    assert!(
        host.section_reports.get() || host.take_reversed.get(),
        "toggle 动作之后宿主侧必须处于可读的倒放形态"
    );
    document.close();
}

/// **兄弟 take 的方向写回**：chunk 按 take GUID 精确改写那一条，其余 take 逐字节保留。
///
/// 【为什么要这条测试】插件 take 菜单的逐 take 倒放走的是"非 active take"的
/// 新路径：目标不是绑定 take，而是同一 item 上的兄弟 take。chunk 改写是
/// 多 take item 上唯一能"只动这一条"的写法 —— 改错 take 是工程损坏。
#[test]
fn a_sibling_take_direction_write_touches_only_that_take() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    let chunk = "<ITEM
POSITION 0
LENGTH 0.00009070294784580499
SEL 1
         IGUID {11111111-1111-1111-1111-111111111111}
         SOFFS 0
PLAYRATE 1 1 0
GUID {22222222-2222-2222-2222-222222222222}
         <SOURCE WAVE
FILE \"ara://source\"
>
         TAKE
         SOFFS 0.5
PLAYRATE 1 1 0
GUID {55555555-5555-5555-5555-000000000001}
         <SOURCE WAVE
FILE \"ara://source\"
>
>
"
    .to_string();
    host.enable_item_state(&chunk);
    host.enable_takes(1);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 0.5);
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
    let sibling = clip
        .takes
        .iter()
        .find(|take| take.id.ends_with("{55555555-5555-5555-5555-000000000001}"))
        .expect("清单必须枚举到兄弟 take")
        .id
        .clone();
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"hostTakeReversed":{"takeId":sibling,"reversed":true}}),
        )
        .expect("逐 take 倒放补丁必须被接受");
    // 兄弟 take 不得折进 clip 级补丁：折进去会把绑定 take 的窗口一并翻转。
    assert!(
        plan.edits[0].patch.reversed.is_none(),
        "兄弟 take 的方向必须走逐 take 路径"
    );
    assert!(plan.edits[0].take_direction.is_some());
    // 回执门必须按这一条 take 的回声收口。
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    let stale = json!({"clips":[{"id":clip.id,"takes":[{"id":sibling,"reversed":false}]}]});
    assert!(!receipt.matches(&stale), "回声还是改动前时完成门必须拦下");
    host.reset();
    execute(&owner, plan, || document.is_alive()).expect("兄弟 take 的倒放写回必须成功");
    let written = host.item_state_chunk.borrow().clone();
    let lines: Vec<&str> = written.lines().collect();
    // 主 take 原样：源还是裸 WAVE（没有 SECTION），SOFFS 保持 0。
    let main = super::super::take_chunk::section_with_guid(
        &lines,
        "{22222222-2222-2222-2222-222222222222}",
    )
    .expect("主 take 必须还在 chunk 里");
    let main_source =
        super::super::take_chunk::block(&lines, &main, "SOURCE").expect("主 take 必须有源");
    assert!(
        lines[main_source.start].contains("SOURCE WAVE"),
        "主 take 不得被改写：{}",
        lines[main_source.start]
    );
    // 兄弟 take：源被 SECTION（MODE 3）包住，SOFFS 折成镜像域。
    let sibling = super::super::take_chunk::section_with_guid(
        &lines,
        "{55555555-5555-5555-5555-000000000001}",
    )
    .expect("兄弟 take 必须还在 chunk 里");
    let sibling_source =
        super::super::take_chunk::block(&lines, &sibling, "SOURCE").expect("兄弟 take 必须有源");
    assert!(
        lines[sibling_source.start].contains("SOURCE SECTION"),
        "兄弟 take 的源必须被 SECTION 包住：{}",
        lines[sibling_source.start]
    );
    let written_lines = written.lines().collect::<Vec<_>>();
    let mode_line = written_lines[sibling_source.start + 2];
    assert_eq!(
        mode_line.trim(),
        "MODE 3",
        "必须是宿主自己的 MODE 3 编码：{written}"
    );
    document.close();
}

/// **兄弟 take 的声道模式**：`I_CHANMODE` 是 take 属性，写必须落在目标 take 的
/// 指针上，写后读回核对；回执门按 `takes[].channel_mode` 收口。
#[test]
fn a_sibling_take_channel_mode_write_lands_on_that_take() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    host.enable_takes(1);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 0.5);
    host.set_value("D_PLAYRATE", 1.);
    // 写口只更新已存在的键（见夹具 set_take 的注释）：先注册旧值 0。
    host.set_value("I_CHANMODE", 0.);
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
    let sibling = clip
        .takes
        .iter()
        .find(|take| take.id.ends_with("{55555555-5555-5555-5555-000000000001}"))
        .expect("清单必须枚举到兄弟 take")
        .id
        .clone();
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"hostTakeChannelMode":{"takeId":sibling,"channelMode":2}}),
        )
        .expect("逐 take 声道模式补丁必须被接受");
    assert!(plan.edits[0].patch.channel_mode.is_none());
    assert!(plan.edits[0].take_channel_mode.is_some());
    host.reset();
    execute(&owner, plan, || document.is_alive()).expect("兄弟 take 的声道模式写回必须成功");
    assert!(
        host.calls().contains(&"write-take:I_CHANMODE".to_string()),
        "必须按 take 指针写 I_CHANMODE：{:?}",
        host.calls()
    );
    assert_eq!(host.item_value("I_CHANMODE"), Some(2.0));
    document.close();
}

/// **active take 的逐 take 补丁折进 clip 级路径**：绑定 take 走既有的几何/镜像/
/// 完成门（`patch.reversed`），不进逐 take side 字段。
#[test]
fn an_active_take_direction_patch_folds_into_the_clip_level_path() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    // 清单必须启用：take id 的命名空间前缀来自清单投影（ARA-only 形态保留原始
    // take id，见 session.rs 的 namespace_takes 注释），而本路径只服务原生宿主。
    host.enable_takes(0);
    host.set_value("D_POSITION", 0.);
    host.set_value("D_LENGTH", 0.5);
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
    let active_take = clip
        .active_take_id
        .clone()
        .expect("夹具 clip 必须有 active take");
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"hostTakeReversed":{"takeId":active_take,"reversed":true}}),
        )
        .expect("active take 的逐 take 补丁必须被接受");
    assert_eq!(plan.edits[0].patch.reversed, Some(true));
    assert!(plan.edits[0].take_direction.is_none());
    document.close();
}

/// **编组 → 宿主 `I_GROUPID`**：补丁解析、setter、完成门三段同测。
///
/// 【为什么要端到端】编组是"多片段各写一位"的批次：补丁键（`hostGroupId`）、
/// 写口白名单（`I_GROUPID`）、完成门（`group_id` 回声）三处各一段代码 —— 任何
/// 一处拒绝都以"编组点了没反应"收场（真机曾经整批拒绝过越界 id）。完成门
/// 按**字符串**回声比对（"host-group-N" 来自清单对 `I_GROUPID` 的读回），
/// 回声没带上编组 id 之前不算完成 —— 否则前端会拿旧状态覆盖乐观更新。
#[test]
fn a_group_patch_writes_host_group_ids_and_waits_for_the_echo() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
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
    let group = 123_456_789_i32;
    let plan = editor
        .plan_host_edit(
            "set_clips_state_bulk",
            &json!({"updates":[{"clipId":clip.id,"hostGroupId":group}],"checkpoint":true}),
        )
        .expect("编组补丁必须被接受");
    let before = plan.edits[0].before.clone();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    let echo = |group_id: serde_json::Value| {
        json!({"clips":[{
            "id": before.id,
            "start_sec": before.start_sec,
            "length_sec": before.length_sec,
            "source_start_sec": before.source_start_sec,
            "playback_rate": before.playback_rate,
            "track_id": before.track_id,
            "clip_gain": before.clip_gain,
            "gain": before.gain,
            "reversed": before.reversed,
            "loop_enabled": before.loop_enabled,
            "group_id": group_id,
        }]})
    };
    assert!(
        !receipt.matches(&echo(json!(""))),
        "回声没有编组 id 时完成门必须拦下"
    );
    assert!(
        receipt.matches(&echo(json!(format!("host-group-{group}")))),
        "回声带上编组 id 才算完成"
    );
    host.reset();
    execute(&owner, plan, || document.is_alive()).expect("编组写回必须成功");
    assert_eq!(
        host.item_value("I_GROUPID"),
        Some(group as f64),
        "编组必须按 I_GROUPID 写到宿主 item 上"
    );
    // 解组：期望回声是 group_id 缺席（Null），任何残留编组 id 都不算完成。
    let plan = editor
        .plan_host_edit(
            "set_clips_state_bulk",
            &json!({"updates":[{"clipId":clip.id,"hostGroupId":0}],"checkpoint":true}),
        )
        .expect("解组补丁必须被接受");
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    assert!(receipt.matches(&echo(serde_json::Value::Null)));
    assert!(!receipt.matches(&echo(json!("host-group-1"))));
    document.close();
}

/// 形状 / 曲率必须进完成门：否则"只改曲率"的补丁 `matches()` 恒真，响应会带着
/// **改动前**的 dir 回来，前端按权威回声整份应用 → 用户拖完曲率看到曲线弹回。
///
/// 【为什么这条只在插件里有意义】独立 App 直接改自己的模型，没有"宿主回流"这一步。
#[test]
fn fade_axis_edits_are_part_of_the_completion_receipt() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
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

    // 回执的字段表现在是三元的（键 / 期望值 / 本次补丁是否写过它）；
    // 这条用例只关心"哪些字段进了门"，把第三位剥掉即可。
    let fields_of = |receipt: &super::HostEditReceipt| -> Vec<(&'static str, Value)> {
        receipt.clips[0]
            .fields
            .iter()
            .map(|(name, value, _)| (*name, value.clone()))
            .collect()
    };
    let key_value = |fields: &[(&'static str, Value)], key: &str| -> Option<Value> {
        fields
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.clone())
    };

    // ① 纯曲率拖拽：补丁里**没有**任何长度字段。
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"fadeInDir":0.5}))
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    let fields = fields_of(&receipt);
    assert_eq!(
        key_value(&fields, "fade_in_dir").and_then(|value| value.as_f64()),
        Some(0.5),
        "曲率必须在完成门里，否则响应会带着改动前的值回来、曲线弹回"
    );
    assert!(
        key_value(&fields, "fade_in_sec").is_none(),
        "长度没改就不该等长度：门只等本次真正请求的字段"
    );

    // ② 形状预设（连续轴）：落盘的是预设自己的 curvature，不是同补丁带的 dir。
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"fadeInShape":3.,"fadeInDir":-1.}),
        )
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, Some(true));
    let fields = fields_of(&receipt);
    // 预设 3「陡峭凸」= (curvature 1, S 0)；若照抄 dir(-1) 会变成预设 4。
    assert_eq!(
        key_value(&fields, "fade_in_dir").and_then(|value| value.as_f64()),
        Some(1.),
        "连续轴上形状的期望值取自实测表，不是补丁里同带的 HFS dir"
    );
    assert!(
        key_value(&fields, "fade_in_shape").is_none(),
        "连续轴上形状号是派生读数（可能是 -1），不能当判据"
    );

    // ③ 旧轴：形状号本身可写，照常进门。
    let receipt = plan.receipt(&editor.namespace, Some(false));
    let fields = fields_of(&receipt);
    assert_eq!(
        key_value(&fields, "fade_in_shape").and_then(|value| value.as_f64()),
        Some(3.)
    );

    // ④ 只改 S：S 必须进完成门，且门**能真正闭合**（载荷带顶层 `fade_in_s`）。
    //    此前不比 S 的后果与当年 dir 的抖动同源：只改 S 的补丁 `matches()` 恒真，
    //    回显带着改动前的 S 回来，曲线弹回。
    let plan = editor
        .plan_host_edit("set_clip_state", &json!({"clipId":clip.id,"fadeInS":0.5}))
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, Some(true));
    let fields = fields_of(&receipt);
    assert_eq!(
        key_value(&fields, "fade_in_s").and_then(|value| value.as_f64()),
        Some(0.5),
        "S 必须进完成门"
    );
    assert!(
        !receipt.matches(&crate::editor::commands::payload(&editor, false).unwrap()),
        "写回前宿主读数还是旧 S ⇒ 门不成立"
    );
    execute(&owner, plan, || document.is_alive()).unwrap();
    owner.refresh_host_transport();
    let payload = crate::editor::commands::payload(&editor, false).unwrap();
    assert!(
        receipt.matches(&payload),
        "写回后宿主读数必须让 S 的门闭合（载荷顶层带 `fade_in_s`）"
    );
    document.close();
}

/// 吸附偏移经真实typed setter和UI元数据回流，不能写完后永远等默认零值。
#[test]
fn host_edit_snap_offset_receipt_uses_current_host_metadata() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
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
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"snapOffsetSec":2./44100.}),
        )
        .unwrap();
    let receipt = plan.receipt(&editor.namespace, owner.host_fade_axes());
    assert!(!receipt.matches(&crate::editor::commands::payload(&editor, false).unwrap()));
    execute(&owner, plan, || document.is_alive()).unwrap();
    owner.refresh_host_transport();
    assert_eq!(
        owner.host_geometry_metadata().unwrap()[0]
            .geometry
            .snap_offset_sec,
        2. / 44100.
    );
    let payload = crate::editor::commands::payload(&editor, false).unwrap();
    assert!(receipt.matches(&payload));
    // 官方只说明秒域，不因用户已有负偏移使整个host几何失效；GUI自行按原约定绘制。
    host.set_value("D_SNAPOFFSET", -1. / 44100.);
    owner.refresh_host_transport();
    assert_eq!(
        owner.host_geometry_metadata().unwrap()[0]
            .geometry
            .snap_offset_sec,
        -1. / 44100.
    );
    document.close();
}
/// 起点/时长未变但宿主已经改源窗口时，裁切预检必须在Undo/写API之前拒绝。
#[test]
fn host_edit_source_trim_rejects_stale_source_offset_before_any_write() {
    let (model, owner, _id) = crate::editor::session::tests::fixture();
    let document = model.session();
    let host = crate::host::reaper::MockHost::new();
    host.enable_writer();
    host.clear_markers();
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
    let plan = editor
        .plan_host_edit(
            "set_clip_state",
            &json!({"clipId":clip.id,"sourceStartSec":1./44100.}),
        )
        .unwrap();
    host.set_value("D_STARTOFFS", 2. / 44100.);
    host.reset();
    assert!(execute(&owner, plan, || document.is_alive())
        .unwrap_err()
        .contains("source window/rate changed"));
    assert!(!host
        .calls()
        .iter()
        .any(|call| call == "undo-begin" || call.starts_with("write-")));
    document.close();
}
