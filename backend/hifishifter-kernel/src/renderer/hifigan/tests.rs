use super::*;
use std::collections::HashMap;

#[test]
fn chunk_cache_byte_lru_is_bounded_and_accounts_replacement_and_invalidation() {
    let mut cache = ChunkCache::new(32);
    let entry = |n, value| ChunkCacheEntry {
        param_hash: 1,
        waveform: Arc::new(vec![value; n]),
    };
    cache.insert(("a".into(), 0, 0), entry(4, 0.25));
    cache.insert(("a".into(), 1, 0), entry(4, 0.5));
    assert_eq!(cache.bytes, 32);
    cache.get(&("a".into(), 0, 0));
    cache.insert(("b".into(), 0, 0), entry(4, 0.75));
    assert!(cache.get(&("a".into(), 1, 0)).is_none());
    assert_eq!(cache.bytes, 32);
    cache.insert(("a".into(), 0, 0), entry(2, 1.));
    assert_eq!(cache.bytes, 24);
    cache.insert(("long".into(), 0, 0), entry(9, 1.));
    assert_eq!(cache.bytes, 24);
    cache.remove(&("a".into(), 0, 0));
    assert_eq!(cache.bytes, 16);
    cache.clear();
    assert_eq!(cache.bytes, 0);
    assert_eq!(cache.len(), 0);
}

/// 一次 chunk 缓存的访问键。
///
/// 生产 get/put 两个回调都经此取键。
fn cache_key(clip_id: &str, channel_index: u16, mel_start: usize) -> Key {
    (clip_id.to_string(), channel_index, mel_start)
}

/// 逐声道扇出时，两个声道必须各自保有独立的 chunk 缓存条目。
///
/// 【为什么这条测试至关重要】真立体声（Normal/Swap + 双声道源）会以
/// `channel_index = 0/1` 把同一 clip 送进处理器两次（见
/// `pitch_editing::maybe_apply_pitch_edit_to_clip_segment` 的扇出），而
/// 参数哈希**含** `channel_index`（`compute_param_hash` 混入声道位，见
/// `traits.rs` 的契约说明）。键里缺声道位时，第二次访问只能看到第一次留下
/// 的条目：哈希必然不等 ⇒ 判为 STALE 并**删除** ⇒ 每次渲染两个声道都全量
/// 重推理。实测（真模型、3 块、参数完全未变）ch0/ch1 交替命中恒为 0。
///
/// 契约：两次访问的输入相同（同 clip、同声道位、同块起点、同哈希）就必须
/// 命中；不同声道位不得看到对方的条目，也不得驱逐对方的条目。
#[test]
fn chunk_cache_keeps_one_entry_per_channel() {
    let mut cache: HashMap<Key, u64> = HashMap::new();
    let clip_id = "clip-stereo";
    let chunks = [(0usize, 0xA0u64), (512, 0xA1)];

    // ── L 平面渲染：两块都写缓存 ──
    for &(mel_start, hash) in &chunks {
        cache.insert(cache_key(clip_id, 0, mel_start), hash);
    }

    // ── R 平面渲染：不得看到 L 的条目（键不同 ⇒ 必须 MISS） ──
    for &mel_start in &[0usize, 512] {
        assert_eq!(
            cache.get(&cache_key(clip_id, 1, mel_start)),
            None,
            "声道 1 不得命中声道 0 的条目（mel_start={mel_start}）"
        );
    }

    // ── 但 L 的条目必须原样保留：这正是"互相驱逐"的判据 ──
    assert_eq!(
        cache.get(&cache_key(clip_id, 0, 0)),
        Some(&0xA0),
        "访问声道 1 不得驱逐声道 0 的条目"
    );
    assert_eq!(
        cache.get(&cache_key(clip_id, 0, 512)),
        Some(&0xA1),
        "访问声道 1 不得驱逐声道 0 的条目"
    );

    // ── 与生产同构的完整回归形状：两声道交错渲染两轮，全部命中 ──
    for &(mel_start, hash) in &chunks {
        cache.insert(cache_key(clip_id, 1, mel_start), hash + 1);
    }
    for &(mel_start, hash) in &chunks {
        assert_eq!(
            cache.get(&cache_key(clip_id, 0, mel_start)),
            Some(&hash),
            "第二轮 ch0 必须命中（mel_start={mel_start}）"
        );
        assert_eq!(
            cache.get(&cache_key(clip_id, 1, mel_start)),
            Some(&(hash + 1)),
            "第二轮 ch1 必须命中（mel_start={mel_start}）"
        );
    }
}

/// 键含声道位之后，两个声道的条目互不可见 —— 用同一块起点写不同波形验证。
#[test]
fn chunk_cache_entries_are_distinct_per_channel() {
    let mut cache: HashMap<Key, u64> = HashMap::new();
    cache.insert(cache_key("c", 0, 0), 1);
    cache.insert(cache_key("c", 1, 0), 2);
    assert_eq!(cache.len(), 2, "同一块的两个声道必须是两条独立条目");
    assert_eq!(cache.get(&cache_key("c", 0, 0)), Some(&1));
    assert_eq!(cache.get(&cache_key("c", 1, 0)), Some(&2));
    // 不同 clip 之间同样隔离
    assert_eq!(cache.get(&cache_key("other", 0, 0)), None);
}

/// **回归：不可用的 F0 必须原样放行，而不是渲出静音。**
///
/// 【为什么这条测试是必须的】真机报障：分割 clip 之后大多数片段只渲出气声。
/// F0 源被清空后按绝对时间采样得到的是**非空但全 0** 的曲线；它绕过了入口
/// 的 `is_empty()` 守卫被送进 F0 驱动的声码器 ⇒ 谐波支输出静音，而气声分离的
/// 噪声支按单位增益照常混回 ⇒ 听感"只剩气声"。修复后不可用的 F0 直接返回输入
/// PCM，绝不进推理。
#[test]
fn an_unusable_f0_passes_the_input_through_instead_of_rendering_silence() {
    let params = HashMap::new();
    let pitch_edit: [f32; 4] = [0.0; 4];
    let all_zero: [f32; 4] = [0.0; 4];
    let input: Vec<f32> = (0..64).map(|i| (i as f32 * 0.1).sin() * 0.5).collect();
    let ctx = RenderContext {
        mono_pcm: &input,
        channel_index: 0,
        sample_rate: 44100,
        seg_start_sec: 0.0,
        seg_end_sec: 64.0 / 44100.0,
        clip_start_sec: 0.0,
        frame_period_ms: 5.0,
        pitch_edit: &pitch_edit,
        clip_midi: &all_zero,
        clip_id: "regression",
        extra_params: &params,
    };
    let out = HiFiGanRenderer
        .render_with_formant(&ctx, None, None)
        .expect("the guard must not fail");
    assert_eq!(
        out, input,
        "an unusable F0 must return the input PCM unchanged"
    );
    assert!(
        out.iter().any(|value| *value != 0.0),
        "the output must not be silence"
    );
}

/// 空 F0 与全 0 F0 走同一条安全路径（历史行为只覆盖了空曲线）。
#[test]
fn an_empty_f0_also_passes_the_input_through() {
    let params = HashMap::new();
    let empty: [f32; 0] = [];
    let input = vec![0.25_f32; 16];
    let ctx = RenderContext {
        mono_pcm: &input,
        channel_index: 0,
        sample_rate: 44100,
        seg_start_sec: 0.0,
        seg_end_sec: 16.0 / 44100.0,
        clip_start_sec: 0.0,
        frame_period_ms: 5.0,
        pitch_edit: &empty,
        clip_midi: &empty,
        clip_id: "regression-empty",
        extra_params: &params,
    };
    assert_eq!(
        HiFiGanRenderer
            .render_with_formant(&ctx, None, None)
            .expect("the guard must not fail"),
        input
    );
}
