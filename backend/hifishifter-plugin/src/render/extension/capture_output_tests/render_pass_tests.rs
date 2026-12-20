use super::*;

/// Makes the geometry believe "the host sent distinct audio this block" (production writes this bit
/// in `capture_observe`; these cases only drive position accounting).
fn host_is_feeding_changing_audio(owner: &Arc<ExtensionOwner>) {
    let geometry = &owner.streams[ProcessStream::Realtime.index()];
    geometry.activity_changed.store(1, Ordering::Release);
    geometry.last_block_silent.store(false, Ordering::Release);
}

/// Regression: one VEGAS `Render As` feeds a single timeline: one pass, strictly forward positions,
/// no read-cursor correction (the old code re-anchored every 49 152 frames).
#[test]
fn a_vegas_render_feeds_the_whole_take_once() {
    let owner = insert_owner();
    // The host reports no transport (kPlaying = 0) and pins the position at 0: the render shape.
    let context = crate::block_context::BlockContext {
        sample_rate: 48_000.0,
        project_time_samples: 0,
        playing: false,
        ..Default::default()
    };
    // Same length as the field product (31.798562 s), block lengths mixed like a real render.
    const TOTAL: usize = 1_526_331;
    const SIZES: [usize; 6] = [512, 1_024, 2_048, 4_096, 16_384, 960];
    let mut fed = 0usize;
    let mut next_position = Some(0i64);
    let mut index = 0usize;
    while fed < TOTAL {
        host_is_feeding_changing_audio(&owner);
        let frames = SIZES[index % SIZES.len()].min(TOTAL - fed);
        index += 1;
        // Only the first block gets a synthesized start rising edge from `playback`.
        let rising = fed == 0;
        let block = owner.note_stream_block_at(
            ProcessStream::Realtime,
            context,
            frames,
            rising,
            false,
            None,
        );
        assert!(
            block.transport_active,
            "第 {index} 块没有推进权：位置会冻结，渲染里就是一个洞"
        );
        if let Some(expected) = next_position {
            assert_eq!(
                block.position, expected,
                "位置必须逐块续接（第 {index} 块）"
            );
        }
        next_position = Some(block.position + frames as i64);
        fed += frames;
    }
    let geometry = &owner.streams[ProcessStream::Realtime.index()];
    assert_eq!(
        geometry.pass.load(Ordering::Acquire),
        1,
        "整段渲染只许有一个 pass：多一个就说明位置被重锚过"
    );
    assert_eq!(geometry.pass_rewinds.load(Ordering::Acquire), 0);
    assert_eq!(
        owner.position_corrections.load(Ordering::Acquire),
        0,
        "位置从没被纠正过，读游标就不该有一次修正"
    );
    assert_eq!(next_position, Some(TOTAL as i64));
}

/// Regression: a pass boundary must not re-anchor a pinned feed stream (a rising edge injected at
/// frame 49 152 must still leave one pass).
#[test]
fn a_pass_boundary_never_re_anchors_a_pinned_feed() {
    let owner = insert_owner();
    let context = crate::block_context::BlockContext {
        sample_rate: 48_000.0,
        project_time_samples: 0,
        playing: false,
        ..Default::default()
    };
    // First feed a full 1.024 s field period (49 152 frames = 2 x 24 576).
    let mut fed = 0usize;
    let mut rising = true;
    while fed < 49_152 {
        host_is_feeding_changing_audio(&owner);
        let frames = 24_576.min(49_152 - fed);
        owner.note_stream_block_at(
            ProcessStream::Realtime,
            context,
            frames,
            rising,
            false,
            None,
        );
        rising = false;
        fed += frames;
    }
    let geometry = &owner.streams[ProcessStream::Realtime.index()];
    assert_eq!(
        geometry.pass.load(Ordering::Acquire),
        1,
        "前提：窗口已经提级"
    );
    // Inject the boundary: this block "rises once more".
    host_is_feeding_changing_audio(&owner);
    let block =
        owner.note_stream_block_at(ProcessStream::Realtime, context, 24_576, true, false, None);
    assert_eq!(
        geometry.pass.load(Ordering::Acquire),
        1,
        "钉住的喂入流里，起播上升沿不许再开一个 pass"
    );
    assert_eq!(
        block.position, 49_152,
        "位置必须从上一块终点继续，而不是回到 0"
    );
    assert_eq!(geometry.pass_rewinds.load(Ordering::Acquire), 0);
}

/// Regression: the render position counts from feed-domain 0, not the host's last playhead
/// (first-block raw is diagnostic only).
#[test]
fn a_pinned_render_starts_at_zero_even_when_the_host_playhead_is_stale() {
    const STALE_RAW: i64 = 893_720; // 18.62 s
    let owner = insert_owner();
    let context = crate::block_context::BlockContext {
        sample_rate: 48_000.0,
        project_time_samples: STALE_RAW,
        playing: false,
        ..Default::default()
    };
    const BLOCK: usize = 24_576;
    let mut fed = 0usize;
    let mut next_position = Some(0i64);
    let mut index = 0usize;
    while fed < 480_000 {
        host_is_feeding_changing_audio(&owner);
        index += 1;
        let block = owner.note_stream_block_at(
            ProcessStream::Realtime,
            context,
            BLOCK,
            // Only the first block gets a synthesized start rising edge from `playback`.
            index == 1,
            false,
            None,
        );
        if let Some(expected) = next_position {
            assert_eq!(
                block.position, expected,
                "第 {index} 块的位置必须从喂入域的 0 起算，而不是宿主播放头"
            );
        }
        next_position = Some(block.position + BLOCK as i64);
        fed += BLOCK;
    }
    let geometry = &owner.streams[ProcessStream::Realtime.index()];
    assert_eq!(
        geometry.pass.load(Ordering::Acquire),
        1,
        "整段渲染只许有一个 pass"
    );
    assert_eq!(geometry.pass_rewinds.load(Ordering::Acquire), 0);
    assert_eq!(
        geometry.feed_first_raw.load(Ordering::Acquire),
        STALE_RAW,
        "首块 raw 只作诊断，可以任意大"
    );
    assert_eq!(next_position, Some(fed as i64));
}

/// Acceptance: the same render run three times reads an identical frame sequence (the position
/// sequence does not depend on the host playhead).
#[test]
fn three_renders_of_the_same_range_read_the_same_frames() {
    const BLOCK: usize = 24_576;
    const TOTAL: usize = 480_000;

    fn drive(stale_raw: i64) -> Vec<i64> {
        let owner = insert_owner();
        let context = crate::block_context::BlockContext {
            sample_rate: 48_000.0,
            project_time_samples: stale_raw,
            playing: false,
            ..Default::default()
        };
        let mut positions = Vec::new();
        let mut fed = 0usize;
        let mut index = 0usize;
        while fed < TOTAL {
            host_is_feeding_changing_audio(&owner);
            index += 1;
            let block = owner.note_stream_block_at(
                ProcessStream::Realtime,
                context,
                BLOCK,
                index == 1,
                false,
                None,
            );
            positions.push(block.position);
            fed += BLOCK;
        }
        positions
    }

    let first = drive(0);
    let blocks = first.len();
    assert!(blocks >= 2, "前提：这一遍要跨块");
    assert_eq!(
        first,
        (0..blocks)
            .map(|index| (index * BLOCK) as i64)
            .collect::<Vec<_>>(),
        "首块从 0 起算，此后逐块 +{BLOCK}"
    );
    // Host playheads of the three field runs: 0, 0, 893720; two different non-zero values are used
    // on purpose since "run 0 again" would make state leakage look right.
    for stale_raw in [893_720i64, 1_800_000] {
        assert_eq!(
            drive(stale_raw),
            first,
            "宿主播放头 {stale_raw} 不许改变任何一块的读位置"
        );
    }
}
