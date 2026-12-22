use super::*;
use crate::audio_abi::AudioBusBuffers;
/// A source window past the source end is **no longer** fatal; the overrun renders as silence
/// (the host scales modification time by the project rate, e.g. Cubase 15 with 48 kHz material in
/// a 44.1 kHz project; see the design notes).
#[test]
fn a_source_window_past_the_end_is_tolerated_and_renders_silence() {
    let mut r = region();
    r.start_in_modification_time = 0.;
    r.duration_in_modification_time = 5. / 44100.;
    r.start_in_playback_time = 0.;
    r.duration_in_playback_time = 5. / 44100.;
    let sources = HashMap::from([(
        r.audio_source_persistent_id.clone(),
        Arc::new(SourcePcm {
            covered: Vec::new(),
            sample_rate: 44100,
            planes: vec![vec![0.1; 4]],
            version: 0,
            _reservation: None,
        }),
    )]);
    assert!(validate_regions(&[r.clone()], &sources, 44100, false).is_ok());
    // Formerly rejected, case 1: the window end passes the source end by more than a frame.
    r.duration_in_modification_time = 5.5 / 44100.;
    r.duration_in_playback_time = r.duration_in_modification_time;
    assert!(
        validate_regions(&[r.clone()], &sources, 44100, false).is_ok(),
        "a window running past the source end must not fail the whole timeline"
    );
    // Formerly rejected, case 2: the whole window lies after the source end.
    r.start_in_modification_time = 4. / 44100.;
    r.duration_in_modification_time = 0.5 / 44100.;
    r.duration_in_playback_time = 0.5 / 44100.;
    assert!(
        validate_regions(&[r.clone()], &sources, 44100, false).is_ok(),
        "a window entirely past the source end must not fail the whole timeline"
    );

    // The overrun must be silence, not a repeated last sample (a DC run that clicks or hums).
    let snapshot =
        mix_plain_regions(&[r], &sources, 44100, None).expect("out-of-range window mixes");
    let nonzero = snapshot
        .left
        .iter()
        .filter(|sample| sample.abs() > f32::EPSILON)
        .count();
    assert_eq!(
        nonzero, 0,
        "a window past the source end must render silence, not a held sample"
    );
}

/// Merging only drops identical plane storage; stereo is still read bit by bit; signed zeros and
/// truly different channels are not merged.
#[test]
fn mono_compaction_refunds_duplicate_pcm_and_preserves_stereo_samples() {
    let budget = hifishifter_plugin_core::budget::global_budget();
    let mut snapshot = PlaybackSnapshot {
        sample_rate: 4,
        origin_sample: 0,
        left: vec![0.125, -0.25],
        right: vec![0.125, -0.25],
        covered: Vec::new(),
        _reservation: Some(budget.reserve(16).unwrap()),
    };
    snapshot.compact_mono().unwrap();
    assert!(snapshot.right.is_empty());
    // Compare only against our own quota: the budget is process-wide and parallel tests reserve
    // and release at any time, so two `used()` readings are not comparable. Our quota is 16 bytes,
    // 8 refunded after merging: that difference is ours alone.
    let after_first = budget.used();
    snapshot.compact_mono().unwrap();
    assert_eq!(
        budget.used(),
        after_first,
        "幂等：第二次 compact 不得再退一次"
    );
    let publisher = SnapshotPublisher::new(16);
    publisher.publish(snapshot).unwrap();
    let mut left = [9_f32; 3];
    let mut right = [9_f32; 3];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // SAFETY: both planes provide a 3-frame write range; the tail frame is outside the snapshot
    // and must be zero-filled.
    assert!(unsafe { publisher.copy_block(0, 4, &mut crate::audio_abi::output_bus(&mut bus), 3) });
    assert_eq!(left, [0.125, -0.25, 0.]);
    assert_eq!(right, left);
    drop(publisher);
    let mut stereo = PlaybackSnapshot {
        sample_rate: 4,
        origin_sample: 0,
        left: vec![0., 1.],
        right: vec![-0., 1.],
        covered: Vec::new(),
        _reservation: None,
    };
    stereo.compact_mono().unwrap();
    assert_eq!(stereo.right[0].to_bits(), (-0_f32).to_bits());
    stereo.right[0] = 0.5;
    stereo.compact_mono().unwrap();
    assert_eq!(stereo.right, [0.5, 1.]);
}
fn region() -> AraPlaybackRegion {
    hifishifter_ara::mapping::ara_document_from_json(include_str!(
        "../../../tests/fixtures/ara-model.reaper.json"
    ))
    .unwrap()
    .playback_regions
    .remove(0)
}

/// Pure sample-rate conversion is distinct from real time stretching; the latter must be rejected.
#[test]
fn stereo_resampling_preserves_planes_and_rejects_time_stretch() {
    let mut r = region();
    r.start_in_modification_time = 0.0;
    r.start_in_playback_time = 0.0;
    r.duration_in_modification_time = 1.0;
    r.duration_in_playback_time = 1.0;
    let sources = [(
        r.audio_source_persistent_id.clone(),
        Arc::new(SourcePcm {
            covered: Vec::new(),
            sample_rate: 2,
            planes: vec![vec![0.0, 1.0], vec![1.0, 0.0]],
            version: 0,
            _reservation: None,
        }),
    )]
    .into_iter()
    .collect();
    let snapshot = mix_plain_regions(&[r.clone()], &sources, 4, None).unwrap();
    assert_eq!(snapshot.left, [0.0, 0.5, 1.0, 1.0]);
    assert_eq!(snapshot.right, [1.0, 0.5, 0.0, 0.0]);
    r.duration_in_playback_time = 0.5;
    assert_eq!(
        mix_plain_regions(&[r], &sources, 4, None).unwrap_err(),
        SnapshotError::UnsupportedTransform
    );
}

/// Stitching thirty seconds of small blocks and jumping back must equal one literal read, with
/// no cursor accumulation.
#[test]
fn thirty_seconds_of_blocks_and_seek_match_the_source_snapshot() {
    let frames = 44100 * 30;
    let publisher = SnapshotPublisher::new(16 * 1024 * 1024);
    let source = (0..frames)
        .map(|index| (index % 1000) as f32 / 2000.0)
        .collect::<Vec<_>>();
    publisher
        .publish(PlaybackSnapshot {
            sample_rate: 44100,
            origin_sample: 0,
            left: source.clone(),
            right: source.clone(),
            covered: Vec::new(),
            _reservation: None,
        })
        .unwrap();
    let mut left = [0.0_f32; 512];
    let mut right = [0.0_f32; 512];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    for start in (0..frames).step_by(512) {
        let count = (frames - start).min(512);
        // SAFETY: the stable stereo buffer is read for at most 512 frames.
        assert!(unsafe {
            publisher.copy_block(
                start as i64,
                44100,
                &mut crate::audio_abi::output_bus(&mut bus),
                count,
            )
        });
        assert_eq!(&left[..count], &source[start..start + count]);
        assert_eq!(&right[..count], &source[start..start + count]);
    }
    // SAFETY: the same buffer is still valid after the seek.
    assert!(unsafe {
        publisher.copy_block(0, 44100, &mut crate::audio_abi::output_bus(&mut bus), 512)
    });
    assert_eq!(left, source[..512]);
}
/// Hand-computed: two frames from source frame 1 placed at project frame 2; checks trimming,
/// position and mono copy.
#[test]
fn plain_clip_placement_matches_a_hand_computed_oracle() {
    let mut r = region();
    r.start_in_modification_time = 0.25;
    r.duration_in_modification_time = 0.5;
    r.start_in_playback_time = 0.5;
    r.duration_in_playback_time = 0.5;
    let sources = [(
        r.audio_source_persistent_id.clone(),
        Arc::new(SourcePcm {
            covered: Vec::new(),
            sample_rate: 4,
            planes: vec![vec![0.1, 0.2, 0.3, 0.4]],
            version: 0,
            _reservation: None,
        }),
    )]
    .into_iter()
    .collect();
    let snapshot = mix_plain_regions(&[r], &sources, 4, None).unwrap();
    assert_eq!(snapshot.origin_sample, 2);
    assert_eq!(snapshot.left, [0.2, 0.3]);
    assert_eq!(snapshot.right, [0.2, 0.3]);
}

/// With a known project rate the pass-through path must scale source indices by
/// `source / project` (regression: it used `source.sample_rate` directly, reading the asset 8.2%
/// early under Cubase 15's 48 kHz-in-44.1 kHz case).
///
/// Fixture: source 8 Hz / 8 frames (1 s), project 4 Hz, host modification time 1.0 project-second.
/// Source index = t x (8/4) = 2t; from the 4th output frame (index 8) it passes the source end.
#[test]
fn the_plain_path_converts_the_project_rate_before_indexing_the_source() {
    let mut r = region();
    r.start_in_modification_time = 0.0;
    r.duration_in_modification_time = 1.0;
    r.start_in_playback_time = 0.0;
    r.duration_in_playback_time = 1.0;
    let sources = [(
        r.audio_source_persistent_id.clone(),
        Arc::new(SourcePcm {
            covered: Vec::new(),
            sample_rate: 8,
            planes: vec![vec![0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8]],
            version: 0,
            _reservation: None,
        }),
    )]
    .into_iter()
    .collect();
    // Output rate = project rate 4 Hz: 1.0 s => 4 frames; source position t/2, linear
    // interpolation gives 0.1 / 0.15 / 0.2 / 0.25.
    let snapshot = mix_plain_regions(&[r.clone()], &sources, 4, Some(4.0)).unwrap();
    assert_eq!(snapshot.left.len(), 4);
    assert_eq!(snapshot.left, [0.1, 0.15, 0.2, 0.25]);

    // Same input without the project rate: modification time is read as source-rate seconds
    // (8 Hz), source positions t x 2 => indices 0 / 2 / 4 / 6, i.e. 0.1 / 0.3 / 0.5 / 0.7.
    let blind = mix_plain_regions(&[r], &sources, 4, None).unwrap();
    assert_eq!(blind.left.len(), 4);
    assert_eq!(blind.left, [0.1, 0.3, 0.5, 0.7]);
    assert_ne!(blind.left, snapshot.left, "两条路径必须给出不同结果");
}

/// Random seek, negative time, tail zero fill and revocation must be exact; the tail sentinel must
/// not be overwritten.
#[test]
fn callback_seeks_zero_pads_and_revokes_without_releasing_storage() {
    let publisher = SnapshotPublisher::new(1024);
    publisher
        .publish(PlaybackSnapshot {
            sample_rate: 4,
            origin_sample: 2,
            left: vec![0.2, 0.3],
            right: vec![0.4, 0.5],
            covered: Vec::new(),
            _reservation: None,
        })
        .unwrap();
    let mut left = [9.0_f32; 4];
    let mut right = [9.0_f32; 4];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // SAFETY: every output plane has at least 3 frames, the last one is a sentinel.
    assert!(unsafe { publisher.copy_block(3, 4, &mut crate::audio_abi::output_bus(&mut bus), 3) });
    assert_eq!(left, [0.3, 0.0, 0.0, 9.0]);
    assert_eq!(right, [0.5, 0.0, 0.0, 9.0]);
    // SAFETY: the buffer is still alive.
    assert!(unsafe { publisher.copy_block(-1, 4, &mut crate::audio_abi::output_bus(&mut bus), 3) });
    assert_eq!(&left[..3], &[0.0, 0.0, 0.0]);
    publisher.clear();
    // SAFETY: reading an empty snapshot must output zero and never consume old audio.
    assert!(!unsafe { publisher.copy_block(2, 4, &mut crate::audio_abi::output_bus(&mut bus), 3) });
    assert_eq!(&left[..3], &[0.0, 0.0, 0.0]);
    assert_eq!(publisher.retained.lock_or_recover().0.len(), 1);
}

/// A mono bus and "host rate != internal rate" must both produce sound (regression: `copy_block`
/// required stereo **and** equal rates, otherwise returned false with all-zero output).
#[test]
fn mono_outputs_and_foreign_rates_still_produce_audio() {
    let publisher = SnapshotPublisher::new(1024);
    publisher
        .publish(PlaybackSnapshot {
            sample_rate: 4,
            origin_sample: 0,
            left: vec![0.2, 0.4, 0.6, 0.8],
            right: vec![0.4, 0.8, 1.2, 1.6],
            covered: Vec::new(),
            _reservation: None,
        })
        .unwrap();

    // Mono output: the L/R **average** (not dropping the right channel).
    let mut mono = [9.0_f32; 3];
    let mut mono_planes = [mono.as_mut_ptr()];
    let mut mono_bus = AudioBusBuffers {
        num_channels: 1,
        silence_flags: 0,
        channel_buffers: mono_planes.as_mut_ptr(),
    };
    // SAFETY: the single plane has at least 3 frames.
    assert!(unsafe {
        publisher.copy_block(0, 4, &mut crate::audio_abi::output_bus(&mut mono_bus), 3)
    });
    let close = |actual: [f32; 3], expected: [f32; 3]| {
        actual
            .iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() < 1e-6)
    };
    assert!(close(mono, [0.3, 0.6, 0.9]), "{mono:?}");

    // Host 8 frames/s, snapshot 4 frames/s => ratio 0.5, linear interpolation takes midpoints.
    let mut left = [9.0_f32; 3];
    let mut right = [9.0_f32; 3];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // SAFETY: both planes have at least 3 frames.
    assert!(unsafe { publisher.copy_block(0, 8, &mut crate::audio_abi::output_bus(&mut bus), 3) });
    // Positions 0.0 / 0.5 / 1.0 -> 0.2 / 0.3 / 0.4.
    assert!(close(left, [0.2, 0.3, 0.4]), "{left:?}");
    assert!(close(right, [0.4, 0.6, 0.8]), "{right:?}");
}

/// Regression: a bus wider than stereo must be accepted and only the first two channels written
/// (it used to return `false`, so hosts kicked the plugin out of its slot on 5.1/7.1 tracks).
/// The rest stay silent and are reported honestly.
#[test]
fn a_wider_than_stereo_bus_is_accepted_and_the_extra_channels_stay_silent() {
    let publisher = SnapshotPublisher::new(1024);
    publisher
        .publish(PlaybackSnapshot {
            sample_rate: 4,
            origin_sample: 0,
            left: vec![0.2, 0.4, 0.6],
            right: vec![0.4, 0.8, 1.2],
            covered: Vec::new(),
            _reservation: None,
        })
        .unwrap();

    // 6 channels (5.1): the caller already zeroed per `clear_outputs`; check the first two.
    let mut planes: Vec<[f32; 3]> = vec![[0.0; 3]; 6];
    let mut pointers: Vec<*mut f32> = planes.iter_mut().map(|p| p.as_mut_ptr()).collect();
    let mut bus = AudioBusBuffers {
        num_channels: 6,
        silence_flags: 0,
        channel_buffers: pointers.as_mut_ptr(),
    };
    // SAFETY: the 6 planes each have at least 3 frames.
    assert!(
        unsafe { publisher.copy_block(0, 4, &mut crate::audio_abi::output_bus(&mut bus), 3) },
        "宽总线不能被拒绝（拒绝即被宿主踢出插槽）"
    );
    assert!((planes[0][0] - 0.2).abs() < 1e-6, "{:?}", planes[0]);
    assert!((planes[1][0] - 0.4).abs() < 1e-6, "{:?}", planes[1]);
    // Channels 3..6 are unwritten and must be flagged silent (the host skips them).
    for plane in &planes[2..] {
        assert!(plane.iter().all(|sample| *sample == 0.0), "{plane:?}");
    }
    for channel in 2..6 {
        assert!(
            bus.silence_flags & (1 << channel) != 0,
            "未处理的声道必须标静音，flags={:#b}",
            bus.silence_flags
        );
    }
    // The first two channels have content => not flagged silent.
    assert_eq!(bus.silence_flags & 0b11, 0, "{:#b}", bus.silence_flags);
}

/// A retired snapshot is kept while a reader is active; failure keeps the old audio and is never
/// reported as applied.
#[test]
fn snapshot_budget_counts_retired_buffers() {
    let publisher = SnapshotPublisher::new(16);
    let snapshot = || PlaybackSnapshot {
        sample_rate: 4,
        origin_sample: 0,
        left: vec![1.0, 2.0],
        right: vec![3.0, 4.0],
        covered: Vec::new(),
        _reservation: None,
    };
    publisher.publish(snapshot()).unwrap();
    let read = publisher.enter();
    assert_eq!(
        publisher.publish(snapshot()),
        Err(SnapshotError::BudgetExceeded)
    );
    assert!(!publisher.current.load(Ordering::SeqCst).is_null());
    drop(read);
}
/// With no readers, continuous automatic edits keep only the current snapshot and never exhaust
/// the budget through accumulated history.
#[test]
fn repeated_automatic_publication_reclaims_retired_buffers_off_audio_thread() {
    let publisher = SnapshotPublisher::new(32);
    for number in 0..1000 {
        publisher
            .publish(PlaybackSnapshot {
                sample_rate: 4,
                origin_sample: 0,
                left: vec![number as f32; 2],
                right: vec![number as f32; 2],
                covered: Vec::new(),
                _reservation: None,
            })
            .unwrap();
        assert_eq!(publisher.retained.lock_or_recover().0.len(), 1);
        assert_eq!(publisher.retained.lock_or_recover().1, 8);
    }
}
/// Reading the **current** snapshot must not block reclaiming a retired one (regression: a global
/// reader count never reached zero). The budget is squeezed to two snapshots and a reader spans two
/// publishes; the old implementation would exhaust the budget on the second publish.
#[test]
fn a_reader_of_the_current_snapshot_does_not_block_reclaiming_the_retired_one() {
    let publisher = SnapshotPublisher::new(32);
    let snapshot = || PlaybackSnapshot {
        sample_rate: 4,
        origin_sample: 0,
        // Left != right => no compact_mono, 16 bytes each, budget 32 = two snapshots.
        left: vec![1.; 2],
        right: vec![2.; 2],
        covered: Vec::new(),
        _reservation: None,
    };
    publisher.publish(snapshot()).unwrap();
    // r1 reads only A; A is kept alive by it after retirement.
    let r1 = publisher.enter();
    publisher.publish(snapshot()).unwrap();
    drop(r1);
    // r2 reads the **current** B and must not block reclaiming the unread A (the old global count
    // would give up reclaiming here and fill the budget).
    let r2 = publisher.enter();
    publisher.publish(snapshot()).unwrap();
    assert_eq!(
        publisher.retained.lock_or_recover().0.len(),
        2,
        "只应留下正被读的 B 与当前 C"
    );
    drop(r2);
    publisher.collect_retired();
    assert_eq!(publisher.retained.lock_or_recover().0.len(), 1);
}

/// While a reader spans a publish the old snapshot stays; after it leaves, the next non-real-time
/// pre-flight reclaims it safely.
#[test]
fn active_reader_delays_reclamation_until_next_non_realtime_boundary() {
    let publisher = SnapshotPublisher::new(64);
    let snapshot = || PlaybackSnapshot {
        sample_rate: 4,
        origin_sample: 0,
        left: vec![1.; 2],
        right: vec![1.; 2],
        covered: Vec::new(),
        _reservation: None,
    };
    publisher.publish(snapshot()).unwrap();
    let read = publisher.enter();
    publisher.publish(snapshot()).unwrap();
    assert_eq!(publisher.retained.lock_or_recover().0.len(), 2);
    drop(read);
    assert!(publisher.has_capacity(&snapshot()));
    assert_eq!(publisher.retained.lock_or_recover().0.len(), 1);
}

/// Concurrency stress: while readers enter the read region and the publisher reclaims, readers
/// must still see a valid snapshot. Safety relies on `readers.fetch_add` and
/// `registering.fetch_sub` both being SeqCst with the former first in program order; single-thread
/// tests cannot detect a relaxed ordering. Readers checksum what they read; freed memory shows up
/// as a panic or a wild checksum.
#[test]
fn concurrent_enter_and_publish_never_hand_a_reader_a_reclaimed_snapshot() {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    let publisher = Arc::new(SnapshotPublisher::new(64 * 1024));
    let stop = Arc::new(AtomicBool::new(false));
    let started = Arc::new(std::sync::Barrier::new(5));
    publisher
        .publish(PlaybackSnapshot {
            sample_rate: 4,
            origin_sample: 0,
            left: vec![0.25; 2],
            right: vec![-0.5; 2],
            covered: Vec::new(),
            _reservation: None,
        })
        .unwrap();
    let mut readers = Vec::new();
    for _ in 0..4 {
        let publisher = Arc::clone(&publisher);
        let stop = Arc::clone(&stop);
        let started = Arc::clone(&started);
        readers.push(std::thread::spawn(move || {
            let mut checksum = 0.0_f64;
            let mut observed = 0_usize;
            started.wait();
            loop {
                let read = publisher.enter();
                if let Some(snapshot) = read.snapshot() {
                    // Check inside the read region: the content must be the publisher's constant
                    // pattern; freed memory is very unlikely to still equal it everywhere.
                    assert_eq!(snapshot.sample_rate, 4);
                    assert!(snapshot.left.iter().all(|sample| *sample == 0.25));
                    assert!(snapshot.right.iter().all(|sample| *sample == -0.5));
                    checksum += snapshot.left.len() as f64;
                    observed += 1;
                }
                if stop.load(Ordering::Relaxed) {
                    break;
                }
            }
            (checksum, observed)
        }));
    }
    started.wait();
    // The publisher keeps replacing the snapshot so `reclaim` keeps trying to free retired buffers.
    for _ in 0..2000 {
        publisher
            .publish(PlaybackSnapshot {
                sample_rate: 4,
                origin_sample: 0,
                left: vec![0.25; 2],
                right: vec![-0.5; 2],
                covered: Vec::new(),
                _reservation: None,
            })
            .expect("publish stays within the concurrent budget");
    }
    stop.store(true, Ordering::Relaxed);
    let mut total = 0_usize;
    for reader in readers {
        let (_, observed) = reader.join().expect("reader thread must not panic");
        total += observed;
    }
    assert!(total > 0, "读者至少应成功进入过一次读区");
}

/// Outside the range the input passes through: the recorded stretch becomes the snapshot, the rest
/// stays host original (regression: `copy_block` wrote 0 outside the range, so "only 10 s
/// recorded" looked like a silent track). Pins both: snapshot inside, input bus outside.
#[test]
fn layered_copy_substitutes_only_the_snapshot_span() {
    let publisher = SnapshotPublisher::new(1024);
    publisher
        .publish(PlaybackSnapshot {
            sample_rate: 4,
            origin_sample: 2,
            left: vec![0.2, 0.3],
            right: vec![0.4, 0.5],
            covered: Vec::new(),
            _reservation: None,
        })
        .unwrap();
    let mut left = [0.0_f32; 4];
    let mut right = [0.0_f32; 4];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // The input bus is constant so "this frame came from the input" is recognizable.
    let input_left = [7.0_f32; 4];
    let input_right = [8.0_f32; 4];
    let input = [Some(&input_left[..]), Some(&input_right[..])];
    // Block start 0, 4 frames: snapshot covers [2,4) => 2 frames of input, then snapshot.
    assert!(unsafe {
        publisher.copy_block_layered(0, 4, &mut crate::audio_abi::output_bus(&mut bus), 4, &input)
    });
    assert_eq!(left, [7.0, 7.0, 0.2, 0.3]);
    assert_eq!(right, [8.0, 8.0, 0.4, 0.5]);
}

/// T1: frames in a hole fall back to the host original, not the zeros in the snapshot (start-up
/// bridge, gap holes and loop tailoring leave "we did not get the samples" frames; the old
/// contract output them as recorded silence).
#[test]
fn a_hole_inside_the_take_falls_back_to_the_host_signal() {
    // Coverage [0, 4096) and [4160, 8192) with a 64-frame hole at [4096, 4160). 8192 frames
    // because the snapshot must be far longer than two fade bands (`COVERAGE_START_FADE_FRAMES`
    // is 960) to leave a stable section; the default publisher is used because `new(4096)` limits
    // to 4096 **bytes**, too small for this stereo snapshot.
    let publisher = SnapshotPublisher::default();
    publisher
        .publish(PlaybackSnapshot {
            sample_rate: 48_000,
            origin_sample: 0,
            left: vec![0.2_f32; 8192],
            right: vec![0.2_f32; 8192],
            covered: vec![0..4096, 4160..8192],
            _reservation: None,
        })
        .unwrap();
    let frames = 8192;
    let mut left = vec![0.0_f32; frames];
    let mut right = vec![0.0_f32; frames];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let input_left = vec![7.0_f32; frames];
    let input_right = vec![7.0_f32; frames];
    let input = [Some(&input_left[..]), Some(&input_right[..])];
    assert!(unsafe {
        publisher.copy_block_layered_at(
            0,
            48_000,
            &mut crate::audio_abi::output_bus(&mut bus),
            0,
            frames,
            &input,
            0,
        )
    });
    // The hole center must be pure host original (neither zero nor snapshot).
    assert!(
        (left[4128] - 7.0).abs() < 1e-6,
        "hole must fall back to the host signal (saw {})",
        left[4128]
    );
    // Before and after the hole it must be the snapshot (weight 1.0 in the stable section).
    assert!(
        (left[2048] - 0.2).abs() < 1e-6,
        "before the hole the snapshot wins"
    );
    assert!(
        (left[6144] - 0.2).abs() < 1e-6,
        "after the hole the snapshot wins"
    );
}

/// The start-up ramp must be anchored on the first covered frame, not the snapshot start (the
/// last link of the "click at 0.4~0.7 s after start" bug). The snapshot content is all 0
/// (simulating "not recorded") and the host original is constant 7: with a correct anchor the
/// first covered frame is still **pure original** and falls to 0 one fade band later.
#[test]
fn the_start_ramp_anchors_on_the_first_covered_frame() {
    let frames = 8192;
    let publisher = SnapshotPublisher::default();
    publisher
        .publish(PlaybackSnapshot {
            sample_rate: 48_000,
            origin_sample: 0,
            left: vec![0.0_f32; frames],
            right: vec![0.0_f32; frames],
            // The first 4096 frames are a hole (start-up window shape); recorded content follows.
            #[allow(clippy::single_range_in_vec_init)]
            covered: vec![4096..8192],
            _reservation: None,
        })
        .unwrap();
    let mut left = vec![0.0_f32; frames];
    let mut right = vec![0.0_f32; frames];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let input_left = vec![7.0_f32; frames];
    let input_right = vec![7.0_f32; frames];
    let input = [Some(&input_left[..]), Some(&input_right[..])];
    assert!(unsafe {
        publisher.copy_block_layered_at(
            0,
            48_000,
            &mut crate::audio_abi::output_bus(&mut bus),
            0,
            frames,
            &input,
            0,
        )
    });
    // Inside the hole: pure host original.
    assert!(
        (left[1000] - 7.0).abs() < 1e-6,
        "the hole plays the host signal"
    );
    // First covered frame: ramp t=0, still pure original (with a wrong anchor it would be 0 here).
    assert!(
        (left[4096] - 7.0).abs() < 1e-3,
        "the ramp must start at the first covered frame (saw {})",
        left[4096]
    );
    // One fade band later: entirely snapshot content.
    assert!(
        left[4096 + 960].abs() < 1e-3,
        "a full fade band later the snapshot owns the signal (saw {})",
        left[4096 + 960]
    );
}

/// The hole entry must not produce a step. The criterion is the maximum difference between
/// adjacent samples (a click is a waveform step); the host original is constant and the snapshot
/// zero, so any large difference can only come from boundary handling.
#[test]
fn a_hole_never_produces_a_step() {
    let frames = 8192;
    let publisher = SnapshotPublisher::default();
    publisher
        .publish(PlaybackSnapshot {
            sample_rate: 48_000,
            origin_sample: 0,
            left: vec![0.0_f32; frames],
            right: vec![0.0_f32; frames],
            #[allow(clippy::single_range_in_vec_init)]
            covered: vec![4096..8192],
            _reservation: None,
        })
        .unwrap();
    let mut left = vec![0.0_f32; frames];
    let mut right = vec![0.0_f32; frames];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let input_left = vec![7.0_f32; frames];
    let input_right = vec![7.0_f32; frames];
    let input = [Some(&input_left[..]), Some(&input_right[..])];
    assert!(unsafe {
        publisher.copy_block_layered_at(
            0,
            48_000,
            &mut crate::audio_abi::output_bus(&mut bus),
            0,
            frames,
            &input,
            0,
        )
    });
    // Look only at the coverage boundary (two fade bands from 4096): it must be a ramp.
    let boundary = &left[4096..4096 + 1920];
    let step = boundary
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0_f32, f32::max);
    assert!(
        step < 0.05,
        "a covered edge must not step (largest adjacent delta {step})"
    );
}

/// B4: **both sides** of a coverage hole fade; the entry must not hard-cut to the original (a hole
/// mid-material has full-level music on both sides; the exit already faded, the entry did not).
#[test]
fn both_sides_of_a_hole_are_crossfaded() {
    // 8192 frames (170 ms at 48 kHz), hole at 2048..4096: stable sections far longer than a fade
    // band on both sides so the assertions are not swallowed by boundary ramps.
    let frames = 8192;
    let publisher = SnapshotPublisher::default();
    publisher
        .publish(PlaybackSnapshot {
            sample_rate: 48_000,
            origin_sample: 0,
            left: vec![0.2_f32; frames],
            right: vec![0.2_f32; frames],
            covered: vec![0..2048, 4096..8192],
            _reservation: None,
        })
        .unwrap();
    let mut left = vec![0.0_f32; frames];
    let mut right = vec![0.0_f32; frames];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let input_left = vec![7.0_f32; frames];
    let input_right = vec![7.0_f32; frames];
    let input = [Some(&input_left[..]), Some(&input_right[..])];
    assert!(unsafe {
        publisher.copy_block_layered_at(
            0,
            48_000,
            &mut crate::audio_abi::output_bus(&mut bus),
            0,
            frames,
            &input,
            0,
        )
    });
    // Stable section: after the start edge (0..960), before the hole entry ramp (1088..2048).
    assert!(
        (left[1000] - 0.2).abs() < 1e-6,
        "the stable middle of the first covered run is ours"
    );
    // The entry ramp's end is already near pure original: that is the definition of "no hard cut".
    assert!(
        (left[2047] - 7.0).abs() < 0.05,
        "the hole entry must ramp to the dry signal (saw {})",
        left[2047]
    );
    // Hole interior: pure host original (neither zero nor snapshot).
    assert!(
        (left[3000] - 7.0).abs() < 1e-6,
        "inside the hole the dry signal wins"
    );
    // Exit: the first frame is still original and the next frame does not step.
    assert!(
        (left[4096] - 7.0).abs() < 1e-6,
        "the onset starts from the dry signal"
    );
    let step = (left[4097] - left[4096]).abs();
    assert!(step < 1.0, "the onset must ramp, not step (saw {step})");
    // After the ramp (4096 + 960) the snapshot returns.
    assert!(
        (left[4096 + 968] - 0.2).abs() < 1e-6,
        "after the ramp the snapshot wins (saw {})",
        left[4096 + 968]
    );
}

/// T1: without coverage the old "whole snapshot counts as recorded" semantics hold (the ARA path
/// and old sidecars produce no coverage; an empty set is the only "unknown" expression).
#[test]
fn an_empty_coverage_keeps_the_whole_clip_semantics() {
    let publisher = SnapshotPublisher::new(1024);
    publisher
        .publish(PlaybackSnapshot {
            sample_rate: 4,
            origin_sample: 2,
            left: vec![0.2, 0.3],
            right: vec![0.4, 0.5],
            covered: Vec::new(),
            _reservation: None,
        })
        .unwrap();
    let mut left = [0.0_f32; 4];
    let mut right = [0.0_f32; 4];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let input_left = [7.0_f32; 4];
    let input_right = [8.0_f32; 4];
    let input = [Some(&input_left[..]), Some(&input_right[..])];
    assert!(unsafe {
        publisher.copy_block_layered(0, 4, &mut crate::audio_abi::output_bus(&mut bus), 4, &input)
    });
    assert_eq!(left, [7.0, 7.0, 0.2, 0.3]);
    assert_eq!(right, [8.0, 8.0, 0.4, 0.5]);
}
/// Snapshot coverage boundaries must crossfade, not step (the snapshot start can fall mid-block;
/// the old per-frame either/or made a waveform step). Input is constant 7, snapshot constant 0.2;
/// the band must transition smoothly rather than jump 7 -> 0.2.
#[test]
fn a_snapshot_coverage_edge_crossfades_instead_of_stepping() {
    let publisher = SnapshotPublisher::new(4096);
    publisher
        .publish(PlaybackSnapshot {
            sample_rate: 48_000,
            origin_sample: 64,
            left: vec![0.2_f32; 512],
            right: vec![0.2_f32; 512],
            covered: Vec::new(),
            _reservation: None,
        })
        .unwrap();
    // Block length 400: the start edge is 20 ms (960 frames at 48 kHz, clamped to 256 = half the
    // snapshot), so the band covers [-192, 320); the block must be long enough to leave a stable
    // section after the band.
    let frames = 400;
    let mut left = vec![0.0_f32; frames];
    let mut right = vec![0.0_f32; frames];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let input_left = vec![7.0_f32; frames];
    let input_right = vec![7.0_f32; frames];
    let input = [Some(&input_left[..]), Some(&input_right[..])];
    assert!(unsafe {
        publisher.copy_block_layered_at(
            0,
            48_000,
            &mut crate::audio_abi::output_bus(&mut bus),
            0,
            frames,
            &input,
            0,
        )
    });
    // Outside coverage (here [0, 64)) there are no snapshot samples => pure host original.
    assert!(
        (left[0] - 7.0).abs() < 1e-6,
        "覆盖范围之外必须还是宿主输入（实测 {}）",
        left[0]
    );
    // Not "monotonically non-increasing": under equal power, two very different amplitudes sum
    // slightly above the larger one early in the band (about 7.02), by definition. Pinned is
    // "no step": adjacent differences must be far below the 7 -> 0.2 jump.
    let max_step = left
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0_f32, f32::max);
    assert!(
        max_step < 0.2,
        "边界必须平滑过渡，不得出现阶跃（实测最大相邻差 {max_step}，阶跃会是 6.8）"
    );
    assert!(
        (left[350] - 0.2).abs() < 1e-6,
        "起点过渡带之后必须已经是纯快照（实测 {}）",
        left[350]
    );
    // Start edge width 256, so `coverage_start + 128` is the band midpoint.
    assert!(
        left[192] > 0.2 && left[192] < 7.0,
        "起点过渡带正中必须是混合值，而不是二选一（实测 {}）",
        left[192]
    );
    // T16: the start edge is an equal-power mix (uncorrelated sides; linear would dip -3.9 dB).
    // Equal power needs `out² + in² == 1`: recover the measured gains and verify.
    {
        // Start edge width 256 (clamped to 512/2): position 192 is t = 0.5; under equal power both
        // gains are sin(pi/4) = cos(pi/4) ~ 0.7071.
        let gain = std::f32::consts::FRAC_1_SQRT_2;
        let expected = 7.0 * gain + 0.2 * gain;
        assert!(
            (left[192] - expected).abs() < 0.05,
            "起点边必须是等功率混合（期望 {expected}，实测 {}）；线性混合会给出 3.6，\
                 那正是用户听到的能量凹陷",
            left[192]
        );
    }
}

/// A copy with an output offset covers only the requested sub-range.
#[test]
fn copy_block_at_writes_only_the_requested_output_range() {
    let publisher = SnapshotPublisher::new(1024);
    publisher
        .publish(PlaybackSnapshot {
            sample_rate: 4,
            origin_sample: 0,
            left: vec![1.0, 2.0, 3.0, 4.0],
            right: vec![5.0, 6.0, 7.0, 8.0],
            covered: Vec::new(),
            _reservation: None,
        })
        .unwrap();
    let mut left = [9.0_f32; 6];
    let mut right = [9.0_f32; 6];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // SAFETY: the output plane provides 6 frames; writes [2, 6).
    assert!(unsafe {
        publisher.copy_block_at(0, 4, &mut crate::audio_abi::output_bus(&mut bus), 2, 4)
    });
    assert_eq!(left, [9.0, 9.0, 1.0, 2.0, 3.0, 4.0]);
    assert_eq!(right, [9.0, 9.0, 5.0, 6.0, 7.0, 8.0]);
}

/// Input and output offsets of a layered copy are independent.
#[test]
fn layered_copy_uses_independent_input_and_output_offsets() {
    let publisher = SnapshotPublisher::new(16);
    publisher
        .publish(PlaybackSnapshot {
            sample_rate: 4,
            origin_sample: 2,
            left: vec![0.2, 0.3],
            right: vec![0.4, 0.5],
            covered: Vec::new(),
            _reservation: None,
        })
        .unwrap();
    let mut left = [9.0_f32; 5];
    let mut right = [9.0_f32; 5];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let input_left = [0.0_f32, 1.0, 2.0, 3.0, 4.0, 5.0];
    let input_right = [10.0_f32, 11.0, 12.0, 13.0, 14.0, 15.0];
    let input = [Some(&input_left[..]), Some(&input_right[..])];
    // SAFETY: input and output both provide offset + frames of length.
    assert!(unsafe {
        publisher.copy_block_layered_at(
            2,
            4,
            &mut crate::audio_abi::output_bus(&mut bus),
            1,
            4,
            &input,
            2,
        )
    });
    // [0] keeps its value; [1..3) take the snapshot; [3..5) take input indices 4, 5.
    assert_eq!(left, [9.0, 0.2, 0.3, 4.0, 5.0]);
    assert_eq!(right, [9.0, 0.4, 0.5, 14.0, 15.0]);
}

/// With no snapshot the whole block takes the input: "just recorded, synthesis not ready" is host
/// original, not silence (the last fallback so something is audible in every intermediate state).
#[test]
fn layered_copy_falls_back_to_the_input_without_a_snapshot() {
    let publisher = SnapshotPublisher::new(1024);
    let mut left = [0.0_f32; 2];
    let mut right = [0.0_f32; 2];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    let input_left = [0.5_f32; 2];
    // Mono input (right plane missing) => both output channels take the left.
    let input = [Some(&input_left[..]), None];
    assert!(!unsafe {
        publisher.copy_block_layered(0, 4, &mut crate::audio_abi::output_bus(&mut bus), 2, &input)
    });
    assert_eq!(left, [0.5, 0.5]);
    assert_eq!(right, [0.5, 0.5]);
    assert_eq!(bus.silence_flags, 0, "有非零输出就不该报静音");
}
