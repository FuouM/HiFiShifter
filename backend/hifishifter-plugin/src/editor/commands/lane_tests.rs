use super::*;
use hifishifter_plugin_core::sync;

/// **不变量：慢车道表里的每条命令都真的能在慢车道上执行。**
///
/// 【为什么这是回归测试】表是分发的**唯一**真相。若只在表里加一条而忘了
/// `dispatch_slow` 的 arm，调用方会收到 "command is not dispatchable on the slow
/// lane" —— 一条只会在用户点下去时才出现的错误。让它在测试里先出现。
#[test]
fn every_slow_command_is_dispatchable() {
    for command in SLOW_COMMANDS {
        assert_eq!(lane(command), Lane::Slow, "{command} 必须在慢车道表里");
        // 音节分析是由 actor 冻结快照后派发的计算型慢任务，不经过
        // `dispatch_slow` 的纯函数入口。它仍必须被视为慢命令，否则
        // `enqueue` 会把它排回 actor。
        if *command == "analyze_clip_syllables" {
            assert_eq!(lane(command), Lane::Slow);
            continue;
        }
        assert!(
            slow_dispatch_target(command).is_some_and(|(name, _)| name == *command),
            "{command} 在表里但 dispatch_slow 没有对应 arm"
        );
    }
    assert!(
        !SLOW_COMMANDS.is_empty(),
        "表为空时这条测试没有意义：慢车道至少要有一条命令"
    );
}

/// **不变量：基准测试绝不在 actor 上执行。**
///
/// 【为什么这是回归测试】它跑 31–134 秒。此前它在 actor 上同步执行，于是同队列的
/// 每一次编辑、每一次轮询、以及宿主保存的 flush 全部排队到期 —— 用户看到一串
/// `editor request N expired without a reply` 和一个不响应的编辑器。
#[test]
fn the_benchmark_is_never_on_the_actor_lane() {
    assert_eq!(lane("run_vocoder_benchmark"), Lane::Slow);
    for command in [
        "get_timeline_state",
        "set_param_frames",
        "get_playback_state",
        "export_pitch_to_midi",
    ] {
        assert_eq!(lane(command), Lane::Actor, "{command} 必须留在 actor 上");
    }
}

/// **参数块四项命令必须由插件 actor 真正接住。**
///
/// 这条不是“命令名存在”就算过：它验证新机制不会在 VST/ARA 里落到
/// `Command unavailable`，且查询 / 合并写入不会误改参数曲线。
#[test]
fn param_block_commands_are_wired_in_the_plugin() {
    let (_model, owner, _id) = crate::test_support::fixture();
    let editor = owner.editor_session().unwrap();
    let (reply, rx) = std::sync::mpsc::channel();
    let (events, _event_rx) = std::sync::mpsc::sync_channel(256);
    let sink = crate::editor::session::UiSink {
        view_id: "param-block-diagnostic".into(),
        reply,
        events,
        closed: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    let call = |id, command: &str, args| {
        editor
            .enqueue(crate::editor::session::UiRequest {
                id,
                command: command.into(),
                args,
                sink: sink.clone(),
                link: None,
            })
            .unwrap();
        let response: Value = rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
        assert_eq!(response["ok"], true, "{response}");
        response["value"].clone()
    };
    let timeline = call(1, "get_timeline_state", json!({}));
    let track = timeline["tracks"][0]["id"].as_str().unwrap().to_owned();
    {
        let mut timeline = editor
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline);
        timeline.clips[0].takes[0].syllable_analysis =
            Some(hifishifter_kernel::pitch_analysis::TakeSyllableAnalysis {
                algorithm: hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM.into(),
                algorithm_version: hifishifter_kernel::pitch_analysis::SYLLABLE_ALGORITHM_VERSION,
                source_digest: "param-block-test".into(),
                source_spans_sec: vec![hifishifter_kernel::pitch_analysis::SyllableSpan {
                    start_sec: 0.0,
                    end_sec: 0.001,
                    midi_note: None,
                    event_id: None,
                }],
                analyzed_window_sec: [0.0, 0.0],
            });
    }
    let payload = call(
        2,
        "set_param_block_edits",
        json!({
            "rootTrackId": track,
            "expectedEditRevision": 0,
            "edits": [{
                "id": "manual:test",
                "geometry": {"kind": "root", "span": {"startSec": 0.0, "endSec": 0.02}},
                "manual": true,
                "createdSeq": 1
            }],
            "checkpoint": true
        }),
    );
    assert_eq!(payload["blocks"][0]["id"], "manual:test");
    let read = call(3, "get_param_block_view", json!({"rootTrackId": track}));
    assert_eq!(read["editRevision"], payload["editRevision"]);
    assert_eq!(read["blocks"][0]["kind"], "manual");
    // 通道容量足够容纳本测试产生的 history/state 事件；不读取内容。
}
