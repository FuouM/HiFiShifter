use super::{
    cached_pitch_bytes, clip_pitch_cache_budget_bytes, clip_pitch_cache_entry_limit,
    clip_pitch_cache_max_entries, clip_pitch_key, global_cache, invalidate_content_token,
    note_content_generation, store_clip_pitch_cache, CachedClipPitch, UNBOUNDED_ENTRY_CAPACITY,
};
use crate::state::{Clip, ClipContentIdentity};
use crate::sync::MutexExt;

fn key_clip(source_path: Option<&str>, identity: Option<ClipContentIdentity>) -> Clip {
    let mut clip: Clip = serde_json::from_value(serde_json::json!({
        "id": "clip-a",
        "track_id": "root",
        "name": "clip-a",
        "start_sec": 0.0,
        "length_sec": 4.0,
        "source_path": source_path,
    }))
    .expect("clip fixture");
    clip.content_identity = identity;
    clip
}

/// The same content must compute the same key in every view (view-dependent `Clip` fields once
/// gave two keys for one cache slot: analysis wrote key A, rendering read key B).
#[test]
fn the_same_content_yields_one_key_from_every_view() {
    let identity = ClipContentIdentity::for_ara_source("source-1");
    // Document view: materialized analysis copy, project position.
    let document = key_clip(
        Some("C:/pcm/hfs-ui-1-1-/sources/source-aaa.wav"),
        Some(identity.clone()),
    );
    // Render view: same content, ARA persistentID source, local zero geometry.
    let mut render = key_clip(Some("source-1"), Some(identity));
    render.start_sec = 0.0;
    render.length_sec = document.length_sec;

    let a = clip_pitch_key(&document, 5.0).expect("document key");
    let b = clip_pitch_key(&render, 5.0).expect("render key");
    assert_eq!(a.key, b.key, "同一个内容在两个视图里必须命中同一个缓存槽位");

    // View-mutable fields (path, fingerprint, geometry) do not take part in the key.
    let mut rewritten = document.clone();
    rewritten.source_path = Some("D:/elsewhere/source-bbb.wav".into());
    rewritten.source_file_fingerprint = Some(0xDEAD_BEEF);
    rewritten.source_file_mtime = Some(1);
    rewritten.source_file_size = Some(2);
    rewritten.start_sec = 12.5;
    rewritten.length_sec = 0.75;
    rewritten.playback_rate = 0.5;
    assert_eq!(
        clip_pitch_key(&rewritten, 5.0).expect("key").key,
        a.key,
        "视图可以改写路径 / 几何，但不许改写内容身份"
    );
}

/// A publisher bumping the generation must change the key.
#[test]
fn a_published_generation_change_changes_the_key() {
    let clip = key_clip(
        Some("s"),
        Some(ClipContentIdentity::for_ara_source("gen-a")),
    );
    let before = clip_pitch_key(&clip, 5.0).expect("before");
    note_content_generation("ara://gen-a", 1);
    let after = clip_pitch_key(&clip, 5.0).expect("after");
    assert_ne!(before.key, after.key, "内容换代必须换键");
    // The generation lives in the process-level registry, so both views change together.
    let render_view = {
        let mut other = clip.clone();
        other.source_path = Some("ara://gen-a".into());
        other.start_sec = 0.0;
        other
    };
    assert_eq!(
        clip_pitch_key(&render_view, 5.0).expect("render").key,
        after.key,
        "换代之后两个视图仍然必须算出同一个键"
    );

    // A different token is different content as well.
    let c = clip_pitch_key(
        &key_clip(
            Some("s"),
            Some(ClipContentIdentity::for_ara_source("gen-b")),
        ),
        5.0,
    )
    .expect("c");
    assert_ne!(after.key, c.key, "内容身份不同就是不同的内容");

    // The frame period takes part in the key.
    let d = clip_pitch_key(&clip, 10.0).expect("d");
    assert_ne!(after.key, d.key, "帧周期不同必须换键");
}

/// A content generation change must evict the old entries.
#[test]
fn a_content_generation_change_evicts_the_old_entry() {
    let clip = key_clip(
        Some("s"),
        Some(ClipContentIdentity::for_ara_source("evict-a")),
    );
    let key = clip_pitch_key(&clip, 5.0).expect("key");
    store_clip_pitch_cache(CachedClipPitch {
        key: key.key.clone(),
        midi: vec![60.0; 4],
        level: vec![0.5; 4],
    });
    assert!(global_cache().lock_or_recover().contains_key(&key.key));
    invalidate_content_token("ara://evict-a");
    assert!(!global_cache().lock_or_recover().contains_key(&key.key));
}

/// A clip with no media reference produces no key (it is a placeholder).
#[test]
fn a_clip_without_any_media_reference_has_no_key() {
    assert!(clip_pitch_key(&key_clip(None, None), 5.0).is_none());
}

/// Without a published identity, fall back to the media reference (legacy projects / drops).
#[test]
fn a_clip_without_a_published_identity_falls_back_to_its_media_reference() {
    let key = clip_pitch_key(&key_clip(Some("C:/music/a.wav"), None), 5.0).expect("key");
    let explicit = clip_pitch_key(
        &key_clip(
            Some("C:/music/a.wav"),
            Some(ClipContentIdentity::for_file("C:/music/a.wav")),
        ),
        5.0,
    )
    .expect("explicit");
    assert_eq!(key.key, explicit.key, "兜底身份必须与显式身份同构");
}

/// A zero-length clip has no key (the scheduler skips it).
#[test]
fn a_zero_length_clip_has_no_key() {
    let mut clip = key_clip(Some("s"), Some(ClipContentIdentity::for_ara_source("s")));
    clip.length_sec = 0.0;
    assert!(clip_pitch_key(&clip, 5.0).is_none());
}

/// Real files are distinguished by path (new content on one path is the generation's job).
#[test]
fn a_file_identity_is_keyed_by_path() {
    let a = ClipContentIdentity::for_file("C:/music/Vocal-1-2.wav");
    let b = ClipContentIdentity::for_file("C:/other/Vocal-1-2.wav");
    assert_ne!(a.token(), b.token(), "真实文件按完整路径区分");
}

// -- Phase 3: byte budget / capacity wiring of the result cache --

/// The entry weight must count both the pitch and the level curve.
#[test]
fn cache_entry_weight_counts_both_curves() {
    let entry = CachedClipPitch {
        key: "abcdefgh".to_string(),
        midi: vec![0.0; 100],
        level: vec![0.0; 50],
    };
    assert_eq!(cached_pitch_bytes(&entry), (150 * 4) + 8);
}

/// The byte budget must be finite and far below the PCM budget.
#[test]
fn cache_budget_is_bounded_and_below_the_pcm_budget() {
    let pitch_budget = clip_pitch_cache_budget_bytes();
    let pcm_budget = crate::byte_budget_cache::env_cache_budget_bytes();
    assert!(pitch_budget >= 1024 * 1024, "budget unexpectedly tiny");
    assert!(
        pitch_budget < pcm_budget / 2,
        "pitch budget {pitch_budget} should be a small fraction of the PCM budget {pcm_budget}"
    );
}

/// `HIFISHIFTER_CLIP_PITCH_CACHE_MAX_ENTRIES=0` means "unlimited entries"; it must be reported
/// as `None`, not a huge magic number.
#[test]
fn entry_limit_reports_none_for_the_unbounded_sentinel() {
    match clip_pitch_cache_entry_limit() {
        Some(cap) => assert!(cap < UNBOUNDED_ENTRY_CAPACITY),
        None => assert!(clip_pitch_cache_max_entries() >= UNBOUNDED_ENTRY_CAPACITY),
    }
}

/// The cache instance must really carry the byte budget (not an infinite value).
#[test]
fn global_cache_is_wired_to_a_byte_budget() {
    let cache = global_cache().lock_or_recover();
    assert_eq!(cache.budget_bytes(), clip_pitch_cache_budget_bytes());
}
