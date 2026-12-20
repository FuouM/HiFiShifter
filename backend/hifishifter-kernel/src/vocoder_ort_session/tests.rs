use super::*;

/// `HIFISHIFTER_ORT_EP=cpu` 必须压过运行时覆盖：UI 设置的默认值是 `auto`，
/// 而它会在进程启动时通过 `set_runtime_ep_override` 写入。少了这条优先级，
/// 无 GPU 的 CI runner 会去建 WebGPU 会话，并在 Dawn/Tint 线程里把堆写坏。
/// 环境变量是进程级状态，用 serial() 与别的用例隔开，退出前恢复原值。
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

/// 预算作用域重叠（启动时三个预热线程并发进入）时，先结束的不得解除上限，
/// 最后一个离开者必须清零 —— 旧实现会把上限永久泄漏成 2（第 5 轮审查 P2-1）。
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

/// 全局租约是进程级的：涉及它的用例必须串行，否则一个用例持锁会让另一个用例
/// 读到"别人在构建"。
static LEASE_SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    LEASE_SERIAL.lock_or_recover()
}

/// 每个租约用例的收尾：无论成败（panic 也走 Drop），把进程级租约与测试时钟
/// 复位。进程级状态 + cargo 并行测试意味着一个用例留下的孤儿票据会把
/// 后续**所有**租约用例污染成"busy" —— 失败必须失败得干净。
struct LeaseReset;
impl Drop for LeaseReset {
    fn drop(&mut self) {
        lease().store(0, Ordering::SeqCst);
        TEST_CLOCK_MS.store(u64::MAX, Ordering::Relaxed);
    }
}

/// **不变量：租约挡得住别的线程、挡不住自己、释放后能再取。**
///
/// 【为什么这三条必须一起钉】诊断运行现在整段持有它（`begin_diagnostic_run`）：
/// * 挡不住别的线程 ⇒ 两个 DML 会话并发创建 ⇒ 驱动层挂起；
/// * 挡不住自己 ⇒ 诊断内部的构建路径等满 20 秒后失败 ⇒ 基准测试永远跑不完；
/// * 释放不掉 ⇒ 之后所有渲染都拿不到会话。
#[test]
fn the_build_lease_is_held_exclusively_and_is_reentrant_on_its_own_thread() {
    let _serial = serial();
    let _reset = LeaseReset;
    let outer =
        acquire_session_build_lock(std::time::Duration::from_secs(5)).expect("空闲时租约必须可得");

    // 同线程重入：立刻成功（1 ms 预算），而不是等满再失败。
    let nested = acquire_session_build_lock(std::time::Duration::from_millis(1))
        .expect("同线程重入必须立刻成功，否则诊断会自锁");
    drop(nested);
    // 内层释放不得放掉外层。
    assert!(
        lease().load(Ordering::Acquire) != 0,
        "内层守卫 Drop 不得释放外层租约"
    );

    // 另一个线程：有界失败，而不是永久阻塞。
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

/// **不变量：心跳推进持有时间戳，但不改变票据身份。**
///
/// 【为什么这是回归测试】抢占阈值读的是票据里的时间戳。若心跳改写了票据本身
/// （而不只是高位时间戳），`Drop` 的 `compare_exchange` 就对不上 —— 租约永远
/// 释放不掉，之后所有会话构建都会在 20 秒后失败。若没有心跳，一次合法但慢的
/// 基准测试（实测 31–134 秒）会在 90 秒处被判卡死并遭抢占，而抢占的后果正是
/// 那把锁要防的驱动层挂起。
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

/// **不变量：抢占成功必须把守卫交给抢占者，而不是把租约孤立。**
///
/// 【为什么这是回归测试】曾经的实现里，抢占 CAS 成功后走的是 `continue`：下一轮
/// 看到的是**自己上一轮写入的票据**，`CAS(0, …)` 永远不再成立，等待者只能等满
/// 超时失败 —— 而租约从此停在一个无人持有的票据上：原持有者的心跳与 Drop 都
/// 对不上号，抢占者没拿到守卫。之后每一次会话构建都会等满超时失败，直到进程
/// 重启 —— 恰好是这把锁要防的"永久失去渲染能力"。
#[test]
fn a_successful_steal_returns_a_usable_guard() {
    let _serial = serial();
    let _reset = LeaseReset;
    // 伪造一个远超阈值前取得、再无人推进的票据（模拟持有者卡死）。
    // 【为什么拨快测试时钟】单调时钟的零点是进程启动，刚起进程时 now_ms 很小，
    // "now - 100s" 会饱和成 0 —— 票据反而显得年轻。测试时钟把时刻抬到
    // 1000s，伪造与真实取锁共用同一时钟，读数一致。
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

/// **不变量：本线程的租约被抢占后，再获取必须是真实持有，不得走嵌套旁路。**
///
/// 【为什么这是回归测试】可重入判据若只记"我持过锁"（布尔）而不记票据，被抢后
/// 本线程仍会被记为持锁者，嵌套获取会拿到一个**不设防的空守卫**直接去建会话
/// —— 重新打开两种致命并发（并发建 DML 会话、建会话撞上首次推理）。这里让
/// "小偷"拿完就走（租约归零），隔离出纯粹的"TLS 记录 vs 实际租约"失配场景。
#[test]
fn a_thread_whose_lease_was_stolen_re_acquires_normally() {
    let _serial = serial();
    let _reset = LeaseReset;
    let victim =
        acquire_session_build_lock(std::time::Duration::from_secs(5)).expect("空闲时租约必须可得");
    // 模拟"被抢走又释放"：租约现在是空的，victim 的 TLS 记录还指着自己的票据。
    lease().store(0, Ordering::SeqCst);

    let again = acquire_session_build_lock(std::time::Duration::from_secs(5))
        .expect("租约空闲时本线程必须能重新真实持有");
    assert!(!again.nested, "TLS 记录失配时不得返回空守卫（嵌套旁路）");

    // 而且这次持有是真的：另一线程必须拿不到。
    let blocked = std::thread::spawn(|| {
        acquire_session_build_lock(std::time::Duration::from_millis(50)).is_err()
    })
    .join()
    .expect("join");
    assert!(blocked, "重新持有期间其它线程必须拿不到租约");

    drop(again);
    drop(victim); // 它的释放 CAS 对不上号，必须无害
    assert_eq!(lease().load(Ordering::Acquire), 0, "最终租约必须归零");
}

/// **不变量：持续心跳的合法长跑绝不遭抢占；静默超过阈值才可被抢。**
///
/// 【为什么两条钉在一起】心跳机制的全部意义就是把"跑得久"与"卡死了"分开：
/// 单轮推理的超时（120s）一度大于抢占阈值（90s），且预热轮之前没有心跳 ——
/// 健康但慢的基准测试会被误判卡死，抢占者与被抢占者同时在驱动层操作 DML。
/// 用测试时钟拨快"持有时长"，免去真实等待。
#[test]
fn a_heartbeating_holder_is_never_stolen_and_a_silent_one_is() {
    let _serial = serial();
    let _reset = LeaseReset;
    // 阶段一：持有者持续心跳，时钟推进远超阈值 —— 等待者必须等满自己的超时失败。
    TEST_CLOCK_MS.store(1_000, Ordering::Relaxed);
    let holder =
        acquire_session_build_lock(std::time::Duration::from_secs(5)).expect("空闲时租约必须可得");
    let waiter = std::thread::spawn(|| {
        acquire_session_build_lock(std::time::Duration::from_secs(2)).is_err()
    });
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(2) {
        // 每 50ms 真实时间把虚拟时钟推 30s：远超阈值，但心跳总在前头。
        TEST_CLOCK_MS.fetch_add(30_000, Ordering::Relaxed);
        holder.heartbeat();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        waiter.join().expect("join"),
        "心跳中的持有者不得被抢占（等待者应超时失败）"
    );

    // 阶段二：停止心跳，把时钟推过阈值 —— 等待者必须抢占成功并拿到守卫。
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
    drop(holder); // 它的释放 CAS 对不上号（租约已易主又归零），必须无害
    assert_eq!(lease().load(Ordering::Acquire), 0, "收尾时租约必须归零");
}

/// **不变量：租约被占不算"模型不可用"。**
///
/// 【为什么这是回归测试】预热把结果缓存进 `PREWARM`，而 `is_available() == false`
/// 会让渲染链整条跳过直到重启。于是"用户恰好在预热跑完前点了基准测试"会变成
/// 一次永久停机 —— 除非这两类失败不被记账。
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

/// 诊断预算只能**收紧**线程数，绝不能把它放大到超过渲染级预算。
#[test]
fn the_diagnostic_cap_only_ever_shrinks_the_thread_budget() {
    assert_eq!(super::apply_diagnostic_cap(16, 0), 16, "0 = 不限制");
    assert_eq!(super::apply_diagnostic_cap(16, 2), 2);
    assert_eq!(
        super::apply_diagnostic_cap(2, 8),
        2,
        "上限比基础值大时不得放大"
    );
    assert_eq!(super::apply_diagnostic_cap(1, 2), 1);
    assert_eq!(super::apply_diagnostic_cap(0, 2), 1, "下限恒为 1");
}
use super::{smoke_probe_frames, OrtSessionRole, PITCH_SMOKE_FRAMES, VOCODER_SMOKE_FRAMES};
/// 动态整段分离不复用巨型工作区；其它角色和Intel macOS原策略保持。
#[test]
fn cpu_allocator_reuse_is_role_specific() {
    assert!(super::cpu_memory_reuse(OrtSessionRole::Vocoder));
    assert!(super::cpu_memory_reuse(OrtSessionRole::PitchDetector));
    assert_eq!(
        super::cpu_memory_reuse(OrtSessionRole::Separator),
        cfg!(all(target_os = "macos", target_arch = "x86_64"))
    );
}
/// 新旧CPU分配策略运行同一真实HNSEP mask，输出逐bit一致；不以更小内存改变DSP语义。
#[test]
#[ignore = "真实HNSEP CPU分配策略短输入oracle：显式运行"]
fn separator_cpu_allocator_policy_preserves_real_mask_bits() {
    let model = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../src-tauri/resources/models/hnsep/hnsep.onnx");
    let samples = (0..2 * 1025 * 32)
        .map(|index| (index % 257) as f32 / 256. - 0.5)
        .collect::<Vec<_>>();
    let run = |reuse| {
        let (mut session, _) = super::build_cpu_session_with_memory_reuse(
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
/// 10秒整段输入记录真实ORT算子形状/输出大小，用于定位长源峰值，不修改模型或切块。
#[test]
#[ignore = "真实HNSEP算子资源profile：显式运行并提供隔离日志前缀"]
fn profile_full_separator_cpu_operators() {
    assert!(std::env::var_os("HIFISHIFTER_HNSEP_ORT_PROFILE_PREFIX").is_some());
    let model = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../src-tauri/resources/models/hnsep/hnsep.onnx");
    let (mut session, _) = super::build_cpu_session_with_memory_reuse(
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

/// 烟测探针的帧数必须按角色区分。
///
/// 【为什么必须钉住】HNSEP 的 mask-only 模型输入是 `[batch, 2, 1025, n_frames]`；
/// 若把声码器的帧数套到**每个**动态维，探针张量是 `[1, 2, 1025, 4096]`
/// = **32 MB**（旧波形域模型只要 16 KB）。烟测只为证明"EP 能跑通一次推理"，
/// 不该分配几十 MB。
///
/// 声码器的探针还必须等于**生产推理长度**（512 帧）—— 见
/// [`VOCODER_SMOKE_FRAMES`] 的说明：探针比生产大 8 倍，会把"慢"误判成"挂起"。
/// 该值与 `nsf_hifigan_onnx::CHUNK_MAX_FRAMES_DEFAULT` 的耦合由那边的
/// `vocoder_smoke_probe_matches_the_render_chunk` 测试钉住。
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

/// HNSEP 探针长度必须满足模型对帧轴的整除约束（`n_frames % 32 == 0`）。
///
/// 【为什么重要】该约束来自 `hnsep_dsp::SEGMENT_FRAMES`（网络要求帧数是 32 的
/// 倍数，见该常量说明）。探针若给出非法帧数，DML/CoreML 可能仅在烟测阶段失败，
/// 表现为"GPU 不可用"而实际是探针长度选错 —— 极难定位。
#[test]
fn hnsep_probe_frames_satisfy_model_divisibility() {
    let f = smoke_probe_frames(OrtSessionRole::Separator);
    assert_eq!(f % 32, 0, "HNSEP probe frames {f} must be a multiple of 32");
    assert!(f >= 32, "must fit at least one segment, got {f}");
}

/// 探针张量规模必须保持在**千字节级**，不得因新增模型而膨胀到 MB 级。
///
/// 用 HNSEP 的真实形状 `[1, 2, 1025, frames]` 计算并断言上界；
/// 这是防止"未来某个模型又套上 4096"的回归闸门。
#[test]
fn hnsep_probe_tensor_stays_small() {
    let bins = 1025usize; // n_fft/2 + 1
    let f = smoke_probe_frames(OrtSessionRole::Separator);
    // 形状 [1, 2, 1025, frames]（batch, channels, bins, frames）
    let shape = [1usize, 2, bins, f];
    let bytes = shape.iter().product::<usize>() * std::mem::size_of::<f32>();
    assert!(
        bytes <= 512 * 1024,
        "HNSEP smoke probe would allocate {} KB; keep it small",
        bytes / 1024
    );
    // 与旧值对比：若误用 4096 会是 32 MB
    let wrong_shape = [1usize, 2, bins, PITCH_SMOKE_FRAMES];
    let wrong = wrong_shape.iter().product::<usize>() * std::mem::size_of::<f32>();
    assert!(
        wrong > 16 * 1024 * 1024,
        "sanity: the naive 4096 would indeed be huge ({})",
        wrong
    );
}

/// DirectML 的禁用记账必须**按设备**，不能按进程。
///
/// 【为什么必须钉住】旧实现是一个 `AtomicBool`：集显（device 1）首次推理
/// 超时就把整个进程的 DirectML 关掉 —— 独显（device 0）从此不会被尝试，
/// 而基准测试的 DirectML 分支会静默退化成 CPU（用户只看到"DirectML 可用 /
/// 失败"）。实测日志：`disable_directml` 之后紧跟
/// `DirectML disabled for this process (earlier smoke test hung) — using CPU`。
#[cfg(target_os = "windows")]
#[test]
fn the_directml_disable_latch_is_per_device() {
    let mut state = super::DmlDisableState::default();
    assert!(!state.is_disabled(Some(0)));
    assert!(!state.is_disabled(Some(1)));

    // 只禁用集显：独显必须保持可用。
    assert!(state.disable(Some(1)), "first disable flips the state");
    assert!(state.is_disabled(Some(1)));
    assert!(!state.is_disabled(Some(0)), "the dGPU must survive");
    assert!(!state.disable(Some(1)), "second disable is a no-op");

    // 诊断跑通后可以撤销，用户不必重启应用。
    assert!(state.enable(Some(1)));
    assert!(!state.is_disabled(Some(1)));
    assert!(!state.enable(Some(1)), "re-enabling twice is a no-op");

    // 不知道设备时（DXGI 枚举失败）只能整体禁用，且此时任何设备都算禁用。
    assert!(state.disable(None));
    assert!(state.is_disabled(None));
    assert!(state.is_disabled(Some(0)));
    assert!(state.is_disabled(Some(1)));
}
