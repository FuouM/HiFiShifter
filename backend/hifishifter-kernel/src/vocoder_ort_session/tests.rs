use super::build_lease::{lease, now_ms, ticket_ms, LEASE_STEAL_AFTER, TEST_CLOCK_MS};
use super::ep_registry::ep_choice_for_role;
#[cfg(target_os = "windows")]
use super::ep_registry::DmlDisableState;
use super::session_build::{
    apply_diagnostic_cap, build_cpu_session_with_memory_reuse, cpu_memory_reuse,
    DIAGNOSTIC_BUDGET_DEPTH, DIAGNOSTIC_THREAD_CAP,
};
use super::smoke_test::{smoke_probe_frames, PITCH_SMOKE_FRAMES, VOCODER_SMOKE_FRAMES};
use super::{
    acquire_session_build_lock, cpu_only_mode, prewarm_verdict, set_runtime_ep_override,
    DiagnosticBudget, OrtSessionRole, SessionBuildError,
};
use crate::sync::MutexExt;
use std::sync::atomic::Ordering;
use std::sync::Mutex;

/// `HIFISHIFTER_ORT_EP=cpu` must override the runtime override: the UI default is `auto`, written
/// at startup via `set_runtime_ep_override`; without this priority a GPU-less CI runner would
/// build a WebGPU session and corrupt the heap in a Dawn/Tint thread. Environment variables are
/// process state: isolate with serial() and restore the original value before exit.
#[test]
fn a_cpu_only_pin_outranks_the_runtime_override() {
    let _serial = serial();
    let saved = std::env::var_os("HIFISHIFTER_ORT_EP");
    struct Restore(Option<std::ffi::OsString>);
    impl Drop for Restore {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => unsafe { std::env::set_var("HIFISHIFTER_ORT_EP", value) },
                None => unsafe { std::env::remove_var("HIFISHIFTER_ORT_EP") },
            }
        }
    }
    let _restore = Restore(saved);
    unsafe { std::env::set_var("HIFISHIFTER_ORT_EP", "cpu") };
    set_runtime_ep_override(Some("auto".to_string()));
    assert!(cpu_only_mode());
    assert_eq!(ep_choice_for_role(OrtSessionRole::Vocoder), "cpu");
    assert_eq!(ep_choice_for_role(OrtSessionRole::PitchDetector), "cpu");
    assert_eq!(ep_choice_for_role(OrtSessionRole::Separator), "cpu");
}

/// With overlapping budget scopes (three prewarm threads enter concurrently at startup) the first
/// to finish must not lift the cap and the last to leave must clear it; the old code leaked the
/// cap as 2 forever (review round 5, P2-1).
#[test]
fn overlapping_diagnostic_budgets_clear_the_cap_only_when_the_last_one_ends() {
    DIAGNOSTIC_THREAD_CAP.store(0, Ordering::Release);
    DIAGNOSTIC_BUDGET_DEPTH.store(0, Ordering::Release);
    let first = DiagnosticBudget::enter(2);
    let second = DiagnosticBudget::enter(2);
    drop(first);
    assert_eq!(
        DIAGNOSTIC_THREAD_CAP.load(Ordering::Acquire),
        2,
        "另一个作用域还活着，线程上限不得解除"
    );
    drop(second);
    assert_eq!(
        DIAGNOSTIC_THREAD_CAP.load(Ordering::Acquire),
        0,
        "最后一个离开者必须把上限清零"
    );
}

/// The global lease is process-wide: cases involving it must be serialized, or one case holding
/// the lock makes another see "someone else is building".
static LEASE_SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    LEASE_SERIAL.lock_or_recover()
}

/// Cleanup of every lease case: resets the process-level lease and the test clock whether it
/// passes or fails (panics also go through Drop). With process-level state and parallel test
/// threads, an orphan ticket would pollute every later lease case into "busy"; failures must
/// fail cleanly.
struct LeaseReset;
impl Drop for LeaseReset {
    fn drop(&mut self) {
        lease().store(0, Ordering::SeqCst);
        TEST_CLOCK_MS.store(u64::MAX, Ordering::Relaxed);
    }
}

/// Invariant: the lease blocks other threads, does not block itself (re-entrant), and can be taken
/// again after release. A diagnostic run holds it for the whole run (`begin_diagnostic_run`):
/// - not blocking other threads => two DML sessions created concurrently => driver hang;
/// - blocking itself => the build path inside a diagnostic fails after 20 s, benchmark never ends;
/// - failing to release => no later render ever gets a session.
#[test]
fn the_build_lease_is_held_exclusively_and_is_reentrant_on_its_own_thread() {
    let _serial = serial();
    let _reset = LeaseReset;
    let outer =
        acquire_session_build_lock(std::time::Duration::from_secs(5)).expect("空闲时租约必须可得");

    // Same-thread re-entry: succeeds at once (1 ms budget) instead of waiting then failing.
    let nested = acquire_session_build_lock(std::time::Duration::from_millis(1))
        .expect("同线程重入必须立刻成功，否则诊断会自锁");
    drop(nested);
    // Releasing the inner guard must not release the outer one.
    assert!(
        lease().load(Ordering::Acquire) != 0,
        "内层守卫 Drop 不得释放外层租约"
    );

    // Another thread: bounded failure instead of blocking forever.
    let blocked = std::thread::spawn(|| {
        acquire_session_build_lock(std::time::Duration::from_millis(50)).is_err()
    })
    .join()
    .expect("join");
    assert!(blocked, "持有期间其它线程必须拿不到租约");

    drop(outer);
    let again = acquire_session_build_lock(std::time::Duration::from_secs(5));
    assert!(again.is_ok(), "释放后必须可以再取");
}

/// Invariant: a heartbeat advances the holding timestamp but does not change the ticket identity.
/// Regression: if a heartbeat rewrote the ticket itself, `Drop`'s `compare_exchange` would not
/// match and the lease could never be released; without heartbeats a legitimate slow benchmark
/// (31-134 s measured) would be judged stuck at 90 s and preempted.
#[test]
fn a_heartbeat_refreshes_the_hold_timestamp_and_keeps_the_ticket() {
    let _serial = serial();
    let _reset = LeaseReset;
    let run_lease =
        acquire_session_build_lock(std::time::Duration::from_secs(5)).expect("空闲时租约必须可得");
    let before = run_lease.ticket.get();
    std::thread::sleep(std::time::Duration::from_millis(20));
    run_lease.heartbeat();
    let after = run_lease.ticket.get();
    assert!(
        ticket_ms(after) >= ticket_ms(before) + 20,
        "心跳必须把持有时间戳推到此刻（before={} after={}）",
        ticket_ms(before),
        ticket_ms(after)
    );
    assert_eq!(
        after & 0xFFFF,
        before & 0xFFFF,
        "心跳不得改变票据身份（低位序号），否则 Drop 释放不掉"
    );
    drop(run_lease);
    assert!(
        acquire_session_build_lock(std::time::Duration::from_secs(5)).is_ok(),
        "心跳之后 Drop 仍必须释放租约"
    );
}

/// Invariant: a successful preemption must hand the guard to the preemptor and not orphan the
/// lease. Regression: the old code did `continue` after the preempting CAS, saw its own ticket the
/// next round and never succeeded again, leaving the lease on an ownerless ticket until restart.
#[test]
fn a_successful_steal_returns_a_usable_guard() {
    let _serial = serial();
    let _reset = LeaseReset;
    // Forge a ticket acquired far beyond the threshold ago and never advanced (holder stuck). The
    // test clock is raised to 1000 s: the monotonic clock starts at process start, so "now - 100 s"
    // would saturate to 0 and make the ticket look young; forging and real acquisition share it.
    TEST_CLOCK_MS.store(1_000_000, Ordering::Relaxed);
    let age = LEASE_STEAL_AFTER.as_millis() as u64 + 30_000;
    let stale = ((now_ms().saturating_sub(age) & 0x0000_FFFF_FFFF_FFFF) << 16) | 0x0B0B;
    lease().store(stale, Ordering::SeqCst);

    let stolen = acquire_session_build_lock(std::time::Duration::from_millis(300))
        .expect("卡死的持有者必须可被抢占，且抢占者必须拿到守卫");
    assert_ne!(
        lease().load(Ordering::Acquire),
        0,
        "抢占成功后租约必须由抢占者持有"
    );

    drop(stolen);
    assert_eq!(
        lease().load(Ordering::Acquire),
        0,
        "抢占得到的守卫必须能释放租约"
    );
    assert!(
        acquire_session_build_lock(std::time::Duration::from_millis(50)).is_ok(),
        "抢占与释放之后，下一个请求必须能正常拿到租约"
    );
}

/// Invariant: after this thread's lease is preempted, a new acquire must be a real hold and not
/// the nested bypass. Regression: a bool re-entrancy criterion would give an unprotected empty
/// guard. The "thief" leaves at once (lease back to zero) to isolate the TLS record vs actual
/// lease mismatch.
#[test]
fn a_thread_whose_lease_was_stolen_re_acquires_normally() {
    let _serial = serial();
    let _reset = LeaseReset;
    let victim =
        acquire_session_build_lock(std::time::Duration::from_secs(5)).expect("空闲时租约必须可得");
    // Simulate "stolen and then released": the lease is empty, the victim's TLS record still
    // points to its own ticket.
    lease().store(0, Ordering::SeqCst);

    let again = acquire_session_build_lock(std::time::Duration::from_secs(5))
        .expect("租约空闲时本线程必须能重新真实持有");
    assert!(!again.nested, "TLS 记录失配时不得返回空守卫（嵌套旁路）");

    // And this hold is real: another thread must not get it.
    let blocked = std::thread::spawn(|| {
        acquire_session_build_lock(std::time::Duration::from_millis(50)).is_err()
    })
    .join()
    .expect("join");
    assert!(blocked, "重新持有期间其它线程必须拿不到租约");

    drop(again);
    drop(victim); // its release CAS does not match and must be harmless
    assert_eq!(lease().load(Ordering::Acquire), 0, "最终租约必须归零");
}

/// Invariant: a legitimate long run with continuous heartbeats is never preempted; only silence
/// past the threshold may be. The heartbeat exists to tell "long running" from "stuck" (the
/// single-round timeout 120 s once exceeded the steal threshold 90 s, so slow benchmarks were
/// misjudged). The test clock fast-forwards the holding time to avoid real waiting.
#[test]
fn a_heartbeating_holder_is_never_stolen_and_a_silent_one_is() {
    let _serial = serial();
    let _reset = LeaseReset;
    // Phase 1: the holder keeps heartbeating while the clock advances far past the threshold; the
    // waiter must wait out its own timeout and fail.
    TEST_CLOCK_MS.store(1_000, Ordering::Relaxed);
    let holder =
        acquire_session_build_lock(std::time::Duration::from_secs(5)).expect("空闲时租约必须可得");
    let waiter = std::thread::spawn(|| {
        acquire_session_build_lock(std::time::Duration::from_secs(2)).is_err()
    });
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(2) {
        // Every 50 ms of real time advance the virtual clock by 30 s: far above the threshold,
        // but the heartbeat always comes first.
        TEST_CLOCK_MS.fetch_add(30_000, Ordering::Relaxed);
        holder.heartbeat();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        waiter.join().expect("join"),
        "心跳中的持有者不得被抢占（等待者应超时失败）"
    );

    // Phase 2: stop heartbeats and push the clock past the threshold; the waiter must preempt and
    // get the guard.
    let holder_ticket = holder.ticket.get();
    TEST_CLOCK_MS.fetch_add(4 * LEASE_STEAL_AFTER.as_millis() as u64, Ordering::Relaxed);
    let stealer = std::thread::spawn(|| {
        acquire_session_build_lock(std::time::Duration::from_secs(2))
            .expect("静默超阈值的持有者必须可被抢占")
    })
    .join()
    .expect("join");
    assert_ne!(
        stealer.ticket.get(),
        holder_ticket,
        "抢占者必须拿到自己的新票据"
    );
    drop(stealer);
    drop(holder); // its release CAS does not match (lease changed hands); harmless
    assert_eq!(lease().load(Ordering::Acquire), 0, "收尾时租约必须归零");
}

/// Invariant: a busy lease does not mean "model unavailable". Prewarm caches its result in
/// `PREWARM` and `is_available() == false` skips the render chain until restart, so these failures
/// must not be booked.
#[test]
fn a_deferred_prewarm_is_not_verdict_about_the_model() {
    assert!(
        prewarm_verdict(Err(SessionBuildError::Busy {
            waited: std::time::Duration::from_secs(20)
        }))
        .is_none(),
        "租约被占不是结论"
    );
    assert!(
        prewarm_verdict(Err(SessionBuildError::Failed(
            "model file missing".to_string()
        )))
        .is_some(),
        "真失败仍必须记账"
    );
    assert!(prewarm_verdict(Ok(())).is_some());
}

/// A diagnostic budget may only tighten the thread count, never raise it above the render budget.
#[test]
fn the_diagnostic_cap_only_ever_shrinks_the_thread_budget() {
    assert_eq!(apply_diagnostic_cap(16, 0), 16, "0 = 不限制");
    assert_eq!(apply_diagnostic_cap(16, 2), 2);
    assert_eq!(apply_diagnostic_cap(2, 8), 2, "上限比基础值大时不得放大");
    assert_eq!(apply_diagnostic_cap(1, 2), 1);
    assert_eq!(apply_diagnostic_cap(0, 2), 1, "下限恒为 1");
}

/// Dynamic whole-clip separation does not reuse the huge workspace; other roles and Intel macOS
/// keep the original policy.
#[test]
fn cpu_allocator_reuse_is_role_specific() {
    assert!(cpu_memory_reuse(OrtSessionRole::Vocoder));
    assert!(cpu_memory_reuse(OrtSessionRole::PitchDetector));
    assert_eq!(
        cpu_memory_reuse(OrtSessionRole::Separator),
        cfg!(all(target_os = "macos", target_arch = "x86_64"))
    );
}
/// Old and new CPU allocation policies run the same real HNSEP mask with bit-identical output;
/// lower memory must not change DSP semantics.
#[test]
#[ignore = "真实HNSEP CPU分配策略短输入oracle：显式运行"]
fn separator_cpu_allocator_policy_preserves_real_mask_bits() {
    let model = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../src-tauri/resources/models/hnsep/hnsep.onnx");
    let samples = (0..2 * 1025 * 32)
        .map(|index| (index % 257) as f32 / 256. - 0.5)
        .collect::<Vec<_>>();
    let run = |reuse| {
        let (mut session, _) = build_cpu_session_with_memory_reuse(
            &model,
            OrtSessionRole::Separator,
            "cpu-oracle",
            reuse,
        )
        .unwrap();
        let input = ort::value::Tensor::from_array((
            [1usize, 2, 1025, 32],
            samples.clone().into_boxed_slice(),
        ))
        .unwrap();
        let output = session
            .run(ort::inputs![input])
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
            .1;
        output.try_extract_tensor::<f32>().unwrap().1.to_vec()
    };
    let old = run(true);
    let new = run(false);
    assert_eq!(old.len(), new.len());
    assert!(old
        .iter()
        .zip(&new)
        .all(|(old, new)| old.to_bits() == new.to_bits()));
}
/// A 10 s whole-clip input records real ORT operator shapes / output sizes to locate long-source
/// peaks, without changing the model or chunking.
#[test]
#[ignore = "真实HNSEP算子资源profile：显式运行并提供隔离日志前缀"]
fn profile_full_separator_cpu_operators() {
    assert!(std::env::var_os("HIFISHIFTER_HNSEP_ORT_PROFILE_PREFIX").is_some());
    let model = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../src-tauri/resources/models/hnsep/hnsep.onnx");
    let (mut session, _) = build_cpu_session_with_memory_reuse(
        &model,
        OrtSessionRole::Separator,
        "cpu-profile",
        false,
    )
    .unwrap();
    let samples = (0..2 * 1025 * 864)
        .map(|index| (index % 257) as f32 / 256. - 0.5)
        .collect::<Vec<_>>();
    let input =
        ort::value::Tensor::from_array(([1usize, 2, 1025, 864], samples.into_boxed_slice()))
            .unwrap();
    let output = session.run(ort::inputs![input]).unwrap();
    let first = output.into_iter().next().unwrap().1;
    assert!(first
        .try_extract_tensor::<f32>()
        .unwrap()
        .1
        .iter()
        .all(|sample| sample.is_finite()));
    let path = session.end_profiling().unwrap();
    println!("SEPARATOR_OPERATOR_PROFILE {path}");
}

/// Smoke probe frame counts must differ by role. HNSEP's mask-only input is
/// `[batch, 2, 1025, n_frames]`; applying the vocoder's frame count to every dynamic axis would
/// make a 32 MB tensor. The vocoder probe must also equal the production inference length (512
/// frames; see [`VOCODER_SMOKE_FRAMES`]); the coupling to
/// `nsf_hifigan_onnx::CHUNK_MAX_FRAMES_DEFAULT` is pinned there by
/// `vocoder_smoke_probe_matches_the_render_chunk`.
#[test]
fn smoke_probe_frames_are_role_specific() {
    assert_eq!(
        smoke_probe_frames(OrtSessionRole::Separator),
        32,
        "HNSEP probe must stay small"
    );
    assert_eq!(
        smoke_probe_frames(OrtSessionRole::Vocoder),
        VOCODER_SMOKE_FRAMES
    );
    assert_eq!(
        smoke_probe_frames(OrtSessionRole::PitchDetector),
        PITCH_SMOKE_FRAMES
    );
}

/// The HNSEP probe length must satisfy the model's frame-axis divisibility (`n_frames % 32 == 0`,
/// from `hnsep_dsp::SEGMENT_FRAMES`); an illegal count could fail only in the smoke test and look
/// like "GPU unavailable".
#[test]
fn hnsep_probe_frames_satisfy_model_divisibility() {
    let f = smoke_probe_frames(OrtSessionRole::Separator);
    assert_eq!(f % 32, 0, "HNSEP probe frames {f} must be a multiple of 32");
    assert!(f >= 32, "must fit at least one segment, got {f}");
}

/// Probe tensors must stay at kilobyte scale and not grow to MB with new models: computed from
/// HNSEP's real shape `[1, 2, 1025, frames]` with an asserted upper bound (a gate against some
/// future model reusing 4096).
#[test]
fn hnsep_probe_tensor_stays_small() {
    let bins = 1025usize; // n_fft/2 + 1
    let f = smoke_probe_frames(OrtSessionRole::Separator);
    // Shape [1, 2, 1025, frames] (batch, channels, bins, frames)
    let shape = [1usize, 2, bins, f];
    let bytes = shape.iter().product::<usize>() * std::mem::size_of::<f32>();
    assert!(
        bytes <= 512 * 1024,
        "HNSEP smoke probe would allocate {} KB; keep it small",
        bytes / 1024
    );
    // Versus the old value: wrongly using 4096 would be 32 MB
    let wrong_shape = [1usize, 2, bins, PITCH_SMOKE_FRAMES];
    let wrong = wrong_shape.iter().product::<usize>() * std::mem::size_of::<f32>();
    assert!(
        wrong > 16 * 1024 * 1024,
        "sanity: the naive 4096 would indeed be huge ({})",
        wrong
    );
}

/// DirectML disable bookkeeping must be per device, not per process. The old `AtomicBool` turned
/// DirectML off for the whole process after an integrated-GPU (device 1) timeout, so the discrete
/// GPU was never tried and the benchmark silently fell back to CPU.
#[cfg(target_os = "windows")]
#[test]
fn the_directml_disable_latch_is_per_device() {
    let mut state = DmlDisableState::default();
    assert!(!state.is_disabled(Some(0)));
    assert!(!state.is_disabled(Some(1)));

    // Disable the integrated GPU only: the discrete GPU must stay usable.
    assert!(state.disable(Some(1)), "first disable flips the state");
    assert!(state.is_disabled(Some(1)));
    assert!(!state.is_disabled(Some(0)), "the dGPU must survive");
    assert!(!state.disable(Some(1)), "second disable is a no-op");

    // Undoable after a diagnostic run succeeds, so the user need not restart the app.
    assert!(state.enable(Some(1)));
    assert!(!state.is_disabled(Some(1)));
    assert!(!state.enable(Some(1)), "re-enabling twice is a no-op");

    // With an unknown device (DXGI enumeration failed) only a global disable is possible, and then
    // every device counts as disabled.
    assert!(state.disable(None));
    assert!(state.is_disabled(None));
    assert!(state.is_disabled(Some(0)));
    assert!(state.is_disabled(Some(1)));
}

#[cfg(target_os = "windows")]
#[test]
fn auto_directml_skips_the_strict_probe() {
    assert!(!session_build::should_probe_strict_directml(
        OrtSessionRole::Vocoder,
        "auto"
    ));
    assert!(!session_build::should_probe_strict_directml(
        OrtSessionRole::PitchDetector,
        "auto"
    ));
    assert!(!session_build::should_probe_strict_directml(
        OrtSessionRole::Separator,
        "auto"
    ));
    assert!(session_build::should_probe_strict_directml(
        OrtSessionRole::Vocoder,
        "directml"
    ));
    assert!(session_build::should_probe_strict_directml(
        OrtSessionRole::PitchDetector,
        "gpu"
    ));
    // GAME always builds directly with CPU fallback, regardless of choice.
    assert!(!session_build::should_probe_strict_directml(
        OrtSessionRole::Game,
        "directml"
    ));
}
