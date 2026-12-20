use super::*;
use hifishifter_plugin_core::sync;

/// **MIDI 片段的媒体状态是 `midi_ready`，不是 `ready`。**
///
/// 【为什么这条是回归】两条都"就绪"，但在"要不要取 PCM"上结论**相反**：
/// `ready` 的读者会去要一份波形，而 MIDI item 在宿主里没有可授权的音频源。
/// 现场（REAPER 7.8.5，2026-12-01 01:40:39）`media ready=8` 里 7 条是 MIDI，
/// 日志读起来像"8 条 clip 都有音频"，而实际上只有 1 条有。
#[test]
fn midi_clips_report_midi_ready_not_audio_ready() {
    let document = DocumentSession::new(40_003);
    let mut payload = serde_json::json!({
        "clips": [
            {"id": "ara-region-7", "track_id": "t", "start_sec": 0.0, "length_sec": 1.0,
             "midi_role": "midi_take"},
            {"id": "ara-region-8", "track_id": "t", "start_sec": 1.0, "length_sec": 1.0,
             "source_path": "C:/a.wav"},
        ],
    });
    document.decorate_host_media_locked(&mut payload, "");
    assert_eq!(
        payload["clips"][0]["host_media"], "midi_ready",
        "MIDI 内容没有音频通路；报 ready 会让调用方去要一份不存在的 PCM"
    );
    assert_eq!(payload["clips"][1]["host_media"], "ready");
    // 等待计时与原因码都不该出现在 MIDI 片段上。
    assert!(payload["clips"][0].get("host_media_reason").is_none());
    assert!(payload["clips"][0].get("wait_seconds").is_none());
    document.close();
}

/// **MIDI item 没有 ARA region，但它必须照常出现在工作区里。**
///
/// 【为什么这条是回归】MIDI item 的 clip 只能带宿主清单给的轨道 id
/// （`host-track-{guid}`），而工作区时间线的轨道行来自 region 侧
/// （`ara-sequence-*`）。旧实现在父链求解里用 `ok_or("workspace track identity
/// missing")?` 直接失败 ⇒ **一个 MIDI item 就能让整份工作区时间线打不开**，
/// 用户看到的是报错 + 所有 Clip 停在占位。
#[test]
fn a_midi_item_without_any_region_does_not_break_the_workspace_timeline() {
    let document = DocumentSession::new(40_004);
    *document
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline) = Some(
        serde_json::from_value(serde_json::json!({
            "tracks":[{"id":"host-track-{midi}","name":"MIDI","order":0}],
            "clips":[{
                "id":"ara-item-{midi}", "track_id":"host-track-{midi}", "name":"MIDI",
                "start_sec":0.0, "length_sec":2.0,
                "takes":[{"id":"t","midi_take":{"role":"midi_take","notes":[],"length_sec":2.0}}]
            }],
            "bpm":120,"project_sec":2.0
        }))
        .unwrap(),
    );
    let timeline = document
        .workspace_timeline_locked()
        .expect("MIDI item 不得让工作区时间线整体失败");
    assert_eq!(timeline.clips.len(), 1, "MIDI clip 必须仍然可见");
    assert!(
        timeline
            .tracks
            .iter()
            .any(|track| track.id == "host-track-{midi}"),
        "它的轨道必须被呈现出来（否则片段没有落脚处）"
    );
}

/// **MIDI 内容不是"在等宿主音频"。**
///
/// 【为什么这条是回归】MIDI item 在宿主里永远没有可授权的音频源，所以
/// 「缺 source_path」是它的正常形状；旧实现让它走音频占位的 pending 分支，
/// 界面上每个 MIDI item 都挂着「正在等待宿主完成音频分配」。
#[test]
fn a_midi_clip_is_ready_instead_of_waiting_for_host_audio() {
    let document = DocumentSession::new(40_005);
    let mut payload = serde_json::json!({
        "clips": [{
            "id": "ara-item-{midi}", "track_id": "t",
            "start_sec": 0.0, "length_sec": 2.0,
            "midi_role": "midi_take", "midi_take_note_count": 0
        }],
    });
    document.decorate_host_media_locked(&mut payload, "");
    // 【为什么是 midi_ready 而不是 ready】两者都不是占位，但 `ready` 的读者会去
    // 要一份波形，而 MIDI item 在宿主里没有可授权的音频源（见
    // `midi_clips_report_midi_ready_not_audio_ready`）。
    assert_eq!(
        payload["clips"][0]["host_media"], "midi_ready",
        "MIDI 内容没有音频可等，不得被标成占位，也不得冒充音频就绪"
    );
    assert!(payload["clips"][0].get("wait_seconds").is_none());
}

/// **判据是 `midi_role`，不是音符数。**
///
/// 【为什么必须单独钉一条】"0 个音符 ⇒ 空 ⇒ 不是 MIDI"是最容易写出来的错误
/// 推断：用户删光音符之后那条 take **仍然**是 MIDI take（宿主 `TakeIsMidi`
/// 为真，见 `host/reaper/midi.rs` 的读回校验），只是内容为空。把判据换成
/// `midi_take_note_count > 0` 会让"删除全部音符"重新落进音频占位分支 ——
/// 正是 `test.3` 的症状（重开工程显示「正在等待宿主完成音频分配」）。
///
/// 两条断言合起来才有判据作用：有 role ⇒ `midi_ready`，没有 role ⇒ 仍是
/// 音频占位（哪怕同样写着 0 个音符）。
#[test]
fn the_midi_role_decides_not_the_note_count() {
    let document = DocumentSession::new(40_006);
    let mut with_role = serde_json::json!({
        "clips": [{ "id": "ara-item-{midi}", "track_id": "t",
            "start_sec": 0.0, "length_sec": 2.0,
            "midi_role": "midi_take", "midi_take_note_count": 0 }],
    });
    document.decorate_host_media_locked(&mut with_role, "");
    assert_eq!(with_role["clips"][0]["host_media"], "midi_ready");

    let document = DocumentSession::new(40_007);
    let mut without_role = serde_json::json!({
        "clips": [{ "id": "ara-item-{other}", "track_id": "t",
            "start_sec": 0.0, "length_sec": 2.0,
            "midi_take_note_count": 0 }],
    });
    document.decorate_host_media_locked(&mut without_role, "");
    assert_eq!(
        without_role["clips"][0]["host_media"], "pending",
        "没有 MIDI role 的 item 仍是音频占位 —— 音符数不是判据"
    );
}
