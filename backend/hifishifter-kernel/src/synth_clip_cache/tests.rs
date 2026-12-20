use super::{
    compute_param_hash, compute_rendered_clip_hash, compute_rendered_clip_hash_excluding,
    get_latest_rendered_pcm, global_rendered_clip_cache, HashExclusions, RenderedClipCacheEntry,
    RenderedClipCacheKey, RenderedClipHashInput,
};
use crate::sync::MutexExt;

// 运行时拉伸设置是**进程级全局**，而渲染键会把它混进哈希：算键的测试必须持读锁，
// 改写该全局的测试持写锁（读锁之间不互斥，因此不影响并行度）。
// 锁本身与完整理由见 `crate::render_key::test_locks` —— 该锁上提到那里，
// 是为了让**其它模块**（如 `audio::mixdown` 的导出复用往返测试）也能遵守同一约定。
use crate::render_key::test_locks::{lock_stretch_global_read, lock_stretch_global_write};

/// 测试夹具：持有全部"按值"输入，供各断言按字段变体构造哈希输入。
struct Fixture {
    pitch_edit: Vec<f32>,
    pitch_orig: Vec<f32>,
    extra_curves: std::collections::HashMap<String, Vec<f32>>,
    extra_params: std::collections::HashMap<String, f64>,
    formant_morph: Option<crate::state::ClipFormantMorph>,
    input_pitch_curve: Option<Vec<f32>>,
}

impl Fixture {
    fn new() -> Self {
        Self {
            pitch_edit: vec![60.0, 61.0, 62.0],
            pitch_orig: vec![64.0, 65.0, 66.0],
            extra_curves: std::collections::HashMap::new(),
            extra_params: std::collections::HashMap::new(),
            formant_morph: None,
            input_pitch_curve: None,
        }
    }

    fn input(&self) -> RenderedClipHashInput<'_> {
        RenderedClipHashInput {
            clip_id: "clip-1",
            source_path: "demo.wav",
            source_file_mtime: None,
            source_file_fingerprint: None,
            active_take_id: None,
            renderer_id: "nsf_hifigan_onnx",
            start_frame: 0,
            end_frame: 48_000,
            sample_rate: 48_000,
            playback_rate: 1.0,
            reversed: false,
            loop_enabled: false,
            channel_mode: 0,
            source_range_q: (0, 1_000),
            pitch_edit: &self.pitch_edit,
            pitch_orig: Some(&self.pitch_orig),
            frame_period_ms: 5.0,
            extra_curves: &self.extra_curves,
            extra_params: &self.extra_params,
            formant_morph: self.formant_morph.as_ref(),
            input_pitch_curve: self.input_pitch_curve.as_deref(),
            compose_enabled: true,
            scale_signature: "",
            source_file_size: None,
        }
    }

    fn hash(&self) -> u64 {
        compute_rendered_clip_hash(&self.input())
    }
}

#[test]
fn rendered_clip_hash_changes_when_formant_morph_changes() {
    let _stretch = lock_stretch_global_read();
    let mut fixture = Fixture::new();
    fixture.formant_morph = Some(crate::state::ClipFormantMorph {
        enabled: true,
        target_f1_hz: 700.0,
        target_f2_hz: 1_400.0,
        strength: 0.55,
    });
    let hash_a = fixture.hash();
    fixture.formant_morph = Some(crate::state::ClipFormantMorph {
        enabled: true,
        target_f1_hz: 900.0,
        target_f2_hz: 1_400.0,
        strength: 0.55,
    });
    assert_ne!(hash_a, fixture.hash());
}

/// 整 clip 级哈希同样要吃到 hold-last 末值：clip 窗口整段落在曲线末尾之后时
/// （曲线是撤销残留 / 曲线挂在别的轨道段上），渲染仍按末值进行。此前切片为空，
/// 改末值命中的是**磁盘缓存**里按旧末值渲染的条目 —— 重启后照样命中。
#[test]
fn rendered_clip_hash_includes_the_held_last_value_when_the_window_lies_past_the_curve() {
    let _stretch = lock_stretch_global_read();
    let mut fixture = Fixture::new();
    // 曲线按 frame_period_ms=5ms 采样：40 点 = 0.2s；窗口挪到 [2s, 3s)。
    fixture
        .extra_curves
        .insert("hifigan_tension".into(), vec![0.0; 40]);
    let mut input = fixture.input();
    input.start_frame = 48_000 * 2;
    input.end_frame = 48_000 * 3;
    let hash_a = compute_rendered_clip_hash(&input);

    fixture.extra_curves.insert("hifigan_tension".into(), {
        let mut v = vec![0.0f32; 39];
        v.push(80.0);
        v
    });
    let mut input = fixture.input();
    input.start_frame = 48_000 * 2;
    input.end_frame = 48_000 * 3;
    assert_ne!(
        hash_a,
        compute_rendered_clip_hash(&input),
        "the held last value drives the whole-clip render; editing it MUST invalidate"
    );
}

#[test]
fn rendered_clip_hash_changes_when_reversed_changes() {
    let _stretch = lock_stretch_global_read();
    // 反转（倒放）在同一源窗口下产生完全不同的 PCM：漏掉此维度会让
    // "反转开关"直接命中旧渲染结果。
    let fixture = Fixture::new();
    let forward = fixture.hash();
    let mut input = fixture.input();
    input.reversed = true;
    let reversed = compute_rendered_clip_hash(&input);
    assert_ne!(forward, reversed);
}

#[test]
fn rendered_clip_hash_changes_when_source_identity_changes() {
    let _stretch = lock_stretch_global_read();
    // 源文件内容指纹 / 活跃 Take：持久化缓存必须能识别"同路径不同内容"、
    // "同 Clip 换 Take"。
    let fixture = Fixture::new();
    let base = fixture.hash();

    let mut with_fingerprint = fixture.input();
    with_fingerprint.source_file_fingerprint = Some(0x1122_3344_5566_7788);
    assert_ne!(base, compute_rendered_clip_hash(&with_fingerprint));

    let mut with_mtime = fixture.input();
    with_mtime.source_file_mtime = Some(1_700_000_000);
    assert_ne!(base, compute_rendered_clip_hash(&with_mtime));

    let mut with_take = fixture.input();
    with_take.active_take_id = Some("take-2");
    assert_ne!(base, compute_rendered_clip_hash(&with_take));
}

#[test]
fn rendered_clip_hash_changes_when_pitch_orig_changes() {
    let _stretch = lock_stretch_global_read();
    // pitch_orig 是渲染输入的一部分（pitch_orig + pitch_edit 共同决定音高）。
    // 重新分析 / 更换分析算法后 pitch_edit 可能不变，只哈希 pitch_edit 会
    // 命中旧渲染结果。
    let mut fixture = Fixture::new();
    let base = fixture.hash();
    fixture.pitch_orig[1] = 72.0;
    assert_ne!(base, fixture.hash());
}

/// 排除变体的语义：排除某项必须真的改变哈希，未排除的项必须不影响结果。
///
/// 这是归因诊断可信的前提 —— 如果"排除 pitch_orig"与全量哈希相同，那么
/// 用排除法反推漂移字段就毫无意义。
#[test]
fn exclusion_variants_isolate_their_own_input() {
    let _stretch = lock_stretch_global_read();
    // 夹具默认不设"输入 pitch 曲线"与源身份，而它们正是诊断候选之一 ——
    // 必须补上，否则"排除后哈希不变"只是因为该字段本就缺席，什么也没测到。
    let mut fixture = Fixture::new();
    fixture.input_pitch_curve = Some(vec![67.0, 68.0]);
    let mut input = fixture.input();
    input.source_file_mtime = Some(1_700_000_000);
    input.source_file_fingerprint = Some(0x1122_3344_5566_7788);
    input.source_file_size = Some(4_194_304);

    let base = compute_rendered_clip_hash(&input);

    // 每个候选排除项都产出与全量不同的哈希（说明该项确实参与了混入）。
    for (label, exclusions) in HashExclusions::DIAGNOSTIC_CANDIDATES {
        assert_ne!(
            base,
            compute_rendered_clip_hash_excluding(&input, exclusions),
            "排除 {label} 后哈希未变化，说明该字段根本没进键"
        );
    }

    // 全量口径必须与 `compute_rendered_clip_hash` 完全一致（单一实现）。
    assert_eq!(
        base,
        compute_rendered_clip_hash_excluding(&input, HashExclusions::NONE)
    );

    // 排除是**逐项独立**的：改变 pitch_orig 后，"排除 pitch_orig"的变体
    // 必须保持不变（这正是归因能指出漂移字段的原理）。
    let mut drifted = Fixture::new();
    drifted.pitch_orig[1] = 72.0;
    drifted.input_pitch_curve = fixture.input_pitch_curve.clone();
    let mut drifted_input = drifted.input();
    drifted_input.source_file_mtime = input.source_file_mtime;
    drifted_input.source_file_fingerprint = input.source_file_fingerprint;
    drifted_input.source_file_size = input.source_file_size;

    let exclude_pitch_orig = HashExclusions {
        pitch_orig: true,
        ..HashExclusions::NONE
    };
    assert_eq!(
        compute_rendered_clip_hash_excluding(&input, exclude_pitch_orig),
        compute_rendered_clip_hash_excluding(&drifted_input, exclude_pitch_orig),
        "排除 pitch_orig 后，pitch_orig 的漂移不应再影响哈希"
    );
    // 而排除别的字段时，pitch_orig 的漂移仍然可见。
    let exclude_source = HashExclusions {
        source_identity: true,
        ..HashExclusions::NONE
    };
    assert_ne!(
        compute_rendered_clip_hash_excluding(&input, exclude_source),
        compute_rendered_clip_hash_excluding(&drifted_input, exclude_source)
    );
}

/// 源身份排除：mtime / 指纹 / 大小三者必须同时被排除。
#[test]
fn source_identity_exclusion_covers_mtime_fingerprint_and_size() {
    let _stretch = lock_stretch_global_read();
    let fixture = Fixture::new();
    let exclusions = HashExclusions {
        source_identity: true,
        ..HashExclusions::NONE
    };
    let base = compute_rendered_clip_hash_excluding(&fixture.input(), exclusions);

    for mutate in [
        (|input: &mut super::RenderedClipHashInput<'_>| input.source_file_mtime = Some(1)),
        (|input: &mut super::RenderedClipHashInput<'_>| input.source_file_fingerprint = Some(7)),
        (|input: &mut super::RenderedClipHashInput<'_>| input.source_file_size = Some(9)),
    ] {
        let mut input = fixture.input();
        mutate(&mut input);
        assert_eq!(
            base,
            compute_rendered_clip_hash_excluding(&input, exclusions),
            "源身份的任一维度被排除后都不应再影响哈希"
        );
    }
}

#[test]
fn rendered_clip_hash_changes_when_playback_rate_changes() {
    let _stretch = lock_stretch_global_read();
    let fixture = Fixture::new();
    let base = fixture.hash();
    let mut input = fixture.input();
    input.playback_rate = 0.75;
    assert_ne!(base, compute_rendered_clip_hash(&input));
}

#[test]
fn rendered_clip_hash_changes_when_loop_or_source_range_changes() {
    let _stretch = lock_stretch_global_read();
    // Loop（循环源）与源窗口（trim/split 锚点推进）都会改变渲染输入，
    // 任一变化必须使渲染缓存失效。
    let fixture = Fixture::new();
    let base = fixture.hash();

    let mut looped = fixture.input();
    looped.loop_enabled = true;
    assert_ne!(base, compute_rendered_clip_hash(&looped));

    let mut trimmed = fixture.input();
    trimmed.source_range_q = (500, 1_000);
    assert_ne!(base, compute_rendered_clip_hash(&trimmed));
}

#[test]
fn rendered_clip_hash_follows_stretch_settings() {
    let _stretch = lock_stretch_global_write();
    // 渲染输出依赖拉伸模式（Mel Stretch 内部拉伸 vs 外部算法预拉伸），
    // 气声噪声 stem 也跟随外部算法。切换任一设置都必须使缓存失效。
    use crate::time_stretch::{update_runtime_stretch_settings, UserStretchAlgorithm};
    let fixture = Fixture::new();
    let base = || fixture.hash();

    update_runtime_stretch_settings(UserStretchAlgorithm::Signalsmith, true, None, None);
    let mel_on_signalsmith = base();
    update_runtime_stretch_settings(UserStretchAlgorithm::Soundtouch, true, None, None);
    let mel_on_soundtouch = base();
    update_runtime_stretch_settings(UserStretchAlgorithm::Signalsmith, false, None, None);
    let mel_off = base();

    // 恢复默认，避免影响其它测试
    update_runtime_stretch_settings(UserStretchAlgorithm::Signalsmith, true, None, None);

    assert_ne!(mel_on_signalsmith, mel_on_soundtouch);
    assert_ne!(mel_on_signalsmith, mel_off);
}

#[test]
fn rendered_clip_hash_is_stable_under_subquantum_formant_jitter() {
    let _stretch = lock_stretch_global_read();
    // 量化粒度: f1/f2 步长 0.1 Hz, strength 步长 0.001。
    // 在该粒度以下的浮点抖动 (前后端 round-trip / serde 反序列化 / 状态重建)
    // 不应改变 hash, 否则会触发 RenderedClipCache 的"假性失效"。
    let mut fixture = Fixture::new();
    fixture.formant_morph = Some(crate::state::ClipFormantMorph {
        enabled: true,
        target_f1_hz: 700.0,
        target_f2_hz: 1_400.0,
        strength: 0.55,
    });
    let base = fixture.hash();

    fixture.formant_morph = Some(crate::state::ClipFormantMorph {
        // 抖动远小于量化步长 (0.001 Hz << 0.1 Hz, 0.0001 << 0.001)
        target_f1_hz: 700.0 + 1e-6,
        target_f2_hz: 1_400.0 - 5e-6,
        strength: 0.55 + 1e-7,
        enabled: true,
    });

    assert_eq!(base, fixture.hash());
}

// ── extra_curves 必须按帧区间切片（编辑局部性回归）───────────────────

/// 曲线改动若落在**查询区间之外**，哈希必须不变。
///
/// 【为什么这条测试至关重要】`extra_curves` 曾经把**整条曲线**混入哈希
/// （`pitch_edit` 则是按区间切片的）。后果是：改动任意一小段张力，
/// 所有分块（以及段级缓存）的哈希同时变化 ⇒ 整条 clip 重新推理 ——
/// 用户改一个小节要等整段渲染。实测 30s clip 改 1 秒会令全部块失效。
///
/// 切片后，只有与查询区间相交的块失效，未相交的块保持命中，
/// 编辑延迟与"改动长度"而非"clip 长度"成正比。
#[test]
fn curve_edits_outside_the_range_do_not_change_the_hash() {
    let snapshot = crate::pitch_editing::PitchCurvesSnapshot {
        frame_period_ms: 5.0,
        pitch_orig: &[],
        pitch_edit: &[],
    };
    // 曲线按 frame_period_ms=5ms 采样：索引 i 对应 5*i 毫秒。
    // 区间取 [0s, 1s) ⇒ 覆盖索引 0..200。
    let hash_with_curve = |curve: &[f32]| {
        let extra = vec![("hifigan_tension", curve)];
        compute_param_hash(
            "clip-x",
            0,
            44_100, // 0..1s
            44_100,
            0,
            "nsf_hifigan_onnx",
            &snapshot,
            0.0,
            extra,
            &std::collections::HashMap::new(),
        )
    };

    let mut a = vec![0.0f32; 400];
    let mut b = a.clone();
    // 在索引 300（= 1.5s，**区间外**）改动
    b[300] = 80.0;
    assert_eq!(
        hash_with_curve(&a),
        hash_with_curve(&b),
        "an edit outside the queried range must NOT invalidate this chunk"
    );

    // 在索引 100（= 0.5s，**区间内**）改动 ⇒ 必须失效
    a[100] = 80.0;
    assert_ne!(
        hash_with_curve(&a),
        hash_with_curve(&b),
        "an edit inside the queried range MUST invalidate this chunk"
    );
}

/// hold-last 曲线的**末值**作用于窗口越过曲线末尾之后的音频；改末值必须让
/// 那些窗口失效。
///
/// 【为什么这条是回归测试】曲线只画 0.2s、查询窗口从 1s 起 —— 此前的切片
/// `curve[lo..hi]` 为空，末值从未进哈希，改末值命中的是按旧末值渲染的陈旧块
/// （且整 clip 级条目持久化在磁盘缓存里，重启后照样命中）。
#[test]
fn editing_the_last_value_of_a_hold_last_curve_invalidates_windows_past_its_end() {
    let snapshot = crate::pitch_editing::PitchCurvesSnapshot {
        frame_period_ms: 5.0,
        pitch_orig: &[],
        pitch_edit: &[],
    };
    // 曲线按 frame_period_ms=5ms 采样：40 点 = 0.2s。窗口 [1s, 2s) 整段在
    // 曲线末尾之后 —— 渲染按 hold-last 用末值。
    let hash_with_curve = |curve: &[f32]| {
        let extra = vec![("hifigan_tension", curve)];
        compute_param_hash(
            "clip-x",
            44_100, // 1s
            44_100 * 2,
            44_100,
            0,
            "nsf_hifigan_onnx",
            &snapshot,
            0.0,
            extra,
            &std::collections::HashMap::new(),
        )
    };

    let a = vec![0.0f32; 40];
    let mut b = a.clone();
    b[39] = 80.0; // 末值
    assert_ne!(
        hash_with_curve(&a),
        hash_with_curve(&b),
        "the held last value drives windows past the curve end; editing it MUST invalidate"
    );

    // 越过末尾的窗口只按末值渲染：非末值点改动不得让它失效（局部性仍在）。
    let mut c = a.clone();
    c[10] = 80.0;
    assert_eq!(
        hash_with_curve(&a),
        hash_with_curve(&c),
        "a non-final point does not affect windows entirely past the curve end"
    );
}

/// FallToDefault 的曲线（formant）越界读缺省值：末值变化**不得**让越过末尾的
/// 窗口失效 —— 那些窗口的渲染根本不读曲线。
#[test]
fn a_fall_to_default_curve_keeps_windows_past_its_end_on_the_same_hash() {
    let snapshot = crate::pitch_editing::PitchCurvesSnapshot {
        frame_period_ms: 5.0,
        pitch_orig: &[],
        pitch_edit: &[],
    };
    let hash_with_curve = |curve: &[f32]| {
        let extra = vec![("formant_shift_cents", curve)];
        compute_param_hash(
            "clip-x",
            44_100,
            44_100 * 2,
            44_100,
            0,
            "nsf_hifigan_onnx",
            &snapshot,
            0.0,
            extra,
            &std::collections::HashMap::new(),
        )
    };

    let a = vec![0.0f32; 40];
    let mut b = a.clone();
    b[39] = 359.0;
    assert_eq!(
        hash_with_curve(&a),
        hash_with_curve(&b),
        "past the curve end the formant shift falls back to 0; the last value must not invalidate"
    );
}

/// 同一区间的哈希必须稳定（否则缓存永不命中，白做优化）。
#[test]
fn curve_hash_is_deterministic() {
    let snapshot = crate::pitch_editing::PitchCurvesSnapshot {
        frame_period_ms: 5.0,
        pitch_orig: &[],
        pitch_edit: &[],
    };
    let curve = vec![10.0f32, 20.0, 30.0];
    let h = || {
        let extra = vec![("hifigan_tension", curve.as_slice())];
        compute_param_hash(
            "clip-x",
            0,
            44_100,
            44_100,
            0,
            "nsf_hifigan_onnx",
            &snapshot,
            0.0,
            extra,
            &std::collections::HashMap::new(),
        )
    };
    assert_eq!(h(), h());
}

/// 曲线比查询区间短（用户只画了前面一段）时不得 panic，且长度差异应改变哈希。
#[test]
fn curve_shorter_than_range_is_safe() {
    let snapshot = crate::pitch_editing::PitchCurvesSnapshot {
        frame_period_ms: 5.0,
        pitch_orig: &[],
        pitch_edit: &[],
    };
    let hash = |curve: &[f32]| {
        let extra = vec![("hifigan_tension", curve)];
        compute_param_hash(
            "clip-x",
            0,
            44_100 * 10,
            44_100,
            0,
            "nsf_hifigan_onnx",
            &snapshot,
            0.0,
            extra,
            &std::collections::HashMap::new(),
        )
    };
    // 远超区间末端的查询区间 + 极短曲线：不得 panic
    let _ = hash(&[]);
    let _ = hash(&[1.0]);
    assert_ne!(hash(&[]), hash(&[1.0]), "curve content must matter");
}

// ── pitch_orig 的索引原点（clip 本地 vs 时间轴绝对）───────────────────

/// clip 本地的 `pitch_orig` 必须按**声明的原点**换算切片窗口。
///
/// 【为什么这条测试至关重要】分块推理路径传入的 `ctx.clip_midi` 是 clip 本地
/// 曲线（索引 0 ↔ clip 起点），而查询窗口是时间轴绝对秒。此前按绝对索引切
/// 本地曲线，窗口整体前移一个 clip 起点：改 clip 内某处的音高，失效的是
/// "读它后面 cs 秒内容"的块，真正读被改区间的块照样命中陈旧 F0 的渲染。
#[test]
fn a_clip_local_pitch_orig_is_sliced_relative_to_its_origin() {
    // 曲线按 frame_period_ms=5ms 采样：索引 i 对应 clip 本地 5*i 毫秒。
    // clip 摆在时间轴 2s 处；查询窗口取绝对 [2s, 3s) ⇒ clip 本地 [0s, 1s)。
    let hash_with = |curve: &[f32], origin_sec: f64| {
        let snapshot = crate::pitch_editing::PitchCurvesSnapshot {
            frame_period_ms: 5.0,
            pitch_orig: curve,
            pitch_edit: &[],
        };
        compute_param_hash(
            "clip-x",
            44_100 * 2, // 绝对 2s
            44_100 * 3, // 绝对 3s
            44_100,
            0,
            "nsf_hifigan_onnx",
            &snapshot,
            origin_sec,
            std::iter::empty::<(&str, &[f32])>(),
            &std::collections::HashMap::new(),
        )
    };

    let a = vec![60.0f32; 600];
    let mut edited_inside = a.clone();
    // clip 本地 0.5s（绝对 2.5s，窗口内）改动 ⇒ 读这条块必须失效。
    edited_inside[100] = 70.0;
    assert_ne!(
        hash_with(&a, 2.0),
        hash_with(&edited_inside, 2.0),
        "an edit inside the chunk's clip-local read window MUST invalidate"
    );

    let mut edited_outside = a.clone();
    // clip 本地 2.5s（绝对 4.5s，窗口外）改动 ⇒ 不得影响本块。
    edited_outside[500] = 70.0;
    assert_eq!(
        hash_with(&a, 2.0),
        hash_with(&edited_outside, 2.0),
        "an edit outside the chunk's clip-local read window must not invalidate"
    );

    // 对照：同一曲线若声明为时间轴绝对（origin=0），窗口内改动点不同 ——
    // 钉住"原点真的参与了换算"，而不是参数被静默忽略。
    assert_ne!(
        hash_with(&edited_inside, 2.0),
        hash_with(&edited_inside, 0.0),
        "the declared origin must change which curve region the window covers"
    );
}

/// clip 离时间轴原点≥自身长度时，按绝对索引切本地曲线会得到**恒空**切片 ——
/// 音高分析结果从此完全不在哈希里。修复后必须仍然覆盖本地读取窗口。
#[test]
fn a_clip_far_from_the_origin_still_hashes_its_local_pitch_orig() {
    // clip 摆在时间轴 10s 处、长 1s；曲线只有 1s（200 点 @5ms）。
    // 旧代码切绝对索引 [10s·200, 11s·200) = [2000, 2200) —— 越过曲线末尾，
    // 切片恒空：改任何点的 F0 都不会让块失效。
    let hash_with = |curve: &[f32]| {
        let snapshot = crate::pitch_editing::PitchCurvesSnapshot {
            frame_period_ms: 5.0,
            pitch_orig: curve,
            pitch_edit: &[],
        };
        compute_param_hash(
            "clip-x",
            44_100 * 10, // 绝对 10s
            44_100 * 11, // 绝对 11s
            44_100,
            0,
            "nsf_hifigan_onnx",
            &snapshot,
            10.0, // clip 本地原点
            std::iter::empty::<(&str, &[f32])>(),
            &std::collections::HashMap::new(),
        )
    };

    let a = vec![60.0f32; 200];
    let mut b = a.clone();
    b[100] = 72.0; // clip 本地 0.5s —— 本块（本地 [0s,1s)）实际读取的区间
    assert_ne!(
        hash_with(&a),
        hash_with(&b),
        "re-analysis changing the clip-local F0 MUST invalidate the chunk that reads it"
    );
}

/// 垫音的长度守卫必须比对 `pcm_stereo` 的**实际**长度，而不是声明字段
/// `frames`。两者不符时放行，后续 `rendered[idx]` 会越界读或提前截断 ——
/// 直接表现为接缝处的不连续。
#[test]
fn fallback_pad_rejects_entries_whose_declared_frames_lie() {
    use std::sync::Arc;

    let clip_id = "test-fallback-length-guard";
    let key = RenderedClipCacheKey {
        clip_id: clip_id.to_string(),
        param_hash: 0xDEAD_BEEF,
    };
    {
        let mut cache = global_rendered_clip_cache().lock_or_recover();
        cache.invalidate(clip_id);
        // 声明 100 帧，实际只有 50 帧（100 个 f32）
        cache.insert(
            key,
            RenderedClipCacheEntry {
                pcm_stereo: Arc::new(vec![0.1f32; 100]),
                breath_noise_stereo: None,
                frames: 100,
                sample_rate: 44_100,
                rendered_take_id: None,
            },
        );
    }

    // 声明值命中、但真实长度不足 → 必须拒绝
    assert!(
        get_latest_rendered_pcm(clip_id, None, Some(100)).is_none(),
        "an entry whose pcm length contradicts its declared frames must not be used as a pad"
    );
    // 真实长度（50 帧）才是可信的判据
    assert!(get_latest_rendered_pcm(clip_id, None, Some(50)).is_some());

    let mut cache = global_rendered_clip_cache().lock_or_recover();
    cache.invalidate(clip_id);
}
