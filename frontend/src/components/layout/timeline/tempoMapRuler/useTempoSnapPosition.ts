/**
 * Tempo-map position snapping: reads the timeline clips/tracks/selection as snap
 * candidates and runs the shared clip snap engine (with optional highlight publishing).
 */

import { useCallback } from "react";
import { shallowEqual } from "react-redux";
import type { GridSize, TimelineSnapSettings } from "../../../../features/session/sessionTypes";
import type { TempoMap } from "../../../../utils/tempoMap";
import { snapTimelinePosition, type SnapCandidate } from "../../../../utils/timelineSnapping";
import {
    SNAP_HIGHLIGHT_GROUP,
    clearSnapHighlights,
    publishSingleTargetSnapHighlight,
} from "../../../../utils/snapHighlight";
import { useAppSelector, useAppStore } from "../../../../app/hooks";
import { selectClips, selectTracks } from "../../../../features/session/selectors/document";
import {
    selectMultiSelectedClipIds,
    selectSelectedClipId,
} from "../../../../features/session/selectors/selection";
import { selectPlayheadSec } from "../../../../features/session/selectors/transport";

/** Inputs of `useTempoSnapPosition` (the ruler row's snap settings and zoom). */
export interface TempoSnapPositionArgs {
    snapSettings?: TimelineSnapSettings;
    grid: GridSize;
    fallbackBeatsPerBar: number;
    pxPerSec: number;
}

/** Snap a tempo-map position with the same engine and candidates as clips. */
export function useTempoSnapPosition({
    snapSettings,
    grid,
    fallbackBeatsPerBar,
    pxPerSec,
}: TempoSnapPositionArgs) {
    // Tempo Map 标签拖动使用与 Clip 相同的吸附候选/阈值逻辑，因此直接读取
    // 当前时间轴中的 Clip / 轨道 / 选区 / 播放头作为候选目标。
    const timelineClips = useAppSelector(selectClips);
    const timelineTracks = useAppSelector(selectTracks);
    // shallowEqual 阻断无关 dispatch 的重渲染：选择器每次通知都返回新数组
    // （[selectedClipId] 或 []，引用永远不等），播放期间 30Hz 的播放头提交会以
    // 相同元素反复触发本行重渲染。元素相等时保持旧引用。
    const selectedClipIds = useAppSelector((state) => {
        const multiSelectedClipIds = selectMultiSelectedClipIds(state);
        if (multiSelectedClipIds.length > 0) return multiSelectedClipIds;
        const selectedClipId = selectSelectedClipId(state);
        return selectedClipId ? [selectedClipId] : [];
    }, shallowEqual);
    /**
     * 播放头**不进 React**。
     *
     * 【为什么不订阅】它每 33 ms 变一次（播放轮询），而本组件有 2000+ 行、含 tempo
     * flag、内联编辑器与多个 `useMemo` —— 只为把这个值转交给吸附计算而订阅它，
     * 就会在播放期间以约 30 Hz 整体重渲染。
     *
     * 【为什么现读也不会重建回调】吸附发生在**事件回调**里，按需读 store 即可；
     * `useAppStore()` 返回的是稳定引用，因此它进不进依赖数组都不影响回调身份，
     * 拖拽主 effect 也不会每帧重挂 window 监听（那正是原先用 ref 想避免的事）。
     * 同一手法见 `MenuBar` 的 `store.getState()` 读取。
     */
    const appStore = useAppStore();

    /** 使用与 Clip 完全相同的吸附引擎对 Tempo Map 位置进行吸附。
     *
     *  manageHighlight = true（拖拽路径）时同时管理吸附竖线高亮：
     *  变化点位于标尺行，其自身位置已可见（被拖拽的旗帜），因此只发布
     *  目标侧高亮 —— 命中的网格线/Clip 边缘等在轨道区以通栏线呈现。
     */
    const snapTempoPosition = useCallback(
        (
            sec: number,
            enabled: boolean,
            base: TempoMap | null,
            baseBpm: number,
            options?: {
                originSec?: number;
                manageHighlight?: boolean;
                /**
                 * 计算**网格候选**所用的地图；缺省取 `base`。
                 *
                 * 【为什么与 `base` 分开】拖动一个变化点时，该点本身会重塑它之后的
                 * 网格（段起点即网格原点）。若网格里包含"正在移动的那个点"，就会
                 * 出现"网格跟着标签跑"：例如 0.75s 处有点、工程网格为 0.5s 时，
                 * 段 [0, 0.75] 的候选被段末截断到只剩 {0, 0.5}，而 1.0s 落在第二段
                 * 的栅格 0.75+k×0.5 上，**根本不在候选集里** —— 用户拖不到 1.0s，
                 * 尽管没有这个点时 1.0s 明明是网格线。
                 *
                 * 正确语义：**被拖的点不参与自己要落位的网格**。因此拖拽时传
                 * `removeTempoPoint(base, pointId)`，其余场景不传（用 `base`）。
                 */
                gridTempoMap?: TempoMap | null;
                /** 冻结候选（拖拽起点等）：见 `TimelineSnapContext.extraCandidates`。 */
                extraCandidates?: readonly SnapCandidate[];
            },
        ) => {
            const originSec = options?.originSec;
            const manageHighlight = options?.manageHighlight;
            if (!enabled || !snapSettings?.enabled) {
                if (manageHighlight) clearSnapHighlights(SNAP_HIGHLIGHT_GROUP);
                return sec;
            }
            const beatsPerBar =
                base && base.points.length > 0
                    ? (base.points[0].timeSignature?.numerator ?? fallbackBeatsPerBar)
                    : fallbackBeatsPerBar;
            const result = snapTimelinePosition(
                {
                    settings: snapSettings,
                    grid,
                    bpm: baseBpm,
                    beatsPerBar,
                    tempoMap: options?.gridTempoMap === undefined ? base : options.gridTempoMap,
                    pxPerSec,
                    clips: timelineClips,
                    tracks: timelineTracks,
                    selectedClipIds,
                    playheadSec: selectPlayheadSec(appStore.getState()),
                    object: "clip",
                    originSec,
                    anchorTrackId: null,
                    extraCandidates: options?.extraCandidates,
                },
                sec,
            );
            if (manageHighlight) {
                if (result.snapped && result.candidate) {
                    publishSingleTargetSnapHighlight({
                        group: SNAP_HIGHLIGHT_GROUP,
                        result,
                        surface: "all",
                    });
                } else {
                    clearSnapHighlights(SNAP_HIGHLIGHT_GROUP);
                }
            }
            return result.sec;
        },
        [
            snapSettings,
            grid,
            fallbackBeatsPerBar,
            pxPerSec,
            timelineClips,
            timelineTracks,
            selectedClipIds,
            // `useAppStore()` 返回稳定引用，列进来不会让回调每帧重建；它承载的是
            // 回调内按需现读的播放头（见上方说明）。
            appStore,
        ],
    );
    return snapTempoPosition;
}

export type SnapTempoPosition = ReturnType<typeof useTempoSnapPosition>;
