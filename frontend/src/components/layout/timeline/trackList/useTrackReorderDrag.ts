/**
 * Track header drag: reorder within siblings or nest under another track (copy-drag
 * clones instead). Owns the drag ref and the drop-indicator UI state.
 */

import type React from "react";
import { useState, useRef } from "react";
import { registerDragAbort } from "../../../../utils/gestureFocusGuard";
import { canGroupPluginTracks, isPluginMode } from "../../../../services/hostCapabilities";
import type { TrackInfo } from "../../../../features/session/sessionTypes";
import { isModifierActive } from "../../../../features/keybindings/keybindingsSlice";
import type { Keybinding } from "../../../../features/keybindings/types";
import { shouldSuppressHoverSideEffects } from "../../../../utils/penInput";
import {
    computeDropSpec as computeDropSpecPure,
    siblingsOf,
    trackAtClientY as trackAtClientYPure,
    type TrackDropSpec,
    type TrackListGeometry,
} from "./trackListModel";

type TrackMovePayload = {
    trackId: string;
    targetIndex: number;
    parentTrackId: string | null;
};

export interface TrackReorderDragArgs {
    listRef: React.MutableRefObject<HTMLDivElement | null>;
    tracks: TrackInfo[];
    parentById: ReadonlyMap<string, string | null>;
    rowHeight: number;
    copyDragKb?: Keybinding;
    onMoveTrack: (payload: TrackMovePayload) => void;
    onDuplicateTrackTo?: (payload: TrackMovePayload) => void;
}

export function useTrackReorderDrag({
    listRef,
    tracks,
    parentById,
    rowHeight,
    copyDragKb,
    onMoveTrack,
    onDuplicateTrackTo,
}: TrackReorderDragArgs) {
    const dragRef = useRef<{
        pointerId: number;
        trackId: string;
        startClientX: number;
        startClientY: number;
        hasMoved: boolean;
        originalParentId: string | null;
        originalIndexSelf: number;
    } | null>(null);
    const [dragUi, setDragUi] = useState<{
        draggingTrackId: string;
        overTrackId: string | null;
        mode: "reorder" | "nest";
        indicatorY: number | null;
    } | null>(null);

    function readListGeometry(): TrackListGeometry | null {
        const el = listRef.current;
        if (!el) return null;
        const bounds = el.getBoundingClientRect();
        return { top: bounds.top, left: bounds.left, scrollTop: el.scrollTop };
    }

    function trackAtClientY(clientY: number) {
        return trackAtClientYPure(tracks, rowHeight, readListGeometry(), clientY);
    }

    function computeDropSpec(
        draggingTrackId: string,
        clientX: number,
        clientY: number,
        copyMode = false,
    ): TrackDropSpec {
        return computeDropSpecPure({
            tracks,
            parentById,
            rowHeight,
            list: readListGeometry(),
            draggingTrackId,
            clientX,
            clientY,
            copyMode,
        });
    }

    function startTrackReorderDrag(e: React.PointerEvent<HTMLDivElement>, track: TrackInfo) {
        if (isPluginMode() && !canGroupPluginTracks()) return;
        // 数位笔 / 触摸不触发轨道拖动排序 / 嵌套：
        // 行高窄 + 3px 阈值，画线式滑动即重排轨道。
        if (shouldSuppressHoverSideEffects(e.nativeEvent)) {
            return;
        }
        if (e.button !== 0) return;

        // If the pointer down starts on an interactive control, do not start a drag.
        const target = e.target as HTMLElement | null;
        if (target?.closest?.("button,[role='slider'],input,textarea,select,a")) {
            return;
        }

        const overSiblings = siblingsOf(tracks, track.parentId ?? null);
        const originalIndexSelf = Math.max(0, overSiblings.indexOf(track.id));

        dragRef.current = {
            pointerId: e.pointerId,
            trackId: track.id,
            startClientX: e.clientX,
            startClientY: e.clientY,
            hasMoved: false,
            originalParentId: track.parentId ?? null,
            originalIndexSelf,
        };

        const el = e.currentTarget as HTMLDivElement;
        el.setPointerCapture(e.pointerId);

        const prevSelect = document.body.style.userSelect;

        let lastClientX = e.clientX;
        let lastClientY = e.clientY;

        // 拖放指示重算 rAF 合帧：onMove 的 computeDropSpec
        // + trackAtClientY + 指示线求值是数百 Hz 的纯浪费，
        // 整行列表也随 setDragUi 逐事件重渲；合帧到每帧
        // 一次（与 useClipDrag 的 ticking 模式一致）。
        let dragUiRafId: number | null = null;
        let queuedMoveEvent: PointerEvent | null = null;
        function scheduleDragUi() {
            if (dragUiRafId != null) return;
            dragUiRafId = requestAnimationFrame(() => {
                dragUiRafId = null;
                const pending = queuedMoveEvent;
                queuedMoveEvent = null;
                if (pending != null) applyDragUi(pending);
            });
        }

        function onMove(ev: PointerEvent) {
            const drag = dragRef.current;
            if (!drag || drag.pointerId !== ev.pointerId) return;

            lastClientX = ev.clientX;
            lastClientY = ev.clientY;

            if (!drag.hasMoved) {
                const dx = ev.clientX - drag.startClientX;
                const dy = ev.clientY - drag.startClientY;
                if (dx * dx + dy * dy < 9) {
                    return;
                }
                drag.hasMoved = true;
                document.body.setAttribute("data-hs-track-drag", "1");
                document.body.style.userSelect = "none";
            }

            scheduleDragUi();
        }

        function applyDragUi(ev: PointerEvent) {
            const drag = dragRef.current;
            if (!drag || drag.pointerId !== ev.pointerId) return;
            // 复制拖动修饰键按住时：预览与放置都按
            // “源轨道不剔除”的复制索引计算。
            const copyMode = Boolean(
                !isPluginMode() &&
                copyDragKb &&
                isModifierActive(copyDragKb, ev) &&
                onDuplicateTrackTo,
            );
            const spec = computeDropSpec(drag.trackId, ev.clientX, ev.clientY, copyMode);
            const overInfo = trackAtClientY(ev.clientY);
            const over = overInfo.track;

            let indicatorY: number | null = null;
            if (spec.mode === "reorder") {
                const listBounds = listRef.current?.getBoundingClientRect();
                // 鼠标在列表上方时，指示线固定在顶部。
                if (listBounds && ev.clientY < listBounds.top) {
                    indicatorY = 0;
                } else {
                    const idx = overInfo.index;
                    const edgeZone = rowHeight * 0.35;
                    if (!Number.isFinite(idx)) {
                        indicatorY = null;
                    } else if (!over) {
                        indicatorY = tracks.length * rowHeight;
                    } else {
                        const insertAfter = overInfo.yInRow > rowHeight - edgeZone;
                        const insertBefore = overInfo.yInRow < edgeZone;
                        if (insertAfter) {
                            indicatorY = idx * rowHeight + rowHeight;
                        } else if (insertBefore) {
                            indicatorY = idx * rowHeight;
                        } else {
                            // 中间区域不显示指示线
                            indicatorY = null;
                        }
                    }
                }
            }

            setDragUi({
                draggingTrackId: drag.trackId,
                overTrackId: over?.id ?? null,
                mode: spec.mode,
                indicatorY,
            });
        }

        function finish(ev?: PointerEvent) {
            // 无条件收尾：组件卸载时 unmount effect 会把
            // dragRef 置空，若仍以"drag 存在"为收尾前提，
            // window 监听与 body 光标将永久残留。因此先做
            // 与 drag 无关的清理（幂等），drag 提交逻辑再按需早退。
            const drag = dragRef.current;
            dragRef.current = null;
            unregisterAbort(); // 收尾第一步注销失焦守卫
            window.removeEventListener("pointermove", onMove);
            window.removeEventListener("pointerup", end);
            window.removeEventListener("pointercancel", end);
            if (dragUiRafId != null) {
                cancelAnimationFrame(dragUiRafId);
                dragUiRafId = null;
            }
            queuedMoveEvent = null;

            document.body.removeAttribute("data-hs-track-drag");
            document.body.style.userSelect = prevSelect;

            if (!drag) {
                return;
            }

            const moved = drag.hasMoved;
            setDragUi(null);

            if (!moved) {
                return;
            }

            // 与预览一致：按复制/移动语义计算放置位置。
            //
            // 【修饰键取**松手时**的状态】预览（`applyDragUi`）
            // 逐帧读 pointermove 的修饰键；提交若只看 pointerdown
            // 的按键，就会"预览显示复制、松手却移动"（或反之）。
            // 失焦收尾没有可信的实时按键，此时才回落到按下时的状态。
            const copyActive = Boolean(
                !isPluginMode() && copyDragKb && isModifierActive(copyDragKb, ev ?? e),
            );
            const spec = computeDropSpec(
                drag.trackId,
                lastClientX,
                lastClientY,
                copyActive && onDuplicateTrackTo != null,
            );

            // “复制拖动”修饰键按住时：在放置位置克隆轨道
            // （克隆子树移动到拖放位置），源轨道保持原位。
            if (copyActive && onDuplicateTrackTo) {
                onDuplicateTrackTo({
                    trackId: drag.trackId,
                    targetIndex: spec.targetIndex,
                    parentTrackId: spec.parentTrackId,
                });
                return;
            }

            if (
                spec.parentTrackId === drag.originalParentId &&
                spec.targetIndex === drag.originalIndexSelf
            ) {
                return;
            }

            onMoveTrack({
                trackId: drag.trackId,
                targetIndex: spec.targetIndex,
                parentTrackId: spec.parentTrackId,
            });
        }

        function end(ev: PointerEvent) {
            const drag = dragRef.current;
            if (!drag) {
                // 组件已卸载：dragRef 被 unmount effect 清空，
                // 但 window 监听仍在，这里兜底收尾摘除监听。
                finish();
                return;
            }
            // 用**本轮事件**的 pointerId 判定：用按下事件的
            // `e.pointerId` 会放行第二根手指的 pointerup，让一次
            // 无关抬指提前结束拖动（坐标还取自那根手指）。
            if (drag.pointerId !== ev.pointerId) return;
            lastClientX = ev.clientX;
            lastClientY = ev.clientY;
            finish(ev);
        }

        // 失焦取消：切屏期间 pointerup/pointercancel 不送达
        // 本窗口，blur 时走与 end 相同的收尾（含光标复位）。
        const unregisterAbort = registerDragAbort(finish);

        window.addEventListener("pointermove", onMove);
        window.addEventListener("pointerup", end);
        window.addEventListener("pointercancel", end);
    }

    return { dragRef, dragUi, setDragUi, startTrackReorderDrag };
}
