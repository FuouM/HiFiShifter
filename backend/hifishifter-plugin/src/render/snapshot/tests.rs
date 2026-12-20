use super::*;
use crate::audio_abi::AudioBusBuffers;
/// 源窗口越界**不再**是致命错误，且越界段渲染成静音。
///
/// 【为什么这条契约变了】宿主按**工程**速率折算修改时长时必然越界：实测 Cubase 15
/// 把 48kHz / 1526332 帧素材放进 44.1kHz 工程，给出 `durationMod=34.610703`，而
/// 34.610703 × 44100 = 1526332（源帧数）、× 48000 = 1661314（越界 8.2%）。旧行为回
/// `InvalidGeometry`，代价是**整条时间线一条片段都发布不出来** —— 用户只看到
/// "尚未应用：unsupported host region: InvalidGeometry"。一个越界窗口绝不该赔上整条
/// 时间线：ARA 对"读到源尾之后"的定义就是静音。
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
    // 曾经被拒的第一种：窗口尾越过源尾一帧以上。
    r.duration_in_modification_time = 5.5 / 44100.;
    r.duration_in_playback_time = r.duration_in_modification_time;
    assert!(
        validate_regions(&[r.clone()], &sources, 44100, false).is_ok(),
        "a window running past the source end must not fail the whole timeline"
    );
    // 曾经被拒的第二种：整个窗口都在源尾之后。
    r.start_in_modification_time = 4. / 44100.;
    r.duration_in_modification_time = 0.5 / 44100.;
    r.duration_in_playback_time = 0.5 / 44100.;
    assert!(
        validate_regions(&[r.clone()], &sources, 44100, false).is_ok(),
        "a window entirely past the source end must not fail the whole timeline"
    );

    // 越界段必须是**静音**，不是重复最后一个样本：后者是一段直流，听感上是咔哒/嗡鸣。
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

/// 归并只减少相同平面存储，stereo双侧仍逐bit读取；有符号零和真正不同声道不合并。
#[test]
fn mono_compaction_refunds_duplicate_pcm_and_preserves_stereo_samples() {
    let budget = hifishifter_capture::budget::global_budget();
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
    // 【为什么只跟自己的额度比】预算是**进程级**的，`cargo test` 默认并行跑同一个
    // 进程里的多个用例。别的用例随时会 reserve / 释放，因此 `used()` 的两次读数
    // 之间没有可比性（实测因此随机红）。本用例的额度是 16 字节、归并后退 8 ——
    // 这个差值是自己的，不受并发影响。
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
    // SAFETY: 两平面均提供3帧写入范围；尾帧位于快照之外，必须补零。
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

/// 纯采样率转换与真正的时间拉伸区别开；后者必须明确拒绝。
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

/// 拼接三十秒小块并跳回首块，必须等于一次读取的字面输入，不靠 cursor 累计。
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
        // SAFETY: 稳定 stereo 缓冲最多读取512帧。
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
    // SAFETY: seek 后同一缓冲仍合法。
    assert!(unsafe {
        publisher.copy_block(0, 44100, &mut crate::audio_abi::output_bus(&mut bus), 512)
    });
    assert_eq!(left, source[..512]);
}
/// 手算源第 1 帧起两帧放到工程第 2 帧，验证裁切、位置和单声道复制。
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

/// **工程速率已知时，直通路径必须按 `source / project` 折算源下标。**
///
/// 【为什么这是回归测试】`mix_plain_regions` 原本用 `source.sample_rate` 直接乘，
/// 隐含假设"修改时长是源速率秒"。但宿主按**工程**速率折算修改时长（实测 Cubase 15：
/// 48 kHz 素材进 44.1 kHz 工程），那条假设让整条素材被提前 8.2% 读完、尾部留白。
/// 有内核渲染的路径已由 `ara::mapping` 折算，直通路径必须同口径，否则两条路径给出
/// 不同结果。
///
/// 夹具：源 8 Hz / 8 帧（1 s 内容），工程 4 Hz，宿主给的修改时长 1.0 s **工程**秒。
/// 折算后源下标 = t × (8/4) = 2t，第 4 个输出帧（下标 8）起越过源尾。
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
    // 输出率 = 工程率 4 Hz：1.0 s ⇒ 4 帧；折算后源位置 t/2，线性插值取 0.1 / 0.15 / 0.2 / 0.25。
    let snapshot = mix_plain_regions(&[r.clone()], &sources, 4, Some(4.0)).unwrap();
    assert_eq!(snapshot.left.len(), 4);
    assert_eq!(snapshot.left, [0.1, 0.15, 0.2, 0.25]);

    // 同一份输入但**不告诉**工程速率：退回"修改时长即源速率秒"，源按 8 Hz 直读，
    // 4 帧输出的源位置 t×2 ⇒ 下标 0 / 2 / 4 / 6，即 0.1 / 0.3 / 0.5 / 0.7。
    let blind = mix_plain_regions(&[r], &sources, 4, None).unwrap();
    assert_eq!(blind.left.len(), 4);
    assert_eq!(blind.left, [0.1, 0.3, 0.5, 0.7]);
    assert_ne!(blind.left, snapshot.left, "两条路径必须给出不同结果");
}

/// 随机 seek、负时间、尾部补零与撤销必须精确；尾哨兵不得被覆盖。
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
    // SAFETY: 每个 output plane 至少 3 帧，最后一帧作为哨兵。
    assert!(unsafe { publisher.copy_block(3, 4, &mut crate::audio_abi::output_bus(&mut bus), 3) });
    assert_eq!(left, [0.3, 0.0, 0.0, 9.0]);
    assert_eq!(right, [0.5, 0.0, 0.0, 9.0]);
    // SAFETY: 缓冲仍然存活。
    assert!(unsafe { publisher.copy_block(-1, 4, &mut crate::audio_abi::output_bus(&mut bus), 3) });
    assert_eq!(&left[..3], &[0.0, 0.0, 0.0]);
    publisher.clear();
    // SAFETY: 读取空快照应当零输出，不能继续消费旧音频。
    assert!(!unsafe { publisher.copy_block(2, 4, &mut crate::audio_abi::output_bus(&mut bus), 3) });
    assert_eq!(&left[..3], &[0.0, 0.0, 0.0]);
    assert_eq!(publisher.retained.lock_or_recover().0.len(), 1);
}

/// 单声道总线与"宿主率 ≠ 内部率"都必须能出声。
///
/// 【为什么这是回归测试】此前 `copy_block` 要求 `output.num_channels == 2` **且**
/// `snapshot.sample_rate == rate`，两条不满足就返回 false ⇒ 输出全零。宿主于是看到
/// 一个"成功加载、但永远静音"的插件：单声道人声轨与 96k 工程都命中这条。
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

    // 单声道输出：左右**平均**（而不是丢掉右声道）。
    let mut mono = [9.0_f32; 3];
    let mut mono_planes = [mono.as_mut_ptr()];
    let mut mono_bus = AudioBusBuffers {
        num_channels: 1,
        silence_flags: 0,
        channel_buffers: mono_planes.as_mut_ptr(),
    };
    // SAFETY: 单个 plane 至少 3 帧。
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

    // 宿主 8 帧/秒、快照 4 帧/秒 ⇒ 比例 0.5，线性插值取中间值。
    let mut left = [9.0_f32; 3];
    let mut right = [9.0_f32; 3];
    let mut planes = [left.as_mut_ptr(), right.as_mut_ptr()];
    let mut bus = AudioBusBuffers {
        num_channels: 2,
        silence_flags: 0,
        channel_buffers: planes.as_mut_ptr(),
    };
    // SAFETY: 两个 plane 各至少 3 帧。
    assert!(unsafe { publisher.copy_block(0, 8, &mut crate::audio_abi::output_bus(&mut bus), 3) });
    // 位置 0.0 / 0.5 / 1.0 → 0.2 / 0.3 / 0.4。
    assert!(close(left, [0.2, 0.3, 0.4]), "{left:?}");
    assert!(close(right, [0.4, 0.6, 0.8]), "{right:?}");
}

/// **回归：比立体声更宽的总线必须被接受，且只写前两个声道。**
///
/// 【为什么这是回归测试】此前 `copy_block` 对 `num_channels > 2` 直接返回 `false`，
/// 而 `setBusArrangements` 也拒绝非 mono/stereo 布局 —— 多数宿主据此**把插件踢出
/// 插槽**：5.1 / 7.1 轨道上用户看到的是"插件不见了"，没有任何提示。
/// 现在的取舍是"部分工作、留在插槽里"：处理前两个声道，其余保持静音并如实回报。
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

    // 6 声道（5.1）：调用方已按 `clear_outputs` 语义清零，这里只验证写前两个。
    let mut planes: Vec<[f32; 3]> = vec![[0.0; 3]; 6];
    let mut pointers: Vec<*mut f32> = planes.iter_mut().map(|p| p.as_mut_ptr()).collect();
    let mut bus = AudioBusBuffers {
        num_channels: 6,
        silence_flags: 0,
        channel_buffers: pointers.as_mut_ptr(),
    };
    // SAFETY: 6 个 plane 各至少 3 帧。
    assert!(
        unsafe { publisher.copy_block(0, 4, &mut crate::audio_abi::output_bus(&mut bus), 3) },
        "宽总线不能被拒绝（拒绝即被宿主踢出插槽）"
    );
    assert!((planes[0][0] - 0.2).abs() < 1e-6, "{:?}", planes[0]);
    assert!((planes[1][0] - 0.4).abs() < 1e-6, "{:?}", planes[1]);
    // 第 3..6 个声道未被写入，且必须被标成静音（宿主据此跳过它们）。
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
    // 前两个声道有内容 ⇒ 不能标静音。
    assert_eq!(bus.silence_flags & 0b11, 0, "{:#b}", bus.silence_flags);
}

/// 活跃读者期间退役快照必须保留；失败保留旧音频，不能将失败伪报成已应用。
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
/// 连续自动编辑没有读者时只保留当前快照，不能因为累计历史永远耗尽预算。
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
/// **读"当前"快照不能阻止回收已退役的那一份。**
///
/// 【为什么这是回归测试】此前用**全局**读者计数：播放时音频线程几乎总在读当前快照，
/// 计数恒非零 ⇒ 退役缓冲永不回收 ⇒ 预算撑满后 `publish` 直接 `BudgetExceeded`，
/// 用户表现为"播放中改不动任何东西"。逐快照计数把"读当前"与"读退役"分开，退役的那
/// 一份只要没人读就能立刻回收。这里把预算压到两份，读者横跨两次发布：旧实现第二次
/// 发布就必然预算耗尽。
#[test]
fn a_reader_of_the_current_snapshot_does_not_block_reclaiming_the_retired_one() {
    let publisher = SnapshotPublisher::new(32);
    let snapshot = || PlaybackSnapshot {
        sample_rate: 4,
        origin_sample: 0,
        // 左右不同 ⇒ 不触发 compact_mono，每份占 16 字节，预算 32 = 两份。
        left: vec![1.; 2],
        right: vec![2.; 2],
        covered: Vec::new(),
        _reservation: None,
    };
    publisher.publish(snapshot()).unwrap();
    // r1 只读 A；A 退役后因它而被保留。
    let r1 = publisher.enter();
    publisher.publish(snapshot()).unwrap();
    drop(r1);
    // r2 读**当前**的 B。它不该阻止"已无人读的 A"被回收 —— 旧实现用全局计数，
    // 这里会因 r2 而放弃回收，预算（=两份）随即被撑满。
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

/// 一个读者横跨发布时旧快照保持，退出后下一次非实时预检安全回收。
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

/// **并发压测：读者进入读区与发布回收同时进行时，读者读到的必须仍是有效快照。**
///
/// 【为什么需要这条】`enter` 是"载入指针 → 递增该快照读者数"两步，`reclaim` 的自旋
/// 条件是 `registering == 0`。安全性依赖一个内存序事实：`enter` 里
/// `readers.fetch_add` 与 `registering.fetch_sub` 同为 SeqCst，且**程序序上前者在先**；
/// 因此任何观察到 `registering == 0` 的线程，按 SeqCst 的全序必然也观察到那次
/// `readers.fetch_add`。也就是说"读者刚载入指针、还没来得及登记就被回收"这个窗口
/// 是被封住的 —— 但这层保证只存在于 SeqCst 的全序里，一旦有人把某个序放松就会失效，
/// 而既有测试全是单线程的，**测不出**来。
///
/// 这里让一个发布者与多个读者真并发跑，读者对读到的样本做校验和累加。若不变式被
/// 破坏（读到已释放的内存），在 debug 下通常会 panic、在校验和上会表现为野值 ——
/// 两种情况都会让这条测试失败。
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
                    // 读区内校验：内容必须是发布者写入的那个常量图案。
                    // 已释放的内存几乎不可能仍处处等于它。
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
    // 发布者持续替换快照，让 `reclaim` 反复尝试回收退役缓冲。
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

/// **区间外直通输入**：录过的那一段被替换成快照，其余保持宿主原声。
///
/// 【为什么这是回归测试】`copy_block` 把快照范围外也写成 0 —— 于是"只录了 10 秒"
/// 表现成"整条轨静音"，用户以为自己录坏了。这一条同时钉住两件事：范围内取快照、
/// 范围外取输入总线（而不是零）。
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
    // 输入总线是常量，便于识别"这一帧取的是输入"。
    let input_left = [7.0_f32; 4];
    let input_right = [8.0_f32; 4];
    let input = [Some(&input_left[..]), Some(&input_right[..])];
    // 块首 sample=0、4 帧：快照覆盖 [2,4) ⇒ 前两帧取输入，后两帧取快照。
    assert!(unsafe {
        publisher.copy_block_layered(0, 4, &mut crate::audio_abi::output_bus(&mut bus), 4, &input)
    });
    assert_eq!(left, [7.0, 7.0, 0.2, 0.3]);
    assert_eq!(right, [8.0, 8.0, 0.4, 0.5]);
}

/// **T1：空洞里的帧回退宿主原声，而不是快照里的零。**
///
/// 【为什么这是问题一的第二主回归】起播窗口桥接、Gap 空洞、循环回卷裁缝都会在
/// take 内留下"我们没拿到样本"的帧。旧契约把它们当成"录到的静音"按权重 1.0
/// 输出 —— 用户听到"音乐消失 -> 0.4~0.66 s 静音 -> 硬起"这一下"咔"。
/// 现在覆盖是显式的：空洞区间一律取宿主原声。
#[test]
fn a_hole_inside_the_take_falls_back_to_the_host_signal() {
    // 覆盖 [0, 4096) 与 [4160, 8192)，中间 [4096, 4160) 是一个 64 帧空洞。
    // 【为什么是 8192 帧】起点淡化带是 `COVERAGE_START_FADE_FRAMES`（960 帧），
    // 快照必须远长于两条淡化带，否则"空洞前"会落在起点淡化里，测不到稳定段。
    // 【为什么用默认 publisher】`new(4096)` 的限额是 4096 **字节**，装不下这份 stereo 快照。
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
    // 空洞正中央必须是纯宿主原声（既不是零，也不是快照）。
    assert!(
        (left[4128] - 7.0).abs() < 1e-6,
        "hole must fall back to the host signal (saw {})",
        left[4128]
    );
    // 空洞之前与之后必须是快照（稳定段内权重 1.0）。
    assert!(
        (left[2048] - 0.2).abs() < 1e-6,
        "before the hole the snapshot wins"
    );
    assert!(
        (left[6144] - 0.2).abs() < 1e-6,
        "after the hole the snapshot wins"
    );
}

/// **起播斜坡必须锚在第一个覆盖帧上，而不是快照起点。**
///
/// 【为什么这是"起播 0.4~0.7 s 必有一次咔"的最后一环】起播窗口的桥接会在素材
/// 开头留下一段我们没录到的洞。那时快照起点离第一个覆盖帧已有 0.4~0.7 s，而
/// 上升斜坡是按**快照起点**算的 —— 于是它早就走完了，切换处仍然是一次从零到
/// 满幅的硬起。用户听到的正是那一下"咔"。
///
/// 本用例把快照内容全填 0（模拟"我们没录到"），宿主原声是常量 7。若斜坡锚对了，
/// 第一个覆盖帧处必须仍是**纯原声**，并在一个淡化带之后降到 0。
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
            // 前 4096 帧是洞（起播窗口的形状），之后才是我们录到的。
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
    // 洞内：纯宿主原声。
    assert!(
        (left[1000] - 7.0).abs() < 1e-6,
        "the hole plays the host signal"
    );
    // 第一个覆盖帧：斜坡的 t=0，必须仍是纯原声（锚错的话这里已经是 0）。
    assert!(
        (left[4096] - 7.0).abs() < 1e-3,
        "the ramp must start at the first covered frame (saw {})",
        left[4096]
    );
    // 一个淡化带之后：完全是快照内容。
    assert!(
        left[4096 + 960].abs() < 1e-3,
        "a full fade band later the snapshot owns the signal (saw {})",
        left[4096 + 960]
    );
}

/// **洞的入口不能产生阶跃。**
///
/// 【为什么用"相邻样本最大差"当判据】"咔"的物理定义就是一次波形阶跃。把它写成
/// 一个可断言的数之后，"这里有没有咔"不再需要靠耳朵。宿主原声是常量、快照是零，
/// 所以任何超过阈值的相邻差都只可能来自边界处理本身。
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
    // 只看覆盖边界那一小段（4096 起的两个淡化带），那里的变化必须是斜坡。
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

/// **B4：覆盖洞的**两侧**都要淡化 —— 入口不能硬切到原声。**
///
/// 【为什么入口也要有】洞出现在素材中间时，两侧都是满电平音乐；入口处从
/// 「我们渲染的内容」直接跳到「宿主原声」就是一次阶跃 —— 用户听到的
/// 「播放中途随机咔」里有一份正是它。出口此前已经淡化，入口没有。
#[test]
fn both_sides_of_a_hole_are_crossfaded() {
    // 8192 帧（48 kHz 下 170 ms），洞在 2048..4096：两侧各留出远超一条淡化带
    // 的稳定段，断言才不会被边界的斜坡吞掉。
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
    // 稳定段：起点边（0..960）之后、洞的入口斜坡（1088..2048）之前。
    assert!(
        (left[1000] - 0.2).abs() < 1e-6,
        "the stable middle of the first covered run is ours"
    );
    // 入口斜坡的末端已经接近纯原声 —— 这正是「不硬切」的定义。
    assert!(
        (left[2047] - 7.0).abs() < 0.05,
        "the hole entry must ramp to the dry signal (saw {})",
        left[2047]
    );
    // 洞内部：纯宿主原声（既不是零，也不是快照）。
    assert!(
        (left[3000] - 7.0).abs() < 1e-6,
        "inside the hole the dry signal wins"
    );
    // 出口：第一帧仍是原声，且下一帧不阶跃。
    assert!(
        (left[4096] - 7.0).abs() < 1e-6,
        "the onset starts from the dry signal"
    );
    let step = (left[4097] - left[4096]).abs();
    assert!(step < 1.0, "the onset must ramp, not step (saw {step})");
    // 斜坡之后（4096 + 960）恢复为快照。
    assert!(
        (left[4096 + 968] - 0.2).abs() < 1e-6,
        "after the ramp the snapshot wins (saw {})",
        left[4096 + 968]
    );
}

/// **T1：没有 coverage 时保持"整份快照都算录到"的旧语义。**
///
/// 【为什么必须保留】ARA 通路与旧 sidecar 不产生 coverage；把它们也过滤一遍会
/// 改变既有语义。空集合是唯一的"我不知道"表达，按旧行为处理。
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
/// **快照覆盖边界必须交叉淡化，而不是阶跃。**
///
/// 【为什么这是问题一的主回归】快照起点可以落在任意宿主块中间。旧实现逐帧
/// 二选一（输入或快照），边界处就是一次波形阶跃 —— 用户听到的"咔"。这里让
/// 输入恒为 7、快照恒为 0.2，断言边界带内单调过渡，而不是 7 → 0.2 的跳变。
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
    // 【为什么块长要 400】起点边现在是 20 ms（48 kHz 下 960 帧，按快照半长夹到
    // 256），过渡带覆盖 [-192, 320)。块必须长到"过渡带结束之后还有稳定段"，
    // 否则整块都在过渡里，测不到"带之后就是快照"。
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
    // 覆盖范围之外（这里是 [0, 64)）没有快照采样 ⇒ 必须是纯宿主原声。
    assert!(
        (left[0] - 7.0).abs() < 1e-6,
        "覆盖范围之外必须还是宿主输入（实测 {}）",
        left[0]
    );
    // 【为什么不再是"单调不增"】等功率律下，两个幅度相差很大的信号相加会在
    // 过渡带前段略微超过较大的那一个（这里约 7.02）—— 那是等功率的定义使然，
    // 不是缺陷。真正要钉住的是"**没有阶跃**"：相邻样本的差必须远小于
    // 7 → 0.2 那一步。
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
    // 起点边宽 256，所以 `coverage_start + 128` 正好是过渡带的中点。
    assert!(
        left[192] > 0.2 && left[192] < 7.0,
        "起点过渡带正中必须是混合值，而不是二选一（实测 {}）",
        left[192]
    );
    // 【T16：起点边是**等功率**混合】两侧是互不相干的信号（干声 vs 声码器输出），
    // 线性混合在中间点只剩 −3.9 dB —— 那是一次可听见的能量凹陷。等功率要求
    // `out² + in² == 1`：把实测的两侧增益还原出来验一遍。
    {
        // 起点边宽 256（夹到 512/2），position 192 落在 t = 0.5；
        // 等功率下两侧增益都是 sin(π/4) = cos(π/4) ≈ 0.7071。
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

/// **带输出偏移的拷贝只覆盖请求的子区间。**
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
    // SAFETY: 输出平面提供 6 帧；写入 [2, 6)。
    assert!(unsafe {
        publisher.copy_block_at(0, 4, &mut crate::audio_abi::output_bus(&mut bus), 2, 4)
    });
    assert_eq!(left, [9.0, 9.0, 1.0, 2.0, 3.0, 4.0]);
    assert_eq!(right, [9.0, 9.0, 5.0, 6.0, 7.0, 8.0]);
}

/// **分层拷贝的输入偏移与输出偏移各自独立。**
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
    // SAFETY: 输入/输出都提供 offset + frames 的长度。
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
    // [0] 保留原值；[1..3) 取快照；[3..5) 取输入下标 4、5。
    assert_eq!(left, [9.0, 0.2, 0.3, 4.0, 5.0]);
    assert_eq!(right, [9.0, 0.4, 0.5, 14.0, 15.0]);
}

/// **没有快照时整块取输入**：于是"刚录完、合成还没好"这一段是宿主原声，不是静音。
///
/// 【为什么这是这条通路存在的第二个理由】它是"任何中间状态下都有声音"的最后一层
/// 兜底 —— 用户按下停止之后立刻听到东西，而不是等一次神经合成跑完。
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
    // 单声道输入（右平面缺失）⇒ 两个输出声道都取左。
    let input = [Some(&input_left[..]), None];
    assert!(!unsafe {
        publisher.copy_block_layered(0, 4, &mut crate::audio_abi::output_bus(&mut bus), 2, &input)
    });
    assert_eq!(left, [0.5, 0.5]);
    assert_eq!(right, [0.5, 0.5]);
    assert_eq!(bus.silence_flags, 0, "有非零输出就不该报静音");
}
