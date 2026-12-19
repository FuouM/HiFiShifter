/**
 * Timeline kernel host · right-button box selection gesture: start on press, preview
 * (DOM rectangle + clip set) after the threshold, finalize (commit, param-selection
 * mode, deferred context menu) and cancel.
 */
import type { TimelineViewportState } from "../../../../renderKernel/scrollKernel";
import { armRightDragContextMenuGuard } from "../../../../../../utils/rightDragContextMenuGuard";
import {
    clipIntersectsBox,
    resolveBoxBounds,
    type BoxBounds,
} from "../../interaction/boxSelection";
import { resolveClipParamSelectionMode } from "../../interaction/clipParamSelectionMode";
import {
    rowBandIntersects,
    timeBandIntersects,
} from "../../../../../../features/selection/marqueeHit";
import {
    MARQUEE_MODE_ORDER,
    marqueeModeGlyph,
    type MarqueeMode,
} from "../../../../../../features/selection/marqueeMode";
import { installConstraintCycler } from "../../../../../../features/selection/constraintCycler";
import type { TimelineHostContext } from "../hostContext";
import type { BoxSelectGesture, GestureEndEvent } from "./gestureTypes";
import { BOX_SELECT_THRESHOLD_PX, isWithinDragThreshold } from "./thresholds";

/**
 * Start a (not yet active) box selection at the right-button press.
 *
 * @param press Press geometry and the modifier decisions frozen at press time.
 * @returns The box-select gesture.
 */
export function beginBoxSelectGesture(press: {
    readonly startClientX: number;
    readonly startClientY: number;
    readonly startPointerSec: number;
    readonly startContentY: number;
    readonly additive: boolean;
    readonly toParamSelection: boolean;
}): BoxSelectGesture {
    return {
        kind: "box-select",
        startClientX: press.startClientX,
        startClientY: press.startClientY,
        startPointerSec: press.startPointerSec,
        startContentY: press.startContentY,
        additive: press.additive,
        active: false,
        lastClipIds: [],
        mode: "normal",
        toParamSelection: press.toParamSelection,
    };
}

/**
 * Whether two clip id lists are identical (same ids in the same order).
 *
 * @param next Newly collected ids.
 * @param previous Previously reported ids.
 * @returns true when nothing changed.
 */
export function sameClipIdList(next: readonly string[], previous: readonly string[]): boolean {
    if (next.length !== previous.length) return false;
    for (let index = 0; index < next.length; index += 1) {
        if (next[index] !== previous[index]) return false;
    }
    return true;
}

/** Box selection gesture operations. */
export interface BoxSelectGestureOps {
    collectClipsInMarquee(box: BoxBounds, view: TimelineViewportState, mode: MarqueeMode): string[];
    applyBoxSelect(event: MouseEvent): void;
    finalizeBoxSelectGesture(event: GestureEndEvent, cancelled: boolean, synthetic: boolean): void;
    cancelBoxSelectGesture(): void;
}

/**
 * Create the box selection gesture operations bound to one host instance.
 *
 * @param h Host context.
 * @returns The bound operations.
 */
export function createBoxSelectGestureOps(h: TimelineHostContext): BoxSelectGestureOps {
    const { boxSelectEl, boxSelectBadge, container, data, interactions, scroll, state } = h;

    /**
     * 收集落在框内的 clip id（内容坐标矩形相交）。
     *
     * 特殊说明：遍历**全部** clip 而不是几何窗口内的子集——窗口外的 clip 同样
     * 可能落在框内（框可以拖出可视区）。
     *
     * @param box 规范化后的内容坐标矩形。
     * @param view 当前视口。
     * @param mode 框选模式（normal = 矩形；horizontal = 时间带；vertical = 行带）。
     * @returns 命中的 clip id 列表。
     */
    function collectClipsInMarquee(
        box: BoxBounds,
        view: TimelineViewportState,
        mode: MarqueeMode,
    ): string[] {
        h.ensureHitIndex();
        const trackIndexById = new Map<string, number>();
        for (let index = 0; index < state.hitTracks.length; index += 1) {
            trackIndexById.set(state.hitTracks[index].id, index);
        }
        const pxPerSec = Math.max(1e-9, view.pxPerSec);
        const bandStartSec = box.left / pxPerSec;
        const bandEndSec = box.right / pxPerSec;
        const result: string[] = [];
        for (const clip of data().clips) {
            const trackIndex = trackIndexById.get(clip.trackId);
            if (trackIndex === undefined) continue;
            const rowTop = trackIndex * view.rowHeight;
            if (mode === "horizontal") {
                if (
                    timeBandIntersects(
                        clip.startSec,
                        clip.startSec + Math.max(0, clip.lengthSec),
                        bandStartSec,
                        bandEndSec,
                    )
                ) {
                    result.push(clip.id);
                }
                continue;
            }
            if (mode === "vertical") {
                if (rowBandIntersects(rowTop, view.rowHeight, box.top, box.bottom)) {
                    result.push(clip.id);
                }
                continue;
            }
            if (
                clipIntersectsBox({
                    box,
                    clipStartSec: clip.startSec,
                    clipLengthSec: clip.lengthSec,
                    trackIndex,
                    pxPerSec: view.pxPerSec,
                    rowHeight: view.rowHeight,
                })
            ) {
                result.push(clip.id);
            }
        }
        return result;
    }

    /**
     * 驱动框选（右键拖拽期间每帧调用）。
     *
     * 流程：阈值判定（未超过不显示框）→ 规范化矩形 → 更新 DOM 框（视口坐标）
     * → 收集命中集合 → 按集合去重后回调。
     *
     * @param event 指针事件。
     * @returns 无返回值。
     */
    function applyBoxSelect(event: MouseEvent): void {
        if (state.gesture.kind !== "box-select") return;
        const dx = event.clientX - state.gesture.startClientX;
        const dy = event.clientY - state.gesture.startClientY;
        if (!state.gesture.active) {
            if (isWithinDragThreshold(dx, dy, BOX_SELECT_THRESHOLD_PX)) return;
            state.gesture.active = true;
            state.gesture.mode = "normal";
            // 拖拽已成立：抑制随后的 contextmenu（否则松手会弹右键菜单）。
            // 参数选区模式同样抑制——松手语义是"写入参数选区"，不是弹菜单。
            state.suppressNextContextMenu = true;
            // 同一个语义也要交给**全局**守卫：下面的 `suppressNextContextMenu`
            // 只挂在轨道区容器上，若松手发生在兄弟表面（标尺 / 轨道头），
            // 容器收不到那次 contextmenu，那时由全局守卫兜底。
            armRightDragContextMenuGuard();
            state.marqueeModeDispose = installConstraintCycler<MarqueeMode>({
                modes: MARQUEE_MODE_ORDER,
                cycleKeybinding: data().keybindings.cycleMarqueeMode,
                fineAdjust: null,
                getMode: () =>
                    state.gesture.kind === "box-select" ? state.gesture.mode : "normal",
                setMode: (mode) => {
                    if (state.gesture.kind === "box-select") state.gesture.mode = mode;
                },
                onChanged: (pointer) => {
                    if (state.gesture.kind !== "box-select") return;
                    // 始终按**当前**指针位置重算：快捷键切换时没有新的指针事件，
                    // 用最近一次记录的指针；左键切换时则是触发切换的那一次事件。
                    // 用安装时捕获的 `event` 会把框留在越过阈值那一刻的位置。
                    const latest = pointer ?? state.dragAutoScrollEvent ?? event;
                    applyBoxSelect(latest);
                },
            });
        }
        const rect = container.getBoundingClientRect();
        const view = scroll.get();
        const box = resolveBoxBounds(
            state.gesture.startPointerSec * Math.max(1e-9, view.pxPerSec),
            state.gesture.startContentY,
            view.scrollLeft + (event.clientX - rect.left),
            view.scrollTop + (event.clientY - rect.top),
        );
        const mode = state.gesture.mode;
        boxSelectEl.style.display = "block";
        boxSelectEl.dataset.mode = mode;
        boxSelectBadge.textContent = marqueeModeGlyph(mode);
        boxSelectEl.style.left = `${mode === "vertical" ? 0 : box.left - view.scrollLeft}px`;
        boxSelectEl.style.top = `${mode === "horizontal" ? 0 : box.top - view.scrollTop}px`;
        boxSelectEl.style.width = `${mode === "vertical" ? container.clientWidth : Math.max(0, box.right - box.left)}px`;
        boxSelectEl.style.height = `${mode === "horizontal" ? container.clientHeight : Math.max(0, box.bottom - box.top)}px`;

        const ids = collectClipsInMarquee(box, view, mode);
        if (sameClipIdList(ids, state.gesture.lastClipIds)) return;
        state.gesture.lastClipIds = ids;
        // 框选预览一律照常派发 —— 包括按住 `modifier.clipRangeToParamSelection`
        // 的右键框选：它除了把框内 clip 的范围并入参数选区，**同时也**把框内
        // clip 纳入 clip 多选（与未按住该修饰键的普通框选完全一致，见 finalize
        // 处的说明）。两条效果互相独立、同时成立。
        interactions?.onBoxSelectPreview?.({ clipIds: ids, additive: state.gesture.additive });
    }

    /**
     * Finish the box selection on right-button release (or a blur / cancel finalize).
     *
     * @param event Release event (synthetic zero coordinates on blur).
     * @param cancelled true = roll the selection back.
     * @param synthetic true = no real pointer event; coordinates must not be read.
     */
    function finalizeBoxSelectGesture(
        event: GestureEndEvent,
        cancelled: boolean,
        synthetic: boolean,
    ): void {
        if (state.gesture.kind !== "box-select") return;
        state.marqueeModeDispose?.();
        state.marqueeModeDispose = null;
        const boxActive = state.gesture.active;
        if (state.gesture.toParamSelection) {
            // ── `modifier.clipRangeToParamSelection`（默认 Alt）模式 ──
            // 拖动松手 = 被框选的 clip 范围**并入**参数编辑器选区，**同时**
            // 把这些 clip 纳入 clip 多选 —— 与未按住该修饰键的普通框选在
            // clip 选择上的表现完全一致（用户要求：按住修饰键只是**额外**
            // 并入参数选区，不改变 clip 选择的行为）。
            // 未拖动（右键单击）= 单块手势：并入 / 挖掉该块范围（取代旧的双击，
            // 见 `onClipParamSelectionGesture` 与 `clipParamSelectionMode` 的说明）；
            // 单击是"点击语义"，不改变 clip 选择，因此只在拖动时提交。
            if (boxActive) {
                interactions?.onBoxSelectToParamSelection?.({
                    clipIds: state.gesture.lastClipIds,
                    cancelled,
                });
                // clip 选择的收尾必须与普通框选走同一入口：它负责释放
                // `kernelBoxSelectOriginRef` 基线（预览写入时的快照），并在
                // 取消时回滚、框内为空且非叠加时清空。漏掉它会让基线泄漏到
                // 下一次框选。
                interactions?.onBoxSelectCommit?.({
                    clipIds: state.gesture.lastClipIds,
                    additive: state.gesture.additive,
                    cancelled,
                });
            }
            boxSelectEl.style.display = "none";
            // 未拖动的单击在本平台上没有 pendingContextMenu（contextmenu 在
            // 松手后才触发）；若有（按下即触发的平台），同样丢弃——它的语义
            // 已被单块手势取代。
            state.pendingContextMenu = null;
            if (boxActive) {
                state.suppressNextContextMenu = true;
            } else if (!cancelled && !synthetic) {
                // 未拖动的右键单击：吞掉菜单（本平台上 contextmenu 在松手**之后**
                // 触发，此时 pendingContextMenu 还未设置——见 onContextMenu 的
                // 事件顺序），改为单块并入 / 挖掉。命中按**松开时**的指针位置
                // 解析（修饰键单块手势是点击语义；正常交互下指针未移动，与按下
                // 时的命中一致）。`suppressNextContextMenu` 同样在这里置位：
                // 稍后到达的 contextmenu（松手后派发）会被 onContextMenu 吞掉。
                state.suppressNextContextMenu = true;
                const release = h.hitAt(event.clientX, event.clientY);
                if (release.kind === "clip") {
                    interactions?.onClipParamSelectionGesture?.(
                        release.clip.id,
                        resolveClipParamSelectionMode(
                            data().keybindings.clipRangeToParamSelection,
                            event,
                        ),
                    );
                }
            }
        } else {
            // 未超过阈值（右键单击）不提交：交给 contextmenu 弹菜单。
            if (boxActive) {
                interactions?.onBoxSelectCommit?.({
                    clipIds: state.gesture.lastClipIds,
                    additive: state.gesture.additive,
                    cancelled,
                });
            }
            boxSelectEl.style.display = "none";
            // 菜单延迟到松手判定（见 `onContextMenu` 的说明）：
            // - 框选成立 → 丢弃按下时被抑制的菜单，并吞掉紧随的那一次 contextmenu
            //   （兼容「松手后才触发 contextmenu」的平台）；
            // - 框选未成立（右键单击）→ 在按下位置补发菜单（旧实现同一语义）。
            const pending = state.pendingContextMenu;
            state.pendingContextMenu = null;
            if (boxActive) {
                state.suppressNextContextMenu = true;
            } else if (pending !== null && !cancelled) {
                state.suppressNextContextMenu = true;
                h.dispatchContextMenuAt(pending.clientX, pending.clientY);
            }
        }
    }

    /**
     * Abandon the box selection (Esc / blur cancel path).
     *
     * 框选取消：恢复拖动前的选择，且**不补发**被抑制的右键菜单——Esc /
     * 失焦的语义是「放弃这次交互」，再弹菜单与之相悖。待发菜单一并丢弃，
     * 并抑制紧随的 contextmenu（部分平台在松开右键时才触发），避免它在下
     * 一次右键时被误重放。
     */
    function cancelBoxSelectGesture(): void {
        if (state.gesture.kind !== "box-select") return;
        state.marqueeModeDispose?.();
        state.marqueeModeDispose = null;
        if (state.gesture.active) {
            // 未超过阈值（右键单击）时从未预览过，无需回滚。
            interactions?.onBoxSelectCommit?.({
                clipIds: state.gesture.lastClipIds,
                additive: state.gesture.additive,
                cancelled: true,
            });
        }
        boxSelectEl.style.display = "none";
        state.pendingContextMenu = null;
        state.suppressNextContextMenu = true;
    }

    return {
        collectClipsInMarquee,
        applyBoxSelect,
        finalizeBoxSelectGesture,
        cancelBoxSelectGesture,
    };
}
