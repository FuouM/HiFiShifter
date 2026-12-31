use super::*;
use hifishifter_plugin_core::sync;

/// Invariant: every command in the slow-lane table is actually executable on the slow lane.
/// The table is the single source of truth for dispatch; a missing `dispatch_slow` arm would
/// otherwise only surface as an error when a user clicks.
#[test]
fn every_slow_command_is_dispatchable() {
    for command in SLOW_COMMANDS {
        assert_eq!(lane(command), Lane::Slow, "{command} 必须在慢车道表里");
        // The actor dispatches these two after freezing a snapshot; they bypass `dispatch_slow`
        // but must still count as slow, or `enqueue` would put them back on the actor.
        if matches!(*command, "analyze_clip_syllables" | "export_pitch_to_midi") {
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

/// Invariant: the benchmark never runs on the actor. It takes 31-134 s; on the actor it
/// starved every edit, poll and host-save flush queued behind it.
#[test]
fn the_benchmark_is_never_on_the_actor_lane() {
    assert_eq!(lane("run_vocoder_benchmark"), Lane::Slow);
    assert_eq!(lane("export_pitch_to_midi"), Lane::Slow);
    for command in [
        "get_timeline_state",
        "set_param_frames",
        "get_playback_state",
    ] {
        assert_eq!(lane(command), Lane::Actor, "{command} 必须留在 actor 上");
    }
}

/// The four param-block commands must really be handled by the plugin actor: no
/// `Command unavailable` in VST/ARA, and queries / merged writes must not alter param curves.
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
    // Channel capacity covers the history/state events this test produces; contents unread.
}
