/**
 * Registry of which playhead-time slots are actually mounted (module-level store feeding the `auto` placement chain).
 * Design notes: docs/frontend/components/layout/transport/playheadTimeSlots.md
 */
import { useEffect, useSyncExternalStore } from "react";

import type {
    PlayheadTimeSlot,
    PlayheadTimeSlotAvailability,
} from "../../../features/session/playheadTimePlacement";

const mountedCount: Record<PlayheadTimeSlot, number> = {
    toolbar: 0,
    statusBar: 0,
    trackHeader: 0,
};

let snapshot: PlayheadTimeSlotAvailability | null = null;
const listeners = new Set<() => void>();

function publish(): void {
    const total = mountedCount.toolbar + mountedCount.statusBar + mountedCount.trackHeader;
    snapshot =
        total === 0
            ? null
            : {
                  toolbar: mountedCount.toolbar > 0,
                  statusBar: mountedCount.statusBar > 0,
                  trackHeader: mountedCount.trackHeader > 0,
              };
    for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
    listeners.add(listener);
    return () => {
        listeners.delete(listener);
    };
}

function getSnapshot(): PlayheadTimeSlotAvailability | null {
    return snapshot;
}

/**
 * 本窗口各槽位的挂载事实；`null` 表示尚未测量（见文件头）。
 *
 * 只读、不登记：标尺右键菜单也要用它把 `auto` 解析成"此刻会落在哪一处"。
 */
export function usePlayheadTimeSlotAvailability(): PlayheadTimeSlotAvailability | null {
    return useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
}

/**
 * 把本槽位登记为"已挂载"。
 *
 * 必须**无条件**调用（放在组件的早退之前）：槽位组件在轮不到自己时会返回 `null`，
 * 但它仍然"在那儿"，仍然算这一级可用 —— 否则 `auto` 会因为目标槽位不渲染自己而
 * 判定它不存在，链就永远停在链首。
 */
export function useRegisterPlayheadTimeSlot(slot: PlayheadTimeSlot): void {
    useEffect(() => {
        mountedCount[slot] += 1;
        publish();
        return () => {
            mountedCount[slot] -= 1;
            publish();
        };
    }, [slot]);
}
