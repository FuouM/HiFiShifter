use super::*;

fn context(samples: i64, playing: bool) -> crate::block_context::BlockContext {
    crate::block_context::BlockContext {
        playing,
        sample_rate: 44100.,
        project_time_samples: samples,
        ..Default::default()
    }
}

/// A `kPlaying == 0` block must not move the cursor (VEGAS sends bogus positions 67.0 / 70.83 /
/// 75.25 / 79.125 s when stopping, while the real position is 9.75 ~ 18.6 s).
#[test]
fn a_parked_host_position_may_not_move_the_cursor() {
    let clock = TransportClock::default();
    clock.update(&context(44100 * 10, true));
    assert_eq!(clock.read().0, 10.0);
    // The stop block carries an impossible position (67 s).
    clock.update(&context(44100 * 67, false));
    assert_eq!(clock.read().0, 10.0, "假位置不得移动光标");
    assert!(!clock.read().1, "但它确实是停播：播放位必须为假");
    // The second block has yet another fake position: still not adopted.
    clock.update(&context((44100.0 * 70.83) as i64, false));
    assert_eq!(clock.read().0, 10.0);
}

/// Two consecutive identical stopped readings must be adopted (a user seek); VEGAS's fake
/// positions differ every time.
#[test]
fn two_agreeing_parked_positions_do_move_it() {
    let clock = TransportClock::default();
    clock.update(&context(44100 * 10, true));
    clock.update(&context(44100 * 40, false));
    assert_eq!(clock.read().0, 10.0, "单块不足以说明这是 seek");
    clock.update(&context(44100 * 40, false));
    assert_eq!(
        clock.read().0,
        40.0,
        "连续两次一致 ⇒ 采纳（用户把光标挪到了 40 秒）"
    );
}

/// The playing flag needs a lifetime: after the callback stalls it turns false (a stalled callback
/// is stronger evidence than an unchanged position, which has legal counter-examples).
#[test]
fn a_stale_block_playing_bit_expires() {
    let clock = TransportClock::default();
    clock.note_block_length(512, 44100.);
    clock.update(&context(44100, true));
    let fresh = clock.read_view_at(0);
    assert!(fresh.playing, "刚到的块说在播就是真的");
    // TTL = 4 x (512/44100 s) ~ 46 ms, floored at 200 ms.
    let later = clock.read_view_at(400);
    assert!(!later.playing, "回调停摆超过寿命之后必须判停止");
    assert_eq!(later.provenance, Provenance::Stale, "并且如实降级来源");
}

/// The push payload must carry every key the frontend reducer reads (a contract test: the push
/// channel was dead because the payload lacked `ok` while the TS fixture invented it). This asserts
/// the production payload's key set directly.
#[test]
fn the_push_payload_has_every_key_the_reducer_reads() {
    let clock = TransportClock::default();
    clock.publish_duration(120.0);
    clock.update(&context(44100, true));
    let payload = clock.read_view().to_json(clock.duration(), true);
    for key in [
        "ok",
        "is_playing",
        "waiting_for_render",
        "target",
        "base_sec",
        "position_sec",
        "duration_sec",
        "host_authoritative",
        "position_source",
        "position_age_ms",
        "seek_pending",
        "sample_seq",
    ] {
        assert!(
            payload.get(key).is_some(),
            "推送载荷缺少 reducer 读取的键 {key}: {payload}"
        );
    }
    assert_eq!(payload["ok"], true, "没有 ok 的话前端第一行就 return 了");
    assert_eq!(payload["duration_sec"], 120.0);
}

/// The reading sequence number must be monotonic and shared by both channels.
#[test]
fn the_sample_sequence_is_monotonic() {
    let clock = TransportClock::default();
    let mut last = clock.read_view().sample_seq;
    for block in 1..=5i64 {
        clock.update(&context(44100 * block, true));
        let seq = clock.read_view().sample_seq;
        assert!(
            seq > last,
            "每一次读数都要分配一个更大的序号：{seq} <= {last}"
        );
        last = seq;
    }
    clock.publish_host(9.0, true);
    assert!(clock.read_view().sample_seq > last, "宿主采样同样推进序号");
}
/// The real project clock is not overridden by prefetch's advanced position or another clip's
/// stop; backward seek/loop still publishes.
#[test]
fn actual_host_position_survives_prefetch_noise_and_accepts_backward_seeks() {
    let clock = TransportClock::default();
    clock.publish_host(1.25, true);
    clock.update(&context(441000, true));
    clock.stopped();
    assert_eq!(clock.read(), (1.25, true));
    clock.publish_host(0.5, true);
    assert_eq!(clock.read(), (0.5, true));
    clock.publish_host(0.25, false);
    assert_eq!(clock.read(), (0.25, false));
    assert_eq!(clock.diagnostics()["host_position_authority"], true);
}

/// Once host sampling **stalls**, the audio thread's real-time reading must win again
/// (regression of "cursor stays put, offset grows": the old code returned the host value whenever
/// `host_valid` was true, pinning the playhead at the last successful position).
#[test]
fn a_stalled_host_sample_yields_to_the_audio_thread() {
    let clock = TransportClock::default();
    clock.publish_host(1.0, true);
    for block in 1..=12i64 {
        clock.update(&context(44100 * block, true));
    }
    // 12 blocks > HOST_STALE_BLOCKS => the host reading is void; take the audio block position.
    assert_eq!(clock.read(), (12.0, true));
    assert_eq!(clock.diagnostics()["host_reading_fresh"], false);
    assert_eq!(clock.read_view().provenance, Provenance::RealtimeBlock);
}

/// But a **fresh** host sample must become authoritative again at once: only the host knows the
/// cursor position while paused.
#[test]
fn a_fresh_host_sample_wins_back_immediately() {
    let clock = TransportClock::default();
    clock.publish_host(1.0, true);
    for block in 1..=12i64 {
        clock.update(&context(44100 * block, true));
    }
    assert_eq!(clock.read(), (12.0, true));
    clock.publish_host(12.5, true);
    assert_eq!(clock.read(), (12.5, true));
    assert_eq!(clock.diagnostics()["host_reading_fresh"], true);
}

/// When audio is not running (paused, plugin not processed) the host reading does not expire
/// just because "there are no blocks".
#[test]
fn a_host_sample_without_any_audio_blocks_stays_authoritative() {
    let clock = TransportClock::default();
    clock.publish_host(3.25, false);
    assert_eq!(clock.read(), (3.25, false));
    assert!(clock.diagnostics()["host_reading_fresh"]
        .as_bool()
        .unwrap_or(false));
}

/// Diagnostics really distinguish three modes / multiple writers / rewinds / transient stops, but
/// must not change the GUI playback time.
#[test]
fn diagnostics_count_sources_without_changing_the_transport() {
    let clock = TransportClock::default();
    let mut ctx = context(44100, true);
    ctx.system_time = Some(123456);
    ctx.continuous = Some(44100);
    clock.observe(&ctx, 1, 2, 0);
    ctx.project_time_samples = 88200;
    clock.observe(&ctx, 2, 1, 1);
    ctx.project_time_samples = 44100;
    clock.observe(&ctx, 1, 2, 0);
    clock.observe(&ctx, 3, 1, 2);
    clock.observe_stop(2, 1);
    let info = clock.diagnostics();
    assert_eq!(info["realtime_callbacks"], 2);
    assert_eq!(info["prefetch_callbacks"], 1);
    assert_eq!(info["offline_callbacks"], 1);
    assert_eq!(info["writer_switches"], 3);
    assert_eq!(info["backwards_while_playing"], 1);
    assert_eq!(info["playback_stops"], 1);
    assert_eq!(info["system_time_valid"], true);
    assert_eq!(info["continuous_valid"], true);
    assert_eq!(clock.read(), (0.0, false));
    assert_eq!(info["position_source"], "stale");
}

#[test]
fn only_valid_host_tempo_updates_bpm() {
    let clock = TransportClock::default();
    let mut ctx = context(0, false);
    // The neutral block uses `Option` for "this block did not say", i.e. `None`.
    ctx.tempo = None;
    clock.update(&ctx);
    assert_eq!(clock.tempo(), None);
    ctx.tempo = Some(150.);
    clock.update(&ctx);
    assert_eq!(clock.tempo(), Some(150.));
    for tempo in [f64::NAN, 0., -1.] {
        ctx.tempo = Some(tempo);
        clock.update(&ctx);
        assert_eq!(clock.tempo(), Some(150.));
    }
}

/// Time signature follows the tempo rules: written only when valid, and an unusable value never
/// overwrites the last valid reading (a host does not send it in every block; reading absence as
/// 0/0 would flash the default in the UI).
#[test]
fn only_valid_host_time_signature_updates_the_meter() {
    let clock = TransportClock::default();
    let mut ctx = context(0, false);
    // The neutral block uses `Option` for "this block did not say".
    ctx.time_signature = None;
    clock.update(&ctx);
    assert_eq!(clock.time_signature(), None);
    ctx.time_signature = Some((7, 8));
    clock.update(&ctx);
    assert_eq!(clock.time_signature(), Some((7, 8)));
    // A later block says nothing: keep the last reading instead of falling back to the default.
    ctx.time_signature = None;
    clock.update(&ctx);
    assert_eq!(clock.time_signature(), Some((7, 8)));
    // Said but non-positive: rejected (0/0 and negatives are not valid signatures).
    for (numerator, denominator) in [(0, 8), (7, 0), (-4, 4)] {
        ctx.time_signature = Some((numerator, denominator));
        clock.update(&ctx);
        assert_eq!(
            clock.time_signature(),
            Some((7, 8)),
            "{numerator}/{denominator}"
        );
    }
}

/// Invariant: until the host confirms a seek request, the reading stays on the target (regression
/// of "jump, then be dragged back": a command ack is not the host landing).
#[test]
fn a_seek_holds_the_target_until_the_host_reports_it() {
    let clock = TransportClock::default();
    clock.publish_host(12.3, true);
    clock.request_seek(20.0);
    let view = clock.read_view();
    assert_eq!(view.position_sec, 20.0);
    assert_eq!(view.provenance, Provenance::SeekIntent);
    assert!(view.seek_pending);
    assert!(view.playing, "播放中定位不该把播放位弄丢");
    // Host still at the old position: ignore it.
    clock.publish_host(12.4, true);
    assert_eq!(clock.read_view().position_sec, 20.0);
    // Host arrived: the window closes and the reading returns to the host.
    clock.publish_host(20.05, true);
    let view = clock.read_view();
    assert_eq!(view.provenance, Provenance::HostSample);
    // The lowest f64 bit holds the playing flag (see the packing in `publish_host`), so the value
    // reads back as 20.049999999999997: 1 ULP quantization, not an error.
    assert!((view.position_sec - 20.05).abs() < 1e-9);
    assert_eq!(view.position_sec, f64::from_bits(20.05f64.to_bits() & !1));
    assert!(!view.seek_pending);
}

/// Invariant: a seek while stopped never fakes "playing".
#[test]
fn a_seek_while_stopped_does_not_fake_playback() {
    let clock = TransportClock::default();
    clock.publish_host(5.0, false);
    clock.request_seek(8.0);
    let view = clock.read_view();
    assert_eq!(view.position_sec, 8.0);
    assert!(!view.playing);
    assert_eq!(view.provenance, Provenance::SeekIntent);
}

/// When the host never lands, the window must close itself and leave a reading.
#[test]
fn a_pending_seek_expires_and_says_so() {
    let clock = TransportClock::default();
    clock.publish_host(3.0, false);
    clock.request_seek(9.0);
    let view = clock.read_view_at(now_ms() + SEEK_TTL_MS + 50);
    assert!(!view.seek_pending);
    assert_eq!(view.position_sec, 3.0, "到期后回到最后观测位置");
    assert_eq!(view.provenance, Provenance::Stale);
    assert_eq!(clock.diagnostics()["seek_unsettled"], 1);
}

/// Invariant: a prefetch block can prove "playing" but is never a position.
#[test]
fn prefetch_blocks_raise_the_playing_bit_but_never_the_position() {
    let clock = TransportClock::default();
    let t0 = now_ms();
    clock.observe_prefetch_playing(true);
    let view = clock.read_view_at(t0);
    assert!(view.playing, "prefetch 的 kPlaying 是可信的宿主事实");
    assert_eq!(view.position_sec, 0.0, "渲染进度不得充当播放位置");
    assert_eq!(view.provenance, Provenance::Stale);
    // Blocks stopped => the playing flag must stop too (or the cursor drifts on after stop).
    assert!(
        !clock
            .read_view_at(t0 + PREFETCH_PLAYING_STALE_MS + 1)
            .playing
    );
}

/// Every reading must be able to say who provided it.
#[test]
fn the_transport_view_names_its_source() {
    let clock = TransportClock::default();
    assert_eq!(clock.read_view().provenance, Provenance::Stale);
    clock.publish_host(1.0, true);
    assert_eq!(clock.read_view().provenance, Provenance::HostSample);
    clock.request_seek(2.0);
    assert_eq!(clock.read_view().provenance, Provenance::SeekIntent);
}

/// The local clock of a Capture / offline pass must drive the frontend and invalidate at once
/// after publishing stops.
#[test]
fn capture_blocks_publish_a_local_playhead_and_stop_cleanly() {
    let clock = TransportClock::default();
    let t0 = now_ms();
    clock.publish_capture_block(7.5, true, false, false, 1);
    let view = clock.read_view_at(t0);
    assert_eq!(view.position_sec, 7.5);
    assert!(view.playing);
    assert_eq!(view.provenance, Provenance::CaptureBlock);
    // Stop: the next publish has playing=false and the reader must not extrapolate further.
    clock.publish_capture_block(7.5, false, false, false, 1);
    assert!(!clock.read_view_at(t0).playing);
    // The offline pass source must be distinguishable from real-time capture.
    clock.publish_capture_block(1.25, true, true, false, 1);
    assert_eq!(clock.read_view_at(t0).provenance, Provenance::OfflineBlock);
    clock.clear_capture();
    assert!(!clock.read_view_at(t0).playing);
}

/// A sample failure must leave a count instead of being swallowed by `if let Ok`.
#[test]
fn a_failed_host_sample_is_counted() {
    let clock = TransportClock::default();
    clock.note_sample_failure("host query authorization revoked");
    clock.note_sample_failure("host query authorization revoked");
    assert_eq!(clock.diagnostics()["sample_failures"], 2);
}
