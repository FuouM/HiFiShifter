/**
 * Timeline render kernel: dirty-flag + rAF render loop (`invalidate()` coalesces, `flush()` draws synchronously).
 * Idle costs zero CPU; `draw()` runs after `dirty = false`.
 * Design notes: docs/frontend/components/layout/renderKernel/renderLoop.md
 */

/** 渲染循环构造参数。 */
export interface RenderLoopOptions {
    /** 绘制回调（同步执行；内部不得抛出未捕获异常）。 */
    draw: () => void;
    /**
     * 帧调度（默认 `requestAnimationFrame`）。
     *
     * @param callback 帧回调。
     * @returns 帧句柄。
     */
    requestFrame?: (callback: FrameRequestCallback) => number;
    /**
     * 取消帧（默认 `cancelAnimationFrame`）。
     *
     * @param handle 帧句柄。
     */
    cancelFrame?: (handle: number) => void;
}

/** 渲染循环句柄。 */
export interface RenderLoop {
    /** 标脏并调度一帧（同一帧内多次调用只绘制一次）。 */
    invalidate(): void;
    /**
     * **立即**提交当前脏状态（不等待下一帧）：取消已排队的帧 → 清脏 → 绘制。
     *
     * 未标脏时什么都不做（与 `invalidate` 的去重语义一致），因此可以安全地放在高频
     * 路径上。停止后不绘制（同 `invalidate`）。
     *
     * 【为什么需要它：DOM 与 GL 必须落在同一个任务里】
     * 默认调度（rAF 合并）对**纯自绘**面板是完备的：没有随原生滚动移动的 DOM 内容层，
     * 绘制早晚一帧用户看不出来。但参数编辑器不是纯自绘——它的输入路径会在事件任务里
     * **同步**写下 DOM / Canvas2D（缩放落地时的标尺 transform、网格层、主画布、值域
     * 滚动条），此时 GL 侧（参数线 / 原始音高线 / 播放头）要等下一帧才跟上，屏幕上就
     * 出现"同一份视口、两套图层不同帧"的分裂。
     *
     * 实测（Chrome，参数编辑器内滚轮缩小）：面板在 t=6384 写下 DOM/Canvas2D，GL 到
     * t=6446 才用同一个 scrollLeft 重绘——相差一帧到数帧（React 提交 + rAF 重新排队），
     * 用户看到的就是"这些线迟缓几帧"。这类路径改为调用本方法后，DOM 与 GL 在同一任务
     * 内提交，手感与旧实现（原生滚动 + 同步重绘）一致。
     */
    flush(): void;
    /** 启动循环（挂载时调用）；本身不绘制。 */
    start(): void;
    /** 停止循环并取消未执行的帧。 */
    stop(): void;
    /** 当前是否有未处理的脏标记（诊断 / 测试用）。 */
    isDirty(): boolean;
}

/**
 * 创建渲染循环。
 *
 * 流程：`invalidate` 置脏并按需调度 → 帧回调检查运行状态与脏标记 → 清脏后执行
 * `draw`。
 *
 * 特殊说明：帧回调即使在被 `stop()` 取消后仍被调用（浏览器边界情况），也会因
 * `running === false` 直接返回，不会在卸载后执行绘制。
 *
 * @param options 构造参数。
 * @returns 循环句柄；须长生命周期持有（随宿主视图创建 / 销毁）。
 */
export function createRenderLoop(options: RenderLoopOptions): RenderLoop {
    const requestFrame =
        options.requestFrame ??
        ((callback: FrameRequestCallback) => requestAnimationFrame(callback));
    const cancelFrame = options.cancelFrame ?? ((handle: number) => cancelAnimationFrame(handle));

    let frameHandle: number | null = null;
    let running = false;
    let dirty = false;

    /** 帧回调：清脏后绘制。 */
    function tick(): void {
        frameHandle = null;
        if (!running || !dirty) return;
        dirty = false;
        options.draw();
    }

    /** 按需调度一帧（已在队列中则跳过）。 */
    function schedule(): void {
        if (!running || frameHandle !== null) return;
        frameHandle = requestFrame(tick);
    }

    return {
        invalidate() {
            dirty = true;
            schedule();
        },

        flush() {
            if (!running || !dirty) return;
            // 先取消已排队的帧再绘制：本次绘制已经覆盖了那一帧要做的全部工作，
            // 留着它只会多画一次（绘制很贵——曲线层每帧重建几何）。
            if (frameHandle !== null) {
                cancelFrame(frameHandle);
                frameHandle = null;
            }
            dirty = false;
            options.draw();
        },

        start() {
            running = true;
        },

        stop() {
            running = false;
            dirty = false;
            if (frameHandle !== null) {
                cancelFrame(frameHandle);
                frameHandle = null;
            }
        },

        isDirty() {
            return dirty;
        },
    };
}
