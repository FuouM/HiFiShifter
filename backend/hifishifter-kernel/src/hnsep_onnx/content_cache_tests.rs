use super::*;

/// Querying separation capability must not leave a thread creating a new ORT session after a
/// short snapshot call ends.
#[test]
fn availability_query_does_not_start_model_prewarm() {
    let started = PREWARM_STARTED.load(Ordering::Acquire);
    let session_exists = SHARED_SESSION.get().is_some();
    for _ in 0..1000 {
        let _ = is_available();
    }
    assert_eq!(PREWARM_STARTED.load(Ordering::Acquire), started);
    assert_eq!(SHARED_SESSION.get().is_some(), session_exists);
}
fn entry(samples: usize, value: f32) -> HnsepCacheEntry {
    HnsepCacheEntry {
        harmonic: Arc::new(vec![value; samples]),
        noise: Arc::new(vec![0.; samples]),
    }
}
#[test]
fn complete_content_and_loaded_model_define_separation_identity() {
    let model = blake3::hash(b"model-a");
    let original = vec![0.25; 1024];
    let mut changed = original.clone();
    changed[512] = 0.5;
    let key = separation_cache_key(&original, 44100, model);
    assert_ne!(
        key,
        separation_cache_key(&changed, 44100, model),
        "等长换源中间变化不能命中旧stem"
    );
    assert_ne!(key, separation_cache_key(&original, 48000, model));
    assert_ne!(
        key,
        separation_cache_key(&original, 44100, blake3::hash(b"model-b"))
    );
    assert_eq!(
        key,
        separation_cache_key(&original.clone(), 44100, model),
        "身份不依赖轨道/view/clip名"
    );
}
#[test]
fn stem_cache_evicts_by_bytes_and_preserves_referenced_audio() {
    let mut cache = SeparationCache::new(128, 32);
    let old = entry(2, 0.25);
    let held = old.harmonic.clone();
    cache.put([1; 32], old);
    cache.put([2; 32], entry(2, 0.5));
    assert_eq!(cache.bytes, 32);
    cache.entries.get(&[1; 32]);
    cache.put([3; 32], entry(2, 0.75));
    assert!(cache.entries.contains(&[1; 32]));
    assert!(!cache.entries.contains(&[2; 32]));
    cache.put([1; 32], entry(1, 1.));
    assert_eq!(cache.bytes, 24);
    cache.put([4; 32], entry(5, 2.));
    assert_eq!(cache.bytes, 24, "超预算条目不冲掉已有缓存");
    cache.put([5; 32], entry(3, 3.));
    assert_eq!(cache.bytes, 32);
    assert_eq!(
        held.as_slice(),
        &[0.25, 0.25],
        "驱逐只释放缓存引用，不损坏活worker的Arc"
    );
}
#[test]
#[ignore = "真实CPU模型诊断：显式运行，缺模型必须失败而非skip"]
fn real_model_content_cache_is_single_flight_and_rejects_same_length_changed_source() {
    crate::vocoder_ort_session::set_runtime_ep_override(Some("cpu".into()));
    clear_separation_cache();
    let input: Arc<Vec<f32>> = Arc::new(
        (0..44100)
            .map(|i| {
                let phase = 2. * std::f64::consts::PI * 220. * i as f64 / 44100.;
                (1..=12)
                    .map(|k| 0.15 / k as f64 * (phase * k as f64).sin())
                    .sum::<f64>() as f32
            })
            .collect(),
    );
    let before = separation_cache_stats();
    let began = std::time::Instant::now();
    let jobs = (0..2)
        .map(|index| {
            let input = input.clone();
            std::thread::spawn(move || {
                infer_harmonic_noise_mono(&format!("owner-{index}"), &input, 44100, index, Some(7))
                    .unwrap()
            })
        })
        .collect::<Vec<_>>();
    let mut outputs = jobs.into_iter().map(|job| job.join().unwrap());
    let a = outputs.next().unwrap();
    let b = outputs.next().unwrap();
    let cold = began.elapsed();
    let after = separation_cache_stats();
    assert_eq!(after.1 - before.1, 1);
    assert_eq!(after.0 - before.0, 1);
    assert!(Arc::ptr_eq(&a.0, &b.0));
    assert!(Arc::ptr_eq(&a.1, &b.1));
    let reconstruction =
        a.0.iter()
            .zip(a.1.iter())
            .zip(input.iter())
            .map(|((h, n), x)| (h + n - x).abs())
            .fold(0_f32, f32::max);
    assert!(reconstruction < 1e-5);
    assert_eq!(a.0.len(), 44100);
    let mut changed = input.as_ref().clone();
    changed[22050] += 0.1;
    let c = infer_harmonic_noise_mono("owner-0", &changed, 44100, 0, Some(7)).unwrap();
    assert!(!Arc::ptr_eq(&a.0, &c.0));
    assert_eq!(separation_cache_stats().1 - after.1, 1);
    println!("HNSEP_REAL cold_single_flight_ms={} runs={} hits={} cache_bytes={} reconstruction_max={reconstruction:e} changed_source_runs=1",
            cold.as_millis(),after.1-before.1,after.0-before.0,after.2);
}
