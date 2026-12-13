/**
 * Backend `track_meter` → per-track peak meters in the session store, with
 * content de-duplication so identical frames do not re-render the panels.
 */
import { useRef } from "react";
import { useAppDispatch } from "../../app/hooks";
import { setTrackMeters } from "../../features/session/slices/documentSlice";
import type { TrackMeterInfo } from "../../features/session/sessionTypes";
import { useHostEvent } from "./useHostEvent";

interface TrackMeterPayload {
    tracks?: Array<{
        trackId?: string;
        peakLinear?: number;
        maxPeakLinear?: number;
        clipped?: boolean;
    }>;
}

/**
 * 两轮电平载荷的内容是否完全一致（键集合与每键三个字段）。
 *
 * 【为什么是逐字段比较而不是 JSON.stringify】captureStore 的载荷是定键序的 IPC
 * 对象，序列化即内容指纹；这里的键来自后端 HashMap 的迭代序（engine.rs 的
 * `meter_state` 每轮重建），序列化结果随顺序抖动，会把"内容相同"误判成"变了"。
 * 键数量 + 逐键字段比较与顺序无关。缺少的一侧按"内容变了"处理（undefined ≠ any）。
 */
export function sameMeterContents(
    previous: Record<string, TrackMeterInfo>,
    next: Record<string, TrackMeterInfo>,
): boolean {
    const previousIds = Object.keys(previous);
    if (previousIds.length !== Object.keys(next).length) {
        return false;
    }
    return previousIds.every((trackId) => {
        const a = previous[trackId];
        const b = next[trackId];
        return (
            b !== undefined &&
            a.peakLinear === b.peakLinear &&
            a.maxPeakLinear === b.maxPeakLinear &&
            a.clipped === b.clipped
        );
    });
}

/** Normalizes one `track_meter` payload (drops entries without an id, clamps values). */
export function parseTrackMeters(payload: TrackMeterPayload): Record<string, TrackMeterInfo> {
    const next: Record<string, TrackMeterInfo> = {};
    for (const entry of payload?.tracks ?? []) {
        if (typeof entry?.trackId !== "string" || !entry.trackId) {
            continue;
        }
        next[entry.trackId] = {
            peakLinear:
                typeof entry.peakLinear === "number" && Number.isFinite(entry.peakLinear)
                    ? Math.max(0, entry.peakLinear)
                    : 0,
            maxPeakLinear:
                typeof entry.maxPeakLinear === "number" && Number.isFinite(entry.maxPeakLinear)
                    ? Math.max(0, entry.maxPeakLinear)
                    : 0,
            clipped: Boolean(entry.clipped),
        };
    }
    return next;
}

export function useTrackMeterEvents(): void {
    const dispatch = useAppDispatch();
    // 上一轮电平内容（去重用）：同内容事件不进 Redux。
    const previousMetersRef = useRef<Record<string, TrackMeterInfo>>({});
    useHostEvent<TrackMeterPayload>("track_meter", (event) => {
        const next = parseTrackMeters(event?.payload ?? {});
        // 【内容不变就不派发】电平事件播放中每 33ms 一发，而暂停回落
        // 完成后、或全部轨道静音时，连续多次事件的**内容**完全相同；
        // 照发会让 Redux 引用必换、两个面板跟着空重渲染（与
        // `captureStore.withStatus` 同一条纪律）。
        if (sameMeterContents(previousMetersRef.current, next)) {
            return;
        }
        previousMetersRef.current = next;
        dispatch(setTrackMeters(next));
    });
}
