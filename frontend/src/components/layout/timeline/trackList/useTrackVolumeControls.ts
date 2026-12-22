/**
 * Track gain controls of the header list: knob drag, wheel-commit debounce with
 * audition, inline dB edit box, and the hover/drag gain tooltip.
 */

import React, { useCallback, useEffect, useRef, useState } from "react";
import { canEditTrackVolume } from "../../../../services/hostCapabilities";
import { registerDragAbort } from "../../../../utils/gestureFocusGuard";
import { wheelPolicyAllows } from "../../../../utils/wheelPolicy";
import { formatEditNumber } from "../math";
import { measureTextWidth } from "../runtime/timelineCanvasStyle";
import type { TrackInfo } from "../../../../features/session/sessionTypes";
import { isModifierActive } from "../../../../features/keybindings/keybindingsSlice";
import type { Keybinding } from "../../../../features/keybindings/types";
import type { MessageKey } from "../../../../i18n/messages";
import {
    GAIN_MAX_LINEAR,
    clampGainDb,
    dbOrFloor,
    dbToGain,
    formatGainDbLabel,
    gainToDb,
    resolveGainDrag,
} from "../../../../utils/gainDb";
import { advanceFineAxisDrag, type FineAxisDragState } from "../../../../utils/fineAxisDrag";
import { shouldSuppressHoverSideEffects } from "../../../../utils/penInput";
import type { GainAudition } from "../../../../features/session/gainAudition";
import {
    TRACK_GAIN_WHEEL_COMMIT_DEBOUNCE_MS,
    TRACK_GAIN_WHEEL_FINE_STEP_DB,
    TRACK_GAIN_WHEEL_STEP_DB,
} from "./trackListModel";

export interface TrackVolumeControlsArgs {
    t: (key: MessageKey) => string;
    tracks: TrackInfo[];
    fontFamily: string;
    paramFineAdjustKb: Keybinding;
    currentTrackVolumeById: Record<string, number>;
    onVolumeUiChange: (trackId: string, nextVolume: number) => void;
    onVolumeCommit: (
        trackId: string,
        nextVolume: number,
        previewGestureId?: string,
    ) => Promise<unknown> | void;
    audition?: GainAudition;
}

export function useTrackVolumeControls({
    t,
    tracks,
    fontFamily,
    paramFineAdjustKb,
    currentTrackVolumeById,
    onVolumeUiChange,
    onVolumeCommit,
    audition,
}: TrackVolumeControlsArgs) {
    const volumeCommitTimersRef = useRef<Record<string, number>>({});
    const [volumeHoveredTrackId, setVolumeHoveredTrackId] = useState<string | null>(null);
    const [volumeTooltipPos, setVolumeTooltipPos] = useState<{ x: number; y: number } | null>(null);
    // tooltip 位置合帧：setVolumeTooltipPos 每次都会让整个 TrackList（含全部轨道
    // 行）重渲，悬停 onPointerMove 在高刷鼠标上逐事件执行纯属浪费（拖拽路径的
    // 同款问题已在 beginVolumeKnobDrag 内局部合帧）。
    const volumeTooltipRafRef = useRef<number | null>(null);
    const volumeTooltipQueuedRef = useRef<{ x: number; y: number } | null>(null);
    useEffect(() => {
        return () => {
            if (volumeTooltipRafRef.current != null) {
                cancelAnimationFrame(volumeTooltipRafRef.current);
                volumeTooltipRafRef.current = null;
            }
            volumeTooltipQueuedRef.current = null;
        };
    }, []);
    const queueVolumeTooltipPos = useCallback((pos: { x: number; y: number }) => {
        volumeTooltipQueuedRef.current = pos;
        if (volumeTooltipRafRef.current != null) return;
        volumeTooltipRafRef.current = requestAnimationFrame(() => {
            volumeTooltipRafRef.current = null;
            const queued = volumeTooltipQueuedRef.current;
            volumeTooltipQueuedRef.current = null;
            if (queued) setVolumeTooltipPos(queued);
        });
    }, []);
    const [volumeDrag, setVolumeDrag] = useState<{ trackId: string; baseDb: number } | null>(null);
    const [editingGainTrackId, setEditingGainTrackId] = useState<string | null>(null);
    const editingGainTrackIdRef = useRef<string | null>(null);
    const [editingGainValue, setEditingGainValue] = useState("");
    // 轨道增益编辑框宽度：按当前（可自定义）字体实测，保证完整展示。
    const editingGainWidthPx = Math.max(
        56,
        Math.ceil(measureTextWidth(editingGainValue, "12px", fontFamily)) + 12,
    );
    const editingGainInputRef = useRef<HTMLInputElement | null>(null);

    function clearPendingVolumeCommit(trackId: string) {
        const timerId = volumeCommitTimersRef.current[trackId];
        if (typeof timerId === "number") {
            window.clearTimeout(timerId);
            delete volumeCommitTimersRef.current[trackId];
        }
    }

    function commitVolumeWithAudition(trackId: string, nextVolume: number) {
        const result = onVolumeCommit(trackId, nextVolume, audition?.gestureId ?? undefined);
        if (audition) void audition.commit(Promise.resolve(result));
    }

    function scheduleVolumeCommit(trackId: string, nextVolume: number) {
        clearPendingVolumeCommit(trackId);
        const timerId = window.setTimeout(() => {
            delete volumeCommitTimersRef.current[trackId];
            commitVolumeWithAudition(trackId, nextVolume);
        }, TRACK_GAIN_WHEEL_COMMIT_DEBOUNCE_MS);
        volumeCommitTimersRef.current[trackId] = timerId;
    }

    function beginTrackGainEdit(trackId: string, volume: number) {
        if (!canEditTrackVolume()) return;
        const db = clampGainDb(dbOrFloor(volume));
        editingGainTrackIdRef.current = trackId;
        setEditingGainTrackId(trackId);
        setEditingGainValue(formatEditNumber(db));
    }

    function commitTrackGainEdit() {
        // 幂等：文档级捕获与 onBlur 可能先后到达，只有第一次生效。
        const trackId = editingGainTrackIdRef.current;
        if (!trackId) return;
        editingGainTrackIdRef.current = null;
        const parsed = parseFloat(editingGainValue);
        if (!isNaN(parsed)) {
            const nextDb = clampGainDb(parsed);
            const nextVolume = dbToGain(nextDb);
            clearPendingVolumeCommit(trackId);
            onVolumeUiChange(trackId, nextVolume);
            onVolumeCommit(trackId, nextVolume);
        }
        setEditingGainTrackId(null);
    }

    function cancelTrackGainEdit() {
        editingGainTrackIdRef.current = null;
        setEditingGainTrackId(null);
    }

    // 轨道增益输入框的滚轮步进：普通 0.5 dB / 精细 0.1 dB（与增益旋钮同一
    // 精细修饰键）。★ 非被动原生监听挂在输入框自身——先于列表级 wheel 处理
    // 器（缩放/滚动）触发，stopPropagation + preventDefault 完全拦截；
    // 仅编辑态挂载，一般状态滚轮仍走列表的缩放/滚动。
    useEffect(() => {
        const input = editingGainInputRef.current;
        if (!input || !editingGainTrackId) return;
        const onWheel = (e: WheelEvent) => {
            // 【归属判据】编辑态输入框是 autoFocus 的（拥有焦点）⇒ 允许；
            // 万一焦点被别处拿走，滚轮就应当回到列表的滚动/缩放。
            if (!wheelPolicyAllows(input, "auto")) return;
            e.preventDefault();
            e.stopPropagation();
            const fine = isModifierActive(paramFineAdjustKb, e);
            const direction = e.deltaY < 0 ? 1 : -1;
            const step = fine ? TRACK_GAIN_WHEEL_FINE_STEP_DB : TRACK_GAIN_WHEEL_STEP_DB;
            const parsed = parseFloat(editingGainValue);
            const current = Number.isFinite(parsed) ? parsed : 0;
            const next = clampGainDb(current + direction * step);
            setEditingGainValue(formatEditNumber(next));
        };
        input.addEventListener("wheel", onWheel, { passive: false });
        return () => input.removeEventListener("wheel", onWheel);
    }, [editingGainTrackId, editingGainValue, paramFineAdjustKb]);

    // 点击输入框以外的任何位置（含轨道列表背景/时间线）→ 提交并退出编辑。
    // ★ 文档级捕获：不依赖 blur（背景 pointerdown 会 preventDefault，焦点不
    //   转移则 blur 不触发）——保证退出。
    useEffect(() => {
        if (!editingGainTrackId) return;
        const onDocPointerDown = (e: PointerEvent) => {
            const target = e.target instanceof Element ? e.target : null;
            if (target && editingGainInputRef.current?.contains(target)) return;
            commitTrackGainEdit();
        };
        document.addEventListener("pointerdown", onDocPointerDown, true);
        return () => document.removeEventListener("pointerdown", onDocPointerDown, true);
        // eslint-disable-next-line react-hooks/exhaustive-deps -- 每编辑会话挂载一次；editingGainValue 变化时重挂保持闭包新鲜
    }, [editingGainTrackId, editingGainValue]);

    function beginVolumeKnobDrag(
        e: React.PointerEvent<HTMLButtonElement>,
        trackId: string,
        volume: number,
    ) {
        // 数位笔 / 触摸不拖增益旋钮：零阈值按下即生效，滑动画线时极易误触。
        if (shouldSuppressHoverSideEffects(e.nativeEvent)) return;
        e.preventDefault();
        e.stopPropagation();
        // 【preventDefault 挡掉了「按下即聚焦」】而滚轮门控（ownsFocus）需要焦点：
        // 不显式 focus，点完旋钮再滚轮仍然只会滚列表，音量步进永远进不来。
        e.currentTarget.focus({ preventScroll: true });
        clearPendingVolumeCommit(trackId);

        const knobEl = e.currentTarget;
        if (!canEditTrackVolume()) return;
        const startY = e.clientY;
        const startGain = Math.max(0, Math.min(GAIN_MAX_LINEAR, Number(volume) || 0));
        const startDb = clampGainDb(dbOrFloor(startGain));
        setVolumeDrag({ trackId, baseDb: startDb });
        setVolumeHoveredTrackId(trackId);
        setVolumeTooltipPos({ x: e.clientX, y: e.clientY });
        let lastGain = startGain;
        const fineAxisState: FineAxisDragState = {
            raw: startY,
            adjusted: startY,
            fineActive: isModifierActive(paramFineAdjustKb, e.nativeEvent),
        };

        // tooltip 位置 rAF 合帧：setVolumeTooltipPos 每次都会让整个 TrackList
        // （含全部轨道行）重渲，pointermove 频率下逐事件执行纯属浪费。
        let tooltipRafId: number | null = null;
        let queuedTooltip: { x: number; y: number } | null = null;
        const onMove = (ev: PointerEvent) => {
            queuedTooltip = { x: ev.clientX, y: ev.clientY };
            if (tooltipRafId == null) {
                tooltipRafId = requestAnimationFrame(() => {
                    tooltipRafId = null;
                    const queued = queuedTooltip;
                    queuedTooltip = null;
                    if (queued) setVolumeTooltipPos(queued);
                });
            }
            const adjustedY = advanceFineAxisDrag(
                fineAxisState,
                ev.clientY,
                isModifierActive(paramFineAdjustKb, ev),
            );
            const deltaY = startY - adjustedY;
            const next = resolveGainDrag({
                anchorBaseLinear: startGain,
                deltaPx: deltaY,
                fine: false,
                participants: [{ clipId: trackId, baseLinear: startGain }],
                anchorId: trackId,
            }).anchorLinear;
            if (Math.abs(gainToDb(next) - gainToDb(lastGain)) < 0.01) return;
            lastGain = next;
            onVolumeUiChange(trackId, next);
            audition?.preview([{ kind: "track", trackId, volume: next }]);
        };

        // 失焦取消：切屏期间 pointerup/pointercancel 不送达本窗口，blur 时以
        // 最后一次音量值收尾提交（与 pointerup 语义一致），并复位悬停/拖拽态。
        let finished = false;
        const tearDown = () => {
            unregisterAbort();
            window.removeEventListener("pointermove", onMove);
            window.removeEventListener("pointerup", onEnd);
            window.removeEventListener("pointercancel", onEnd);
            if (tooltipRafId != null) {
                cancelAnimationFrame(tooltipRafId);
                tooltipRafId = null;
            }
            setVolumeDrag(null);
            commitVolumeWithAudition(trackId, lastGain);
        };
        const finish = () => {
            if (finished) return;
            finished = true;
            // 失去焦点时指针必然离开旋钮，按"不在旋钮上"处理。
            setVolumeHoveredTrackId(null);
            tearDown();
        };
        const onEnd = (ev: PointerEvent) => {
            if (finished) return;
            finished = true;
            const knobRect = knobEl.getBoundingClientRect();
            const stillOverKnob =
                ev.clientX >= knobRect.left &&
                ev.clientX <= knobRect.right &&
                ev.clientY >= knobRect.top &&
                ev.clientY <= knobRect.bottom;
            setVolumeHoveredTrackId(stillOverKnob ? trackId : null);
            tearDown();
        };
        const unregisterAbort = registerDragAbort(finish);

        window.addEventListener("pointermove", onMove);
        window.addEventListener("pointerup", onEnd);
        window.addEventListener("pointercancel", onEnd);
    }

    const buildVolumeTooltip = (trackId: string, volume: number): string => {
        if (!canEditTrackVolume()) return t("gain_host_controlled");
        if (volumeDrag && volumeDrag.trackId === trackId) {
            return t("gain_value_tooltip_drag")
                .replace("{gain}", formatGainDbLabel(volume))
                .replace(
                    "{delta}",
                    formatGainDbLabel(dbToGain(dbOrFloor(volume) - volumeDrag.baseDb)),
                );
        }
        return t("gain_value_tooltip").replace("{gain}", formatGainDbLabel(volume));
    };

    const volumeTooltipTrackId = volumeDrag?.trackId ?? volumeHoveredTrackId;
    const volumeTooltipTrack = volumeTooltipTrackId
        ? tracks.find((tr) => tr.id === volumeTooltipTrackId)
        : null;
    const volumeTooltipText =
        volumeTooltipTrackId && volumeTooltipTrack
            ? buildVolumeTooltip(
                  volumeTooltipTrackId,
                  currentTrackVolumeById[volumeTooltipTrackId] ?? 1,
              )
            : "";
    const showVolumeTooltip = volumeTooltipTrackId != null && volumeTooltipPos != null;

    return {
        volumeCommitTimersRef,
        volumeTooltipPos,
        setVolumeHoveredTrackId,
        setVolumeTooltipPos,
        queueVolumeTooltipPos,
        editingGainTrackId,
        editingGainValue,
        setEditingGainValue,
        editingGainWidthPx,
        editingGainInputRef,
        clearPendingVolumeCommit,
        scheduleVolumeCommit,
        beginTrackGainEdit,
        commitTrackGainEdit,
        cancelTrackGainEdit,
        beginVolumeKnobDrag,
        buildVolumeTooltip,
        volumeTooltipText,
        showVolumeTooltip,
    };
}
