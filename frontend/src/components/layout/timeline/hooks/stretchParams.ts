/**
 * stretchParams.ts: shared entry for "parameter-line time-domain mapping" after a stretch.
 * Rule: the backend does the mapping (`stretchTrackLinkedParams(trackId, mappings, false)`) for all parameter lines on the root track.
 * Design notes: docs/frontend/components/layout/timeline/hooks/stretchParams.md
 */

import { paramsApi } from "../../../../services/api";

/** 一次「旧范围 → 新范围」的参数线映射。 */
export interface StretchRangeMapping {
    readonly oldStartSec: number;
    readonly oldLengthSec: number;
    readonly newStartSec: number;
    readonly newLengthSec: number;
}

/**
 * 批量拉伸同一根轨道上的多个 clip 对应的参数线。
 *
 * 特殊说明：后端先写入全部新范围，再恢复未被任何新范围覆盖的旧范围片段——因此
 * 相邻 clip 不会互相擦掉刚写入的值（顺序敏感，不能在前端逐条串行调用）。
 *
 * @param trackId 根轨道 id。
 * @param mappings 映射列表；空列表直接返回。
 * @returns 完成后 resolve。
 */
export async function stretchTrackLinkedParams(
    trackId: string,
    mappings: readonly StretchRangeMapping[],
): Promise<void> {
    if (mappings.length === 0) return;
    await paramsApi.stretchTrackLinkedParams(trackId, [...mappings], false);
}

/**
 * 单个 clip 的参数线时域映射（范围未变化时直接返回，避免无意义的 IPC）。
 *
 * @param trackId 根轨道 id。
 * @param oldStartSec 拉伸前起点（秒）。
 * @param oldLengthSec 拉伸前长度（秒）。
 * @param newStartSec 拉伸后起点（秒）。
 * @param newLengthSec 拉伸后长度（秒）。
 * @returns 完成后 resolve。
 */
export async function stretchLinkedParams(
    trackId: string,
    oldStartSec: number,
    oldLengthSec: number,
    newStartSec: number,
    newLengthSec: number,
): Promise<void> {
    if (
        Math.abs(oldLengthSec - newLengthSec) < 1e-6 &&
        Math.abs(oldStartSec - newStartSec) < 1e-6
    ) {
        return;
    }
    await stretchTrackLinkedParams(trackId, [
        { oldStartSec, oldLengthSec, newStartSec, newLengthSec },
    ]);
}
