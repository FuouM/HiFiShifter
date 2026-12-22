/**
 * Live ripple-editing (auto follow) preview helper.
 * Must match the backend's judgement so preview does not jump at commit.
 * Design notes: docs/frontend/features/session/ripplePreview.md
 */
import type { AppDispatch } from "../../app/store";
import type { TimelinePrefsState } from "./slices/timelinePrefsSlice";
import { moveClipsStartBulk } from "./slices/documentSlice";
import type { DocumentState } from "./slices/documentSlice";
import { resolveRippleMode } from "./rippleMode";

/** clipId → 该 clip 在本次拖拽开始时的初始起点（秒）。 */
export type RippleFollowerMap = Record<string, number>;

/**
 * 在拖拽/编辑开始时快照“波纹跟随集”（放在任何乐观更新之前调用）。
 *
 * @returns 空对象 = 波纹关闭或没有跟随对象。
 */
export function buildRippleFollowers(
    session: Pick<DocumentState, "clips"> &
        Pick<TimelinePrefsState, "rippleEnabled" | "rippleScope">,
    editedIds: ReadonlySet<string>,
    origin: number,
    editedTracks: ReadonlySet<string>,
): RippleFollowerMap {
    const rippleMode = resolveRippleMode(session.rippleEnabled, session.rippleScope);
    if (rippleMode === "off") return {};
    const followers: RippleFollowerMap = {};
    for (const clip of session.clips) {
        if (editedIds.has(clip.id)) continue;
        if (rippleMode === "track" && !editedTracks.has(clip.trackId)) continue;
        const start = Number(clip.startSec ?? 0);
        if (!Number.isFinite(origin) || start + 1e-9 < origin) continue;
        followers[clip.id] = start;
    }
    return followers;
}

/**
 * 实时波纹预览：把跟随集按 `delta` 平移。
 *
 * 写入的是绝对位置，因此这里始终用“初始位置 + delta”计算，避免逐帧累加造成
 * 漂移；`delta = 0` 时等价于把跟随集恢复回初始位置。
 *
 * 每帧一次 `moveClipsStartBulk`（而非逐 clip `moveClipStart`）：后者在 "all"
 * 模式下是 O(K·N)/帧的 immer 生产 + find，大工程拖拽会卡（见 sessionSlice）。
 */
export function applyRippleFollowerShift(
    dispatch: AppDispatch,
    followers: RippleFollowerMap,
    delta: number,
): void {
    const moves = Object.keys(followers).map((clipId) => ({
        clipId,
        startSec: Math.max(0, followers[clipId] + delta),
    }));
    if (moves.length === 0) return;
    dispatch(moveClipsStartBulk(moves));
}
