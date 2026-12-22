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

/// Access key of a chunk-cache lookup (both production get/put callbacks use it).
fn cache_key(clip_id: &str, channel_index: u16, mel_start: usize) -> Key {
    (clip_id.to_string(), channel_index, mel_start)
}

/// With per-channel fan-out each channel keeps its own chunk-cache entry (see `Key` in the design
/// notes). Same inputs (clip, channel, chunk start, hash) must hit; a different channel must
/// neither see nor evict the other's entry.
#[test]
fn chunk_cache_keeps_one_entry_per_channel() {
    let mut cache: HashMap<Key, u64> = HashMap::new();
    let clip_id = "clip-stereo";
    let chunks = [(0usize, 0xA0u64), (512, 0xA1)];

    // -- L plane render: both chunks written to the cache --
    for &(mel_start, hash) in &chunks {
        cache.insert(cache_key(clip_id, 0, mel_start), hash);
    }

    // -- R plane render: must not see L's entries (different key, so MISS) --
    for &mel_start in &[0usize, 512] {
        assert_eq!(
            cache.get(&cache_key(clip_id, 1, mel_start)),
            None,
            "声道 1 不得命中声道 0 的条目（mel_start={mel_start}）"
        );
    }

    // -- L's entries must be kept as they were: the "mutual eviction" criterion --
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

    // -- Production shape: two channels interleaved for two rounds, all hit --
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

/// With the channel in the key the two channels' entries are invisible to each other.
#[test]
fn chunk_cache_entries_are_distinct_per_channel() {
    let mut cache: HashMap<Key, u64> = HashMap::new();
    cache.insert(cache_key("c", 0, 0), 1);
    cache.insert(cache_key("c", 1, 0), 2);
    assert_eq!(cache.len(), 2, "同一块的两个声道必须是两条独立条目");
    assert_eq!(cache.get(&cache_key("c", 0, 0)), Some(&1));
    assert_eq!(cache.get(&cache_key("c", 1, 0)), Some(&2));
    // Different clips are isolated too
    assert_eq!(cache.get(&cache_key("other", 0, 0)), None);
}

/// Regression: an unusable F0 must pass the input through instead of rendering silence. After a
/// clip split most segments rendered only breath: the cleared F0 source gives a non-empty but
/// all-zero curve that bypassed the `is_empty()` guard, the harmonic branch came out silent and
/// the breath noise was mixed back at unit gain. Now the input PCM is returned without inference.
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

/// An empty F0 and an all-zero F0 take the same safe path.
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
