/**
 * Pointer/wheel scrolling of the track header list: middle-button pan, wheel scroll,
 * modifier+wheel vertical zoom anchored at the pointer, and wheel gain on track knobs.
 */

import React, { useEffect, useLayoutEffect, useRef } from "react";
import { canEditTrackVolume } from "../../../../services/hostCapabilities";
import { registerDragAbort } from "../../../../utils/gestureFocusGuard";
import { isNoneBinding, isModifierActive } from "../../../../features/keybindings/keybindingsSlice";
import type { Keybinding } from "../../../../features/keybindings/types";
import { clampGainDb, dbOrFloor, dbToGain } from "../../../../utils/gainDb";
import {
    MAX_ROW_HEIGHT,
    MIN_ROW_HEIGHT,
    WHEEL_ZOOM_IN_FACTOR,
    WHEEL_ZOOM_OUT_FACTOR,
} from "../constants";
import {
    createWheelZoomAccumulator,
    resolveWheelZoomStep,
    type WheelZoomAccumulator,
} from "../kernel/input/wheelZoomIntent";
import { normalizeWheelDelta } from "../kernel/input/normalizeWheel";
import { WHEEL_LINE_HEIGHT_PX } from "../../../../utils/pinchGesture";
import type { GainAudition } from "../../../../features/session/gainAudition";
import {
    isEditableTarget,
    TRACK_GAIN_WHEEL_FINE_STEP_DB,
    TRACK_GAIN_WHEEL_STEP_DB,
} from "./trackListModel";

export interface TrackListScrollInputArgs {
    listRef: React.MutableRefObject<HTMLDivElement | null>;
    rowHeight: number;
    setRowHeight?: React.Dispatch<React.SetStateAction<number>>;
    verticalZoomKb?: Keybinding;
    paramFineAdjustKb: Keybinding;
    currentTrackVolumeById: Record<string, number>;
    onVolumeUiChange: (trackId: string, nextVolume: number) => void;
    onVolumeCommit: (
        trackId: string,
        nextVolume: number,
        previewGestureId?: string,
    ) => Promise<unknown> | void;
    audition?: GainAudition;
    scheduleVolumeCommit: (trackId: string, nextVolume: number) => void;
    onScrollTopChange?: (scrollTop: number) => void;
}

export function useTrackListScrollInput({
    listRef,
    rowHeight,
    setRowHeight,
    verticalZoomKb,
    paramFineAdjustKb,
    currentTrackVolumeById,
    onVolumeUiChange,
    onVolumeCommit,
    audition,
    scheduleVolumeCommit,
    onScrollTopChange,
}: TrackListScrollInputArgs) {
    const rowHeightRef = useRef(rowHeight);
    const pendingVerticalZoomRef = useRef<{
        nextRowHeight: number;
        nextScrollTop: number;
    } | null>(null);
    // 纵向缩放的「主轴 + 死区」累积器（组件生命周期内持续有效）。
    //
    // 【为什么不能用 `deltaY < 0 ? in : out`】该写法把 `deltaY = 0`（纯横向手势 /
    // 纵向噪声归零）判成缩小，且对 precision touchpad 的变号小幅增量逐事件翻转
    // 方向 —— 内核侧（timelineKernelHost 的 onWheel）已按 Windows 实测（行高
    // 88 → 80 → 88 → 80 往复）改为带死区的累积判定；轨道头这块画布左邻的同一条
    // Ctrl+滚轮缩放路径必须走同一判定，否则同一手势两半 UI 缩放手感不同。
    const wheelZoomAccumulatorRef = useRef<WheelZoomAccumulator | null>(null);
    if (wheelZoomAccumulatorRef.current === null) {
        wheelZoomAccumulatorRef.current = createWheelZoomAccumulator();
    }
    const panRef = useRef<{
        pointerId: number | null;
        startY: number;
        scrollTop: number;
    } | null>(null);

    useEffect(() => {
        rowHeightRef.current = rowHeight;
    }, [rowHeight]);

    useLayoutEffect(() => {
        const el = listRef.current;
        const pending = pendingVerticalZoomRef.current;
        if (!el || !pending) return;
        if (Math.abs(pending.nextRowHeight - rowHeight) > 1e-9) return;

        pendingVerticalZoomRef.current = null;
        const maxScrollTop = Math.max(0, el.scrollHeight - el.clientHeight);
        const nextScrollTop = Math.max(0, Math.min(maxScrollTop, pending.nextScrollTop));
        el.scrollTop = nextScrollTop;
        onScrollTopChange?.(nextScrollTop);
    }, [rowHeight, onScrollTopChange, listRef]);

    function startPanPointerLocal(e: React.PointerEvent) {
        // Intercept middle-button mouse to prevent browser native autoscroll
        if (e.pointerType === "mouse" && e.button === 1) {
            e.preventDefault();
            e.stopPropagation();
        }
        if (e.pointerType !== "mouse") return;
        if (e.button !== 1) return;
        if (isEditableTarget(e.target)) return;
        const el = listRef.current;
        if (!el) return;

        panRef.current = {
            pointerId: e.pointerId,
            startY: e.clientY,
            scrollTop: el.scrollTop,
        };

        const prevCursor = document.body.style.cursor;
        const prevSelect = document.body.style.userSelect;
        document.body.style.cursor = "grabbing";
        document.body.style.userSelect = "none";

        try {
            (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
        } catch {
            // Pointer capture can fail in some WebView/edge cases; panning still works.
        }

        function onMove(ev: PointerEvent) {
            const pan = panRef.current;
            const cur = listRef.current;
            if (!pan || !cur) return;
            if (pan.pointerId != null && ev.pointerId !== pan.pointerId) return;
            cur.scrollTop = pan.scrollTop - (ev.clientY - pan.startY);
            onScrollTopChange?.(cur.scrollTop);
        }

        function finish() {
            const pan = panRef.current;
            if (!pan) return;
            panRef.current = null;
            unregisterAbort(); // 收尾第一步注销失焦守卫（幂等防双触发）
            document.body.style.cursor = prevCursor;
            document.body.style.userSelect = prevSelect;
            window.removeEventListener("pointermove", onMove);
            window.removeEventListener("pointerup", end);
            window.removeEventListener("pointercancel", end);
        }

        function end(ev: PointerEvent) {
            const pan = panRef.current;
            if (!pan) return;
            if (pan.pointerId != null && ev.pointerId !== pan.pointerId) return;
            finish();
        }

        // 失焦取消：切屏期间 pointerup/pointercancel 不送达本窗口，blur 时
        // 走与 end 相同的收尾 —— 关键：复位 body 的 grabbing 光标与 userSelect。
        const unregisterAbort = registerDragAbort(finish);

        window.addEventListener("pointermove", onMove);
        window.addEventListener("pointerup", end);
        window.addEventListener("pointercancel", end);
    }

    useEffect(() => {
        const el = listRef.current;
        if (!el) return;

        const handler: EventListener = (evt) => {
            const e = evt as WheelEvent;
            const volumeKnobEl = (e.target as HTMLElement | null)?.closest(
                "[data-track-volume-knob]",
            ) as HTMLElement | null;
            if (volumeKnobEl && canEditTrackVolume()) {
                const trackId = volumeKnobEl.dataset.trackId;
                if (trackId) {
                    const currentVolume = currentTrackVolumeById[trackId];
                    if (Number.isFinite(currentVolume)) {
                        const rawDelta =
                            Math.abs(e.deltaY) >= Math.abs(e.deltaX) ? e.deltaY : e.deltaX;
                        if (Number.isFinite(rawDelta) && Math.abs(rawDelta) >= 0.01) {
                            const direction = rawDelta < 0 ? 1 : -1;
                            const notches = Math.max(1, Math.round(Math.abs(rawDelta) / 100));
                            const wheelStepDb = isModifierActive(paramFineAdjustKb, e)
                                ? TRACK_GAIN_WHEEL_FINE_STEP_DB
                                : TRACK_GAIN_WHEEL_STEP_DB;
                            const currentDb = dbOrFloor(currentVolume);
                            const nextDb = clampGainDb(
                                currentDb + direction * wheelStepDb * notches,
                            );
                            const nextVolume = dbToGain(nextDb);
                            onVolumeUiChange(trackId, nextVolume);
                            audition?.preview([{ kind: "track", trackId, volume: nextVolume }]);
                            scheduleVolumeCommit(trackId, nextVolume);
                            e.preventDefault();
                            e.stopPropagation();
                            return;
                        }
                    }
                }
            }

            const noModifierPressed = !e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey;
            const verticalZoomRequested = (() => {
                if (!verticalZoomKb) return false;
                if (isNoneBinding(verticalZoomKb)) return noModifierPressed;
                return isModifierActive(verticalZoomKb, e);
            })();

            if (verticalZoomRequested && setRowHeight) {
                e.preventDefault();
                const bounds = el.getBoundingClientRect();
                // 与内核同一判定：死区累积 + 主轴方向，方向为 0（噪声）不触发。
                // 增量先按 deltaMode 归一（Firefox 的 line/page 量纲不同），与
                // timelineKernelHost.onWheel 同一套换算。
                const wheelDeltaContext = {
                    lineHeightPx: WHEEL_LINE_HEIGHT_PX,
                    pageHeightPx: Math.max(1, bounds.height),
                };
                const zoomStep = resolveWheelZoomStep({
                    accumulator: wheelZoomAccumulatorRef.current!,
                    deltaX: normalizeWheelDelta(e.deltaX, e.deltaMode, wheelDeltaContext),
                    deltaY: normalizeWheelDelta(e.deltaY, e.deltaMode, wheelDeltaContext),
                });
                // resolveWheelZoomStep 是纯函数：返回**新的**累积状态。不写回 ref
                // 就等于把「死区累积」整个丢掉 —— 触摸板的小幅同向增量永远到不了
                // 死区，轨道头纵向缩放对此完全无响应（内核宿主已在写回，见
                // timelineKernelHost 的 wheelZoomAccumulator.pending 赋值）。
                wheelZoomAccumulatorRef.current = zoomStep.accumulator;
                if (zoomStep.direction === 0) return;
                const factor =
                    zoomStep.direction < 0 ? WHEEL_ZOOM_IN_FACTOR : WHEEL_ZOOM_OUT_FACTOR;
                const baseRowHeight =
                    pendingVerticalZoomRef.current?.nextRowHeight ?? rowHeightRef.current;
                const pointerY = Math.max(
                    0,
                    Math.min(Math.max(1, bounds.height), e.clientY - bounds.top),
                );
                const rowUnitAtPointer = (el.scrollTop + pointerY) / Math.max(1e-9, baseRowHeight);
                const nextRowHeight = Math.round(
                    Math.max(MIN_ROW_HEIGHT, Math.min(MAX_ROW_HEIGHT, baseRowHeight * factor)),
                );
                if (Math.abs(nextRowHeight - baseRowHeight) < 1e-9) {
                    return;
                }

                pendingVerticalZoomRef.current = {
                    nextRowHeight,
                    nextScrollTop: Math.max(0, rowUnitAtPointer * nextRowHeight - pointerY),
                };
                setRowHeight(nextRowHeight);
                return;
            }

            const useY = Math.abs(e.deltaY) >= Math.abs(e.deltaX);
            const delta = useY ? e.deltaY : e.deltaX;
            if (!Number.isFinite(delta) || Math.abs(delta) < 0.01) return;

            const maxScrollTop = Math.max(0, el.scrollHeight - el.clientHeight);
            if (maxScrollTop <= 0) return;

            const nextScrollTop = Math.max(0, Math.min(maxScrollTop, el.scrollTop + delta));
            if (Math.abs(nextScrollTop - el.scrollTop) < 0.5) return;

            e.preventDefault();
            el.scrollTop = nextScrollTop;
            onScrollTopChange?.(nextScrollTop);
        };

        el.addEventListener("wheel", handler, {
            passive: false,
        } as AddEventListenerOptions);
        return () => {
            el.removeEventListener("wheel", handler);
        };
        // eslint-disable-next-line react-hooks/exhaustive-deps -- scheduleVolumeCommit 为渲染期新建的普通函数，加入依赖会让 wheel 监听每次渲染重建（既有模式）
    }, [
        currentTrackVolumeById,
        audition,
        onScrollTopChange,
        onVolumeCommit,
        onVolumeUiChange,
        paramFineAdjustKb,
        setRowHeight,
        verticalZoomKb,
    ]);

    return { startPanPointerLocal };
}
