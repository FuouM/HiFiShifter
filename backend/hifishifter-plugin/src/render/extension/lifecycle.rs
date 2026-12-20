//! 组件生命周期：VST3 与 CLAP **共用的唯一入口序列**。
//!
//! 【为什么顺序必须共享】两个格式的回调名字不同（setActive / activate、
//! setProcessing / start_processing、terminate / destroy），但每个回调对插件状态机的
//! 含义完全相同：激活时恢复挂起的预览、清掉上一遍的流几何、主动重同步；停止处理时
//! 收尾处理 pass、冻结宿主时钟；终止时停掉实例 worker。
//!
//! 这些顺序此前只写在 VST3 入口里，CLAP 外壳因此少了一整组状态迁移：同一个宿主动作
//! （失活再激活、停止处理、销毁实例）在两个格式里得到不同的实例状态，而症状只会在
//! 其中一个格式上出现 —— 第二遍播放不出声、捕获接不上、实例销毁后 actor 线程不退出。
//!
//! 【纪律】外壳只回答"哪个回调对应哪个语义"；顺序本身写在这里。新增任何一条状态迁移
//! 都必须落进这个文件，否则下一次格式扩展会再漏一遍。

use super::*;

/// 离线 pass 首块最多等多久（毫秒）。见 [`ExtensionOwner::await_offline_first_block`]。
///
/// 【为什么是 5 s 而不是 15 s】15 s 是整轮离线准备的预算（`OFFLINE_PREPARE_TIMEOUT`），
/// 而这里等的是"第一个块之前"。实测离线准备在一次正常导出里 0.2–1.5 s 收敛；
/// 5 s 已经覆盖了一个数量级的余量，再长就只会在不收敛的会话里白等。
const OFFLINE_FIRST_BLOCK_BUDGET: std::time::Duration = std::time::Duration::from_millis(5_000);

impl ExtensionOwner {
    /// 宿主声明工程采样率（并可选声明离线意图）：两种格式唯一的 setup 序列。
    ///
    /// 【为什么采样率与离线准备同处一个入口】它们同属"宿主在 process 之前声明的处理
    /// 条件"：VST3 在 `setupProcessing` 给，CLAP 在 `activate` 与 `clap.render.set` 给。
    /// 分成两处记录必然漂移 —— 采样率决定快照选择，离线意图决定要不要在出第一块之前
    /// 把渲染准备好，两者必须由同一个调用点落定。
    ///
    /// 【为什么失败返回 Err 而不是让调用方忽略】离线准备超时只该让本次产物降级成静音，
    /// 不该让宿主把插件踢出链路；错误交给外壳记日志 —— "失败之后怎么办"由各自 ABI
    /// 决定（VST3 仍返回 kResultOk，CLAP 仍返回 true）。
    pub fn setup_processing(
        self: &Arc<Self>,
        sample_rate: f64,
        offline_declared: bool,
    ) -> Result<(), String> {
        self.set_setup_sample_rate(sample_rate);
        // 【为什么进程模式也在这里落定】setup_process_mode 回答的是"宿主声明的是
        // 实时还是离线"，而它有三个读者：离线准备要不要**要求**用户曲线
        // （capture_prepare_job）、冻结预览的资格判定（note_preview_block）、以及
        // processing_started 的离线意图。此前只有 VST3 在 setupProcessing 里写它，
        // CLAP 从不写 ⇒ 恒为 0 ⇒ CLAP 的离线导出会发布一份**没有用户曲线**的产物
        // （正是 capture_render_input 文档里那条"烘焙进产物"的失败）。
        // CLAP 没有 kPrefetch 这一档，实时一律记 0、离线记 2，与 VST3 的枚举同值。
        self.set_setup_process_mode(if offline_declared { 2 } else { 0 });
        self.arm_capture_rendering();
        if !offline_declared {
            return Ok(());
        }
        self.prepare_offline_now("setup_processing")
    }

    /// 离线准备在宿主回调上的唯一入口：**尝试一次**，不等合成。
    ///
    /// 【为什么不能等】`setup_processing` / `processing_started` 都在宿主的 UI 线程上。
    /// 旧实现在这里轮询到 15 s（`OFFLINE_PREPARE_TIMEOUT`）：合成一旦不收敛，宿主就冻
    /// 满 15 秒，导出以"宿主未响应"收场 —— 而这正是要修的那一类缺陷。
    ///
    /// 【没准备好怎么办】起一条**专用的收尾线程**（`spawn_offline_prepare_worker`）继续
    /// 把这一轮做完，然后返回 `Err`：外壳按各自的 ABI 记日志并继续（VST3 仍回
    /// `kResultOk`），宿主自己的导出线程照常跑 —— 它拿到的是"还在准备"，而不是"卡住"。
    ///
    /// 【读数】`[capture] offline prepare: ready=... waited_ms=... reason=...`：这一行
    /// 同时回答"准备好了没有"与"等没等"，下次现场不必再从导出产物反推。
    fn prepare_offline_now(self: &Arc<Self>, at: &'static str) -> Result<(), String> {
        let started = std::time::Instant::now();
        let readiness = self.try_prepare_offline_once()?;
        let waited_ms = started.elapsed().as_millis();
        if readiness.is_ready() {
            log::info!("[capture] offline prepare: ready=true waited_ms={waited_ms} at {at}");
            return Ok(());
        }
        let reason = readiness.reason();
        crate::log_line(&format!(
            "[capture] offline prepare: ready=false waited_ms={waited_ms} reason={reason} at {at}"
        ));
        self.spawn_offline_prepare_worker();
        Err(format!(
            "offline preparation is still running ({reason}) after {waited_ms} ms; a background \
             worker is finishing it"
        ))
    }

    /// 起一条后台收尾线程把离线准备做完（同一时刻只允许一条）。
    ///
    /// 【为什么是线程而不是"让宿主再调一次"】宿主不会重试 `setupProcessing`。它声明离线
    /// 之后就直接开渲染，而渲染线程比实时快一到两个数量级 —— 没有人接着做，这一趟产物
    /// 就是静音。收尾线程是唯一既不冻宿主、又不放弃这次机会的落点。
    fn spawn_offline_prepare_worker(self: &Arc<Self>) {
        if self
            .offline_prepare_worker
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let owner = Arc::clone(self);
        let started = std::time::Instant::now();
        let spawned = std::thread::Builder::new()
            .name("hifishifter-offline-prepare".into())
            .spawn(move || {
                let result = owner.prepare_offline_blocking(started + OFFLINE_PREPARE_TIMEOUT);
                owner.offline_prepare_worker.store(false, Ordering::Release);
                let waited_ms = started.elapsed().as_millis();
                match result {
                    Ok(()) => {
                        log::info!("[capture] offline prepare: ready=true waited_ms={waited_ms}")
                    }
                    Err(error) => log::warn!(
                        "[capture] offline prepare: ready=false waited_ms={waited_ms} error={error}"
                    ),
                }
            });
        if spawned.is_err() {
            self.offline_prepare_worker.store(false, Ordering::Release);
        }
    }

    /// 离线 pass 的**首块**：等快照就绪，别把静音烘进产物。
    ///
    /// 【为什么这条等待可以存在】它只发生在**离线渲染线程**上（`process_mode == 2`
    /// / CLAP 的 render 模式）。那条线程不是实时线程、也不泵宿主的消息队列 ——
    /// 与"宿主回调上不许等"（`host::in_host_call`）是两件不同的事。
    ///
    /// 【为什么必须等】`setup_processing` 只**排**一次离线准备就返回（它跑在宿主 UI
    /// 线程上，等满 15 s 就是一次 `AppHangB1`，见 `prepare_offline_now`）。宿主随后
    /// 立刻开始渲染，而它的渲染线程比实时快一到两个数量级 —— 第一个块经常落在
    /// "快照还没发布"的窗口里。此前那一块写零，整份导出从此是静音：现场
    /// （REAPER 7.8.5，2026-12-01 01:40:39）`Offline preparation failed after
    /// setupProcessing … offline output will be silent until preparation succeeds`
    /// 后面紧跟的就是一份全零产物。
    ///
    /// 【为什么只等一次】等过一次之后仍不就绪，说明这一轮本来就不收敛（没有文档、
    /// 宿主模型没到、区域分配还在变）。继续等只会把导出拖死；让后续块照常走
    /// `RenderOutcome::NotReady` 并留下读数，比无限期挂着诚实。
    pub(crate) fn await_offline_first_block(&self) {
        if self.offline_first_block_waited.swap(true, Ordering::AcqRel) {
            return;
        }
        if !self.renders_playback() || self.snapshots.iter().all(|snapshot| snapshot.is_ready()) {
            return;
        }
        // 【为什么还要这一道】音频线程在极端情况下也可能是宿主同步调进来的（某些宿主
        // 会在 UI 线程上驱动一次离线预卷）。那种线程上睡满预算是又一次消息泵冻结。
        // 同 `prepare_offline_blocking`：视图节拍与 ARA 模型回调都是宿主主线程，
        // 但它们不在任何 `HostCallGuard` 里 —— 判据必须是「任何宿主线程」。
        if crate::host::on_host_thread() {
            return;
        }
        let started = std::time::Instant::now();
        let deadline = started + OFFLINE_FIRST_BLOCK_BUDGET;
        while std::time::Instant::now() < deadline {
            if self.snapshots.iter().all(|snapshot| snapshot.is_ready()) {
                log::info!(
                    "[capture] offline first block: snapshots ready after {} ms (waited on the render thread)",
                    started.elapsed().as_millis()
                );
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        log::warn!(
            "[capture] offline first block: snapshots still not ready after {} ms; the rest of this pass renders NotReady",
            started.elapsed().as_millis()
        );
    }

    /// 组件进入激活状态（VST3 `setActive(true)` / CLAP `activate`）。
    pub fn component_activated(&self) {
        /*
         * 【构建身份：每次激活都要能回答，但只在**它变化时**打一行】日志头只在进程
         * 启动写一次，而宿主可以在同一进程里卸载/重载插件、也可以在一次会话里多次
         * setActive；用户报"我装了新包但还是旧行为"时需要一条与这次激活同时刻的证据。
         * 现场 366 行 `[build] loaded …` 内容逐字相同（一次 53 实例的工程里每个实例各
         * 一条），它描述的是构建而不是事件。边沿触发同时满足两件事：第一次激活一定
         * 有一行，而版本真的变了（换包、热重载）也一定会再出现一行。
         */
        let version = hifishifter_kernel::build_info::display_version(env!("CARGO_PKG_VERSION"));
        let dirty = hifishifter_kernel::build_info::dirty();
        hifishifter_kernel::log_limiter::emit_on_change(
            log::Level::Info,
            "build.loaded",
            (version.clone(), dirty),
            || format!("[build] loaded {version} (dirty={dirty})"),
        );
        self.note_component_activated();
        // 【预览跨失活保留 cursor】重新激活时若有一个挂起的预览，恢复它；否则清掉
        // 上一轮的几何（同一 raw 的第一块会被判成 Resting，输出继续读上一张 take）。
        if !self.resume_processing_preview() {
            self.reset_transport_session("component_activated");
        }
        // 【WP-6：只登记，不在宿主回调里做全量枚举】后台/前台切换后宿主可能已重建
        // 几何或恢复源访问；但批量粘贴时 108 个实例会各来一次 `setActive`，每次同步
        // 枚举整棵轨道树就是 O(N²)。登记一次文档级重同步，由结构闸的下一拍合并成一次。
        self.note_instance_activated();
    }

    /// 组件离开激活状态（VST3 `setActive(false)` / CLAP `deactivate`）。
    pub fn component_deactivated(&self) {
        self.note_component_deactivated();
    }

    /// 开始处理（VST3 `setProcessing(true)` / CLAP `start_processing`）。
    ///
    /// `offline_declared` = 宿主在这一阶段声明过离线模式。VST3 的声明点是
    /// `setupProcessing` 的 process_mode，CLAP 是 `clap.render.set`。
    pub fn processing_started(self: &Arc<Self>, offline_declared: bool) {
        // 每一次处理 pass 都是一次新的机会：离线首块的等待预算按 pass 重置。
        self.offline_first_block_waited
            .store(false, Ordering::Release);
        // 恢复挂起的预览：cursor 与 pass 原样接上。
        if self.resume_processing_preview() {
            return;
        }
        if !offline_declared {
            return;
        }
        // 【离线预览的第二个入口】有些宿主声明离线模式之后直到开始处理才真正开始预览。
        // 与 `setup_processing` 走**同一个**入口：尝试一次、不等、失败只记日志 ——
        // 这条线程同样是宿主的 UI 线程（见 `prepare_offline_now`）。
        if let Err(error) = self.prepare_offline_now("processing_started") {
            crate::log_line(&format!(
                "Offline preparation at processing start deferred: {error}"
            ));
        }
    }

    /// 停止处理（VST3 `setProcessing(false)` / CLAP `stop_processing`）。
    pub fn processing_stopped(&self) {
        self.record_processing_stop();
        if self.processing_pass_is_preview() {
            // 【预览只挂起】非实时预览完全可能在每个 chunk 之间调用停止处理。结束 pass
            // 会把 cursor/几何清空，下一块只能重新从候选开始 —— 看起来就是"只录了 1 秒"。
            self.suspend_processing_preview("processing_stopped");
        } else {
            self.note_processing_stopped();
        }
    }

    /// 宿主要求丢弃跨块状态（CLAP `plugin.reset`）。
    ///
    /// 【为什么不能是空实现】`clap/plugin.h` 的 reset 语义是"清掉会跨 process 调用残留
    /// 的状态"：宿主在定位、循环回卷、离线分段之间调它。本插件唯一跨块残留的就是
    /// **会话边界**（流几何、每流播放位、rung latch、捕获时钟）—— 不在这里清，下一块
    /// 会被判成"上一遍的延续"，表现是定位后第一块读旧快照、或捕获接不上。
    /// 它与 `processing_stopped` 走同一个原子量序列，因此可在音频线程调用。
    pub fn processing_reset(&self) {
        self.reset_transport_session("host reset");
    }

    /// 组件终止（VST3 `terminate` / CLAP `destroy`）：停 worker、释放宿主适配器。
    ///
    /// 【为什么必须在销毁实例之前调】会话 actor 与准备 worker 都持有指向本 owner 的
    /// 强引用，不先关闭邮箱线程就不会退出 —— 每销毁一个实例就漏一条线程与它持有的全部
    /// 内存。VST3 在 `terminate` 里调的是同一个方法。
    pub fn component_terminated(&self) {
        self.stop_editor();
    }
}

#[cfg(test)]
mod tests;
