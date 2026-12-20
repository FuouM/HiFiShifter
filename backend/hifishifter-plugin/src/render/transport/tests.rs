use super::*;

fn context(samples: i64, playing: bool) -> crate::block_context::BlockContext {
    crate::block_context::BlockContext {
        playing,
        sample_rate: 44100.,
        project_time_samples: samples,
        ..Default::default()
    }
}

/// **一个 `kPlaying == 0` 的块不得移动光标。**
///
/// 【为什么这是"光标闪现到后边再闪现回来"的直接判据】实测 VEGAS 停播时送来几块
/// `kPlaying=0` 的块，位置是 67.0 / 70.83 / 75.25 / 79.125 秒，而当时真实播放
/// 位置只有 9.75 ~ 18.6 秒。采纳它们 = 光标跳到 30 秒开外、下一次播放再跳回来。
#[test]
fn a_parked_host_position_may_not_move_the_cursor() {
    let clock = TransportClock::default();
    clock.update(&context(44100 * 10, true));
    assert_eq!(clock.read().0, 10.0);
    // 停播块带着一个不可能的位置（67 秒）。
    clock.update(&context(44100 * 67, false));
    assert_eq!(clock.read().0, 10.0, "假位置不得移动光标");
    assert!(!clock.read().1, "但它确实是停播：播放位必须为假");
    // 第二块又是另一个假位置 —— 仍然不得采纳。
    clock.update(&context((44100.0 * 70.83) as i64, false));
    assert_eq!(clock.read().0, 10.0);
}

/// **连续两次一致的停播读数必须被采纳**（那是用户 seek）。
///
/// 【为什么判据是"两次一致"而不是幅度阈值】合法的 `kPlaying=0` 位置只有两类：
/// 停在原地（与上一次读数一致）与用户 seek（跳很远，但连续两次读数一致）。
/// 而 VEGAS 的假位置**每次停播都不同**。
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

/// **播放位必须有寿命：回调停摆之后它要翻假。**
///
/// 【为什么"回调停摆"比"位置没变"更强】播放中 `process()` 按缓冲率到达，不存在
/// 合法的多秒空档；而"位置没变"有合法反例（宿主预卷、块边界量化）。
#[test]
fn a_stale_block_playing_bit_expires() {
    let clock = TransportClock::default();
    clock.note_block_length(512, 44100.);
    clock.update(&context(44100, true));
    let fresh = clock.read_view_at(0);
    assert!(fresh.playing, "刚到的块说在播就是真的");
    // TTL = 4 × (512/44100 s) ≈ 46 ms，下限 200 ms。
    let later = clock.read_view_at(400);
    assert!(!later.playing, "回调停摆超过寿命之后必须判停止");
    assert_eq!(later.provenance, Provenance::Stale, "并且如实降级来源");
}

/// **推送载荷必须带上前端 reducer 读的每一个键。**
///
/// 【为什么这是契约测试】推送通道此前整条死掉，只因为载荷没有 `ok` —— 而
/// `sessionSlice.transportPush.test.ts` 的夹具**自己编了 `ok:true`**，所以测试全绿。
/// 测试替身比生产载荷更"正确"，把缺陷整条盖住了。这里直接断言生产载荷的键集合。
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

/// **读数序号必须单调，且两条通道共用它。**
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
/// 真实工程时钟不受预取提前位置或其它clip停止覆盖，后退seek/loop仍能发布。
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

/// 宿主采样一旦**停摆**，音频线程的实时读数必须重新赢回来。
///
/// 【为什么这条最要紧】它就是"光标停在原地、偏移越拉越大"的回归：旧实现在
/// host_valid 为真时无条件返回宿主值，于是停掉的采样会把播放头钉死在最后
/// 一次成功的位置上，直到下一次宿主回调把它"闪"回去。
#[test]
fn a_stalled_host_sample_yields_to_the_audio_thread() {
    let clock = TransportClock::default();
    clock.publish_host(1.0, true);
    for block in 1..=12i64 {
        clock.update(&context(44100 * block, true));
    }
    // 12 块 > HOST_STALE_BLOCKS ⇒ 宿主读数作废，取音频线程的块位置。
    assert_eq!(clock.read(), (12.0, true));
    assert_eq!(clock.diagnostics()["host_reading_fresh"], false);
    assert_eq!(clock.read_view().provenance, Provenance::RealtimeBlock);
}

/// 但一个**新鲜**的宿主采样必须立刻重新成为权威 —— 暂停时的光标位置只有宿主知道。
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

/// 音频不跑时（暂停、插件未被处理）宿主读数不会因为"没有块"而过期。
#[test]
fn a_host_sample_without_any_audio_blocks_stays_authoritative() {
    let clock = TransportClock::default();
    clock.publish_host(3.25, false);
    assert_eq!(clock.read(), (3.25, false));
    assert!(clock.diagnostics()["host_reading_fresh"]
        .as_bool()
        .unwrap_or(false));
}

/// 诊断真实区分三模式/多writer/回跳/瞬时停止，但本身不能改变GUI播放时间。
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
    // 中立块用 `Option` 表达"这一块没说"，所以"没说"就是 `None`。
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

/// 拍号与 tempo 同一套规矩：有效位成立才写入，且不可用值不覆盖最后有效读数。
///
/// 【为什么"不覆盖"是重点】宿主并非每个处理块都发拍号。把缺位当成"拍号 0/0"
/// 会让界面在播放中随机闪回默认值 —— 用户会以为工程被改了。
#[test]
fn only_valid_host_time_signature_updates_the_meter() {
    let clock = TransportClock::default();
    let mut ctx = context(0, false);
    // 中立块用 `Option` 表达"这一块没说"。
    ctx.time_signature = None;
    clock.update(&ctx);
    assert_eq!(clock.time_signature(), None);
    ctx.time_signature = Some((7, 8));
    clock.update(&ctx);
    assert_eq!(clock.time_signature(), Some((7, 8)));
    // 后续块没说：保持上一次读数，而不是退回默认。
    ctx.time_signature = None;
    clock.update(&ctx);
    assert_eq!(clock.time_signature(), Some((7, 8)));
    // 说了但非正：拒绝（0/0 与负数都不是合法拍号）。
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

/// **不变量：定位请求在被宿主确认之前，读数就停在目标上。**
///
/// 【为什么这条最要紧】它就是"跳过去又被拽回来"的回归：旧实现里前端只能自己
/// 压住采样，而"压多久"没有任何事实依据 —— 命令回执不等于宿主落地。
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
    // 宿主还在旧位置：忽略它。
    clock.publish_host(12.4, true);
    assert_eq!(clock.read_view().position_sec, 20.0);
    // 宿主到位：窗口关闭，读数回到宿主。
    clock.publish_host(20.05, true);
    let view = clock.read_view();
    assert_eq!(view.provenance, Provenance::HostSample);
    // f64 的最低一位被"播放位"占着（见 `publish_host` 的打包），因此读回来是
    // 20.049999999999997 —— 1 ULP 级的量化，不是错误。
    assert!((view.position_sec - 20.05).abs() < 1e-9);
    assert_eq!(view.position_sec, f64::from_bits(20.05f64.to_bits() & !1));
    assert!(!view.seek_pending);
}

/// **不变量：停止态的定位不会伪造"在播放"。**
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

/// 宿主从不落地时，窗口必须自己关闭并留下读数。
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

/// **不变量：prefetch 块能证明"在播"，但绝不能当位置。**
#[test]
fn prefetch_blocks_raise_the_playing_bit_but_never_the_position() {
    let clock = TransportClock::default();
    let t0 = now_ms();
    clock.observe_prefetch_playing(true);
    let view = clock.read_view_at(t0);
    assert!(view.playing, "prefetch 的 kPlaying 是可信的宿主事实");
    assert_eq!(view.position_sec, 0.0, "渲染进度不得充当播放位置");
    assert_eq!(view.provenance, Provenance::Stale);
    // 块停了 ⇒ 播放位也必须停（否则光标会在停播后继续前漂）。
    assert!(
        !clock
            .read_view_at(t0 + PREFETCH_PLAYING_STALE_MS + 1)
            .playing
    );
}

/// 每个读数都要能说出自己是谁给的。
#[test]
fn the_transport_view_names_its_source() {
    let clock = TransportClock::default();
    assert_eq!(clock.read_view().provenance, Provenance::Stale);
    clock.publish_host(1.0, true);
    assert_eq!(clock.read_view().provenance, Provenance::HostSample);
    clock.request_seek(2.0);
    assert_eq!(clock.read_view().provenance, Provenance::SeekIntent);
}

/// Capture / 离线 pass 的本地时钟必须能驱动前端，且停止发布后立刻失效。
#[test]
fn capture_blocks_publish_a_local_playhead_and_stop_cleanly() {
    let clock = TransportClock::default();
    let t0 = now_ms();
    clock.publish_capture_block(7.5, true, false, false, 1);
    let view = clock.read_view_at(t0);
    assert_eq!(view.position_sec, 7.5);
    assert!(view.playing);
    assert_eq!(view.provenance, Provenance::CaptureBlock);
    // 停播：下一条发布 playing=false，读取端不得继续外推。
    clock.publish_capture_block(7.5, false, false, false, 1);
    assert!(!clock.read_view_at(t0).playing);
    // 离线 pass 的来源要能与实时捕获区分。
    clock.publish_capture_block(1.25, true, true, false, 1);
    assert_eq!(clock.read_view_at(t0).provenance, Provenance::OfflineBlock);
    clock.clear_capture();
    assert!(!clock.read_view_at(t0).playing);
}

/// 采样失败必须留下计数，而不是被 if let Ok 吞掉。
#[test]
fn a_failed_host_sample_is_counted() {
    let clock = TransportClock::default();
    clock.note_sample_failure("host query authorization revoked");
    clock.note_sample_failure("host query authorization revoked");
    assert_eq!(clock.diagnostics()["sample_failures"], 2);
}
