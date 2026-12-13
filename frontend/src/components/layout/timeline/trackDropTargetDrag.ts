/**
 * Timeline · drag target track resolution (pure function) into the payload for the target-track outline.
 * Rule: the outline criterion is `originPinned` (snapped back to the clip's own origin), not "any snap hit".
 * Design notes: docs/frontend/components/layout/timeline/trackDropTargetDrag.md
 */
import { NEW_TRACK_SENTINEL } from "./constants";

export interface TrackDropTargetMove {
    readonly clipId: string;
    readonly trackId: string;
}

export interface TrackDropTargetDragInput {
    readonly moves: readonly TrackDropTargetMove[];
    readonly participants: readonly TrackDropTargetMove[];
    readonly dropToNewTrack: boolean;
    /**
     * 被拖动的 Clip 是否被**水平吸附钉回了它自己的起点**。
     *
     * 【为什么不是「有没有吸附命中」】网格 / 相邻 Clip 边缘 / 播放头 / 选区标记
     * 的命中都只是「顺手吸到了别的东西」，给整行画一圈描边会把它们说成同一件事。
     * 【为什么这个判据不会漏】「只换轨道」正是 `resolveClipOriginSnap` 的定义域：
     * 它只在跨轨且横向漂移落在阈值内时 active。
     */
    readonly originPinned: boolean;
}

export interface TrackDropTargetDragResult {
    readonly trackIds: readonly string[];
}

/**
 * 只在**真正跨轨且被吸回原起点**时返回描边载荷；其余情况一律 null。
 *
 * 多选跨轨时返回全部目标轨（去重后交给 store 排序）。
 */
export function resolveTrackDropTarget(
    input: TrackDropTargetDragInput,
): TrackDropTargetDragResult | null {
    if (input.dropToNewTrack) return null;
    if (!input.originPinned) return null;
    const initialTrackById = new Map(
        input.participants.map((participant) => [participant.clipId, participant.trackId]),
    );
    const crossTrack = input.moves.some(
        (move) => move.trackId !== initialTrackById.get(move.clipId),
    );
    if (!crossTrack) return null;
    const trackIds = [
        ...new Set(
            input.moves
                .map((move) => move.trackId)
                .filter((trackId) => trackId !== NEW_TRACK_SENTINEL),
        ),
    ];
    if (trackIds.length === 0) return null;
    return { trackIds };
}
