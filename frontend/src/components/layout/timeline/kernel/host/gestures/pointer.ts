/**
 * Timeline kernel host · gesture dispatch: per-frame pointer move (pending press
 * upgrade + table-driven preview dispatch), unified finalize (pointerup / cancel / blur)
 * and Esc cancel. Each gesture's own start / preview / finalize lives in its module.
 */
// 逐帧手势分派表：穷尽性由 `moveDispatch.test.ts` 守住（漏分支曾是
// 「吸附偏移手柄拖一下就冻结」的根因，手写 if 链没有任何编译期保障）。
import { resolveMoveDispatch } from "../../interaction/moveDispatch";
import type { TimelineHostContext } from "../hostContext";
import type { KernelDragModifiers } from "../hostTypes";
import { beginCrossfadeGripGesture } from "./crossfade";
import { beginFadeGesture } from "./fade";
import { beginMoveGesture } from "./move";
import { beginSnapOffsetGesture } from "./snapOffset";
import { DRAG_THRESHOLD_PX, isWithinDragThreshold, pendingDragThresholdPx } from "./thresholds";
import { beginTrimGesture } from "./trim";

/** Gesture dispatch operations. */
export interface GesturePointerOps {
    replayGesturePreviewAtLastPointer(): void;
    dispatchMovePreview(event: PointerEvent): void;
    onGesturePointerMove(event: PointerEvent): void;
    onGesturePointerUp(event: PointerEvent, cancelled?: boolean): void;
    finalizeActiveGesture(
        event: {
            readonly clientX: number;
            readonly clientY: number;
            readonly ctrlKey: boolean;
            readonly shiftKey: boolean;
            readonly altKey: boolean;
            readonly metaKey: boolean;
        },
        cancelled?: boolean,
        pointerId?: number | null,
        synthetic?: boolean,
    ): void;
    onGesturePointerCancel(event: PointerEvent): void;
    cancelActiveGesture(mods: KernelDragModifiers): boolean;
}

/**
 * Create the gesture dispatch operations bound to one host instance.
 *
 * @param h Host context.
 * @returns The bound operations.
 */
export function createGesturePointerOps(h: TimelineHostContext): GesturePointerOps {
    const { container, interactions, state } = h;

    /**
     * 用最近一次指针事件重放一次手势预览。
     *
     * 【为什么需要】各预览器都是从「视口 + 指针相对视口的偏移」算出落点的。
     * 视口改变（自动滚屏、滚轮滚动/缩放、键盘滚动、跨面板同步）而指针没动时，
     * 不复算就会让被拖对象停在旧内容坐标上 —— 表现为「视口动了、对象没跟上」的脱节。
     * 复用最近一次指针事件即得到"指针在屏幕上没动、但视口变了"的正确语义。
     */
    function replayGesturePreviewAtLastPointer(): void {
        const event = state.dragAutoScrollEvent;
        if (event === null) return;
        dispatchMovePreview(event);
    }

    /**
     * 按当前手势种类派发一次逐帧预览（穷尽性表驱动，见 `resolveMoveDispatch`）。
     *
     * @param event 指针事件（或自动滚屏时重放的最近事件）。
     */
    function dispatchMovePreview(event: PointerEvent): void {
        switch (resolveMoveDispatch(state.gesture.kind)) {
            case "seek":
                // 拖拽中间帧：阶段交给面板裁决（播放中不写播放头）。
                interactions?.onSeek?.(h.secAt(event.clientX), "move");
                return;
            case "box-select":
                h.applyBoxSelect(event);
                return;
            case "drag":
                h.applyDragPreview(event);
                return;
            case "trim":
                h.applyTrimPreview(event);
                return;
            case "fade":
                h.applyFadePreview(event);
                return;
            case "gain":
                h.applyGainPreview(event);
                return;
            case "crossfade-grip":
                h.applyCrossfadeGripPreview(event);
                return;
            case "snap-offset":
                h.applySnapOffsetPreview(event);
                return;
            default:
                return;
        }
    }

    /** 左键手势的移动处理（中键平移由 onPanPointerMove 单独负责）。 */
    function onGesturePointerMove(event: PointerEvent): void {
        const seek = state.gesture;
        if (seek.kind === "seek" && !seek.dragging) {
            const dx = event.clientX - seek.startClientX;
            const dy = event.clientY - seek.startClientY;
            seek.dragging = !isWithinDragThreshold(dx, dy, DRAG_THRESHOLD_PX);
        }
        // 记录指针位置并确保边缘自动滚屏循环在跑（仅横向位置类手势，见
        // `shouldAutoScrollForGesture`）。必须在分派**之前**调用：循环用的是
        // 最近一次指针事件，晚记录会让本帧按旧位置判定边缘。
        h.noteDragAutoScrollPointer(event);
        // 手势光标（与旧实现取值一致）：拖拽 grab→grabbing、trim/fade 用 resize、
        // 框选用 crosshair。
        if (state.gesture.kind === "clip-drag") {
            container.style.cursor = "grabbing";
        } else if (state.gesture.kind === "clip-trim") {
            container.style.cursor = "ew-resize";
        } else if (state.gesture.kind === "clip-fade") {
            container.style.cursor = state.gesture.side === "in" ? "nwse-resize" : "nesw-resize";
        } else if (state.gesture.kind === "crossfade-grip") {
            // 抓手是水平移动双方边缘，光标与旧实现的 crossfade_edges 一致。
            container.style.cursor = "ew-resize";
        } else if (state.gesture.kind === "box-select") {
            container.style.cursor = "crosshair";
        }
        // seek / 框选的分派**只保留在末尾的穷尽性表里**（`resolveMoveDispatch`）：
        // 这里再判一次会让同一帧重复派发。
        if (state.gesture.kind === "pending-select") {
            // 消费型 header 控件（静音 / 锁链 / 共振峰）：按下已吃掉事件，**永不升级**
            // 为拖拽（旧实现的按钮在 pointerdown 里 stopPropagation）。松开时再判定
            // 指针是否仍在同一控件上。
            if (state.gesture.headerControl !== null) return;
            const dx = event.clientX - state.gesture.startClientX;
            const dy = event.clientY - state.gesture.startClientY;
            const thresholdPx = pendingDragThresholdPx(state.gesture.fromOverlapRegion);
            if (isWithinDragThreshold(dx, dy, thresholdPx)) return;
            if (
                state.gesture.overlapClickClipId !== undefined &&
                state.gesture.overlapClickClipId !== state.gesture.clipId
            ) {
                h.primeSelectionOnPress(
                    state.gesture.clipId,
                    state.gesture.region,
                    state.gesture.selectionMods,
                    state.gesture.startClientX,
                    state.gesture.fromOverlapRegion === true,
                );
            }
            // 发生拖拽 → 双击待定记录失效：否则"拖拽后落点回位"（第二次按下
            // 恰好落在首次按下附近）会被误判成双击（旧实现同样在拖拽分支清空）。
            state.lastClipPress = null;
            // 交叉点抓手最先判：它在重叠区里优先级最高（旧实现给抓手显式
            // zIndex 400，注释写明「应高于所有淡入淡出/边缘控件」）。
            if (state.gesture.region === "crossfade-grip") {
                const grip = beginCrossfadeGripGesture(state.gesture);
                if (grip === null) {
                    // 理论上不会发生（region 由重叠解析连同 partner 一起给出）；
                    // 真出现就放弃这次手势，而不是拿单个 clip 去移动双方边缘。
                    state.gesture = { kind: "none" };
                    return;
                }
                state.gesture = grip;
                h.applyCrossfadeGripPreview(event);
                return;
            }
            // SnapOffset 手柄：优先级仅次于交叉点抓手（旧实现 z-400 抓手 >
            // z-70 手柄 > z-65 淡变角 > z-60 边缘）。
            if (state.gesture.region === "snap-offset-handle") {
                state.gesture = beginSnapOffsetGesture(state.gesture);
                h.applySnapOffsetPreview(event);
                return;
            }
            // 超过阈值：按按下时的命中分区升级——淡变角 → fade、边缘 → trim、
            // 其余 → 拖拽移动。淡变角与边缘在水平方向重叠，命中层已按竖直方向
            // 切分（见 hitTest 的 ClipHitRegion 注释），这里只需按 region 分派。
            if (
                state.gesture.region === "fade-in-corner" ||
                state.gesture.region === "fade-out-corner"
            ) {
                state.gesture = beginFadeGesture(state.gesture);
                h.applyFadePreview(event);
                return;
            }
            const isEdge =
                state.gesture.region === "left-edge" || state.gesture.region === "right-edge";
            if (isEdge) {
                state.gesture = beginTrimGesture(state.gesture);
                h.applyTrimPreview(event);
                return;
            }
            state.gesture = beginMoveGesture(state.gesture);
            h.applyDragPreview(event);
            return;
        }
        // 已升级手势的逐帧分派走**穷尽性表**（`resolveMoveDispatch`）。
        //
        // 【为什么不再手写 if 链】旧实现是一串 `if (gesture.kind === …)`，没有任何
        // 穷尽性保障：`snap-offset-drag` 就是漏掉的那一种（9 种里唯一缺失），
        // 于是吸附偏移 ◣ 手柄的预览只在跨越 4px 阈值时发生一次、随即冻结
        // —— 用户报告为「对齐标记无法正确的被移动」。抽表后由
        // `moveDispatch.test.ts` 对全集做表驱动断言，漏登记会直接测试失败。
        dispatchMovePreview(event);
    }

    /**
     * 左键手势收尾。
     *
     * @param event 指针事件。
     * @param cancelled true = 取消（pointercancel / 卸载）：拖拽应回滚而不提交。
     */
    function onGesturePointerUp(event: PointerEvent, cancelled = false): void {
        finalizeActiveGesture(event, cancelled, event.pointerId);
    }

    /**
     * 左键手势的**统一收尾**（pointerup / pointercancel / 窗口失焦共用）。
     *
     * 【为什么失焦必须走这里而不是取消路径】见 `onWindowBlur` 的说明：旧实现
     * `gestureFocusGuard` 的收尾与 pointerup **完全相同**（提交当前值），取消会把
     * 用户已完成的拖动回滚掉。pointerup 与 pointercancel 传入真实事件与各自的
     * `cancelled`；失焦没有事件，传全 false 修饰键、零坐标，并置 `synthetic`
     * （坐标是合成的，seek 类提交必须跳过）。
     *
     * 每种手势的提交 / 回滚在各自模块里（`gestures/*.ts` 的 `finalize*Gesture`）；
     * 手势种类互斥，这里按种类逐一交给对应模块，再做统一的收尾。
     *
     * @param event 抬起 / 取消的真实指针事件；失焦时为形状兼容的最小对象。
     * @param cancelled true = 回滚乐观值（pointercancel / Esc），false = 提交。
     * @param synthetic true = 无真实指针事件（失焦 / 页面隐藏），坐标不可信。
     */
    function finalizeActiveGesture(
        event: {
            readonly clientX: number;
            readonly clientY: number;
            readonly ctrlKey: boolean;
            readonly shiftKey: boolean;
            readonly altKey: boolean;
            readonly metaKey: boolean;
        },
        cancelled = false,
        /** 真实指针事件才有：失焦收尾没有，释放 pointer capture 时跳过。 */
        pointerId: number | null = null,
        /**
         * true = 失焦 / 页面隐藏等**无真实指针事件**的收尾（`event` 的坐标是合成
         * 的 0，见 `onWindowBlur`）。此类收尾只能保留拖拽 / 修剪 / 淡变等"按下时
         * 已定死语义、收尾不读坐标"的提交；**seek 类提交必须跳过** —— `secAt(0)`
         * 会把播放头错误地拖到视口起点（或任意已滚动时间）。
         */
        synthetic = false,
    ): void {
        if (state.gesture.kind === "clip-drag") h.finalizeMoveGesture(event, cancelled);
        if (state.gesture.kind === "clip-trim") h.finalizeTrimGesture(cancelled);
        if (state.gesture.kind === "clip-fade") h.finalizeFadeGesture(cancelled);
        if (state.gesture.kind === "gain-drag") h.finalizeGainGesture(cancelled);
        if (state.gesture.kind === "crossfade-grip") h.finalizeCrossfadeGripGesture(cancelled);
        if (state.gesture.kind === "snap-offset-drag") h.finalizeSnapOffsetGesture(cancelled);
        if (state.gesture.kind === "box-select") {
            h.finalizeBoxSelectGesture(event, cancelled, synthetic);
        }
        if (state.gesture.kind === "seek") {
            // 空白区 seek 手势收尾：补发一次**提交式**落点。旧实现
            // `startDeferredPlayheadSeek` 的 `finish()` 正是在松手时发这一次
            // `seekPlayhead`（拖动中间帧只预览、不写后端）。
            //
            // 播放中这是**唯一**会写播放头的一拍（按下与拖拽都被面板按阶段挡掉），
            // 提交后引擎 seek 到该处且传输层保持播放 —— 即"延续播放状态"。
            // 失焦 / 页面隐藏也走本函数（`onWindowBlur`），但那时没有真实指针事件：
            // 坐标是合成的 0（`synthetic`），跳过提交，否则 `secAt(0)` 会把播放头
            // 拖到视口起点。只有真实 pointerup 才按松手位置提交。
            if (!cancelled && !synthetic) {
                interactions?.onSeek?.(h.secAt(event.clientX), "release");
            }
        }
        if (h.finalizePendingSelectGesture(event, cancelled, pointerId, synthetic)) return;
        if (state.gesture.kind !== "none") {
            try {
                if (pointerId !== null) container.releasePointerCapture(pointerId);
            } catch {
                // 已释放 / 未捕获：忽略。
            }
            state.gesture = { kind: "none" };
            // 手势结束立即停掉边缘自动滚屏：不停会让视口在松手后继续滑动，
            // 且循环每帧都会读到已失效的手势状态。
            h.stopDragAutoScroll();
            // 交回悬停逻辑（下一次 pointermove 会按命中分区重设）。
            container.style.cursor = "";
        }
    }

    /**
     * 指针取消（系统抢占 / 触摸中断 / 浏览器手势接管）：按取消处理。
     *
     * 与 `pointerup` 分开注册的原因：取消路径必须让调用方**回滚**乐观位置，
     * 而正常抬起要提交——两者语义相反，共用一个入口会漏掉取消分支。
     */
    function onGesturePointerCancel(event: PointerEvent): void {
        onGesturePointerUp(event, true);
    }

    /**
     * 取消当前进行中的左键手势（Esc / 窗口失焦 / 页面隐藏共用一条路径）。
     *
     * 【为什么失焦也要走这里】旧实现的每个 DOM 手势都注册 `registerDragAbort`
     * （window blur / visibilitychange）→ 手势**中止**而不是挂起。内核原先只监听
     * pointerup / pointercancel：Alt+Tab 切走后在其他窗口松手，pointerup 不会回到
     * 本窗口，手势会**永久停在拖拽态**——乐观值不回滚、交互锁与后端 undo group
     * 也不释放，后续所有远程快照都被交互锁挡掉。这里与 Esc 共用同一套取消语义，
     * 避免两处各写一份而产生分叉。
     *
     * @param mods 修饰键快照（失焦时没有事件可读，传全 false）。
     * @returns 是否确实取消了某个手势（供调用方决定是否 `preventDefault`）。
     */
    function cancelActiveGesture(mods: KernelDragModifiers): boolean {
        if (state.gesture.kind === "clip-drag") {
            h.cancelMoveGesture(mods);
            state.gesture = { kind: "none" };
            return true;
        }
        if (state.gesture.kind === "clip-trim") {
            h.finalizeTrimGesture(true);
            state.gesture = { kind: "none" };
            return true;
        }
        if (state.gesture.kind === "clip-fade") {
            h.finalizeFadeGesture(true);
            state.gesture = { kind: "none" };
            return true;
        }
        if (state.gesture.kind === "gain-drag") {
            // 音量旋钮拖拽中取消：回滚到按下时的增益（未起手时无副作用）。
            h.finalizeGainGesture(true);
            state.gesture = { kind: "none" };
            return true;
        }
        if (state.gesture.kind === "crossfade-grip") {
            // 交叉点抓手拖拽中取消：回滚双方边缘（length / start 三处乐观值）。
            h.finalizeCrossfadeGripGesture(true);
            state.gesture = { kind: "none" };
            return true;
        }
        if (state.gesture.kind === "snap-offset-drag") {
            // `changed` 仍按「是否发生过真实位移」给出——未起手的单击无副作用，但
            // 调用方仍需释放交互锁（它按 `wasActive` 自行判定）。
            h.finalizeSnapOffsetGesture(true);
            state.gesture = { kind: "none" };
            return true;
        }
        if (state.gesture.kind === "box-select") {
            h.cancelBoxSelectGesture();
            state.gesture = { kind: "none" };
            return true;
        }
        return false;
    }

    return {
        replayGesturePreviewAtLastPointer,
        dispatchMovePreview,
        onGesturePointerMove,
        onGesturePointerUp,
        finalizeActiveGesture,
        onGesturePointerCancel,
        cancelActiveGesture,
    };
}
