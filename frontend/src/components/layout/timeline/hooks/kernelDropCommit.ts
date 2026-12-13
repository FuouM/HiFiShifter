/**
 * Timeline render kernel · drag drop-target resolution (pure function).
 * Rule: preview and commit branches must both use this single resolution of `targetTrackId`.
 * Design notes: docs/frontend/components/layout/timeline/hooks/kernelDropCommit.md
 */

/** 解析入参。 */
export interface KernelDropTargetArgs {
    /** 内核回调给出的落点轨道 id；可能是 `newTrackSentinel`。 */
    readonly targetTrackId: string;
    /** 当前工程的轨道 id 列表（顺序 = 纵向排列顺序）。 */
    readonly trackIds: readonly string[];
    /** 拖拽锚点 clip 的轨道下标；非法时为 -1。 */
    readonly anchorTrackIndex: number;
    /** 「拖到全部轨道之下」的哨兵值。 */
    readonly newTrackSentinel: string;
}

/** 解析结果。 */
export interface KernelDropTarget {
    /** 是否落到新建轨道。 */
    readonly dropToNewTrack: boolean;
    /** 相对锚点轨道下标的偏移量（同轨为 0；哨兵落点为 0）。 */
    readonly trackOffset: number;
    /** 目标轨道下标；哨兵或解析失败时为 -1。 */
    readonly targetTrackIndex: number;
}

/**
 * 解析内核拖拽落点。
 *
 * 流程：哨兵判定 → 在 `trackIds` 中定位目标下标 → 与锚点下标相减得偏移量
 * （任一下标非法时偏移量归零）。
 *
 * @param args 落点、轨道列表与锚点下标。
 * @returns 新建标记、轨道偏移量与目标下标。
 */
export function resolveKernelDropTarget(args: KernelDropTargetArgs): KernelDropTarget {
    if (args.targetTrackId === args.newTrackSentinel) {
        return { dropToNewTrack: true, trackOffset: 0, targetTrackIndex: -1 };
    }
    const targetTrackIndex = args.trackIds.indexOf(args.targetTrackId);
    if (targetTrackIndex < 0 || args.anchorTrackIndex < 0) {
        return { dropToNewTrack: false, trackOffset: 0, targetTrackIndex };
    }
    return {
        dropToNewTrack: false,
        trackOffset: targetTrackIndex - args.anchorTrackIndex,
        targetTrackIndex,
    };
}
