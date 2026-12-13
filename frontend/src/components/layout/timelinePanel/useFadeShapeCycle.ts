/**
 * Fade-shape cycling of the timeline panel: steps selected clips' fades to the next
 * preset (bulk commit = one undo step; crossfade grips group both sides).
 */

import React from "react";
import { canEditFadeShape } from "../../../services/hostCapabilities";
import { setClipsStateBulkRemote } from "../../../features/session/thunks/timelineThunks";
import { setClipFades } from "../../../features/session/slices/documentSlice";
import { getBulkEditableClipIds } from "../timeline/hooks/bulkClipEdit";
import { webApi } from "../../../services/webviewApi";
import type { TimelineStateResult } from "../timeline/hooks/useTimelineState";
import { cycledFadePatch } from "./fadeShapeCycle";

export interface FadeShapeCycleArgs {
    dispatch: TimelineStateResult["dispatch"];
    sessionRef: TimelineStateResult["sessionRef"];
    multiSelectedClipIds: string[];
    multiSelectedSet: Set<string>;
}

/** Ctrl+click fade-shape cycling for one fade line or both sides of a crossfade grip. */
export function useFadeShapeCycle({
    dispatch,
    sessionRef,
    multiSelectedClipIds,
    multiSelectedSet,
}: FadeShapeCycleArgs) {
    /**
     * 单侧循环到下一个形状并重置默认曲率。
     *
     * 多选：重点 clip 属于选区时应用到全部选中（与淡变菜单同一判定），
     * 每个 clip 从**自身**当前形状循环前进；一次 bulk 提交 = 单撤销步。
     *
     * @param checkpoint 单独调用默认 true（一笔后端写入 = 一个撤销步）；
     *                   交叉点双列循环时传 false 并由调用方开 undo group
     *                   合并为单步。
     */
    const cycleOneFade = React.useCallback(
        (clipId: string, side: "in" | "out", checkpoint = true) => {
            // 形状循环写的是宿主形状轴：legacy 写 `C_FADE*SHAPE`，continuous 写
            // `(curvature, S)` 预设对。轴版本读不出来时不做（也不静默退化成别的编辑）。
            if (!canEditFadeShape()) return;
            const targets = getBulkEditableClipIds({
                activeClipId: clipId,
                multiSelectedClipIds,
                multiSelectedSet,
            });
            const updates: Array<{
                clipId: string;
                fadeInShape?: number;
                fadeInDir?: number;
                fadeOutShape?: number;
                fadeOutDir?: number;
            }> = [];
            for (const targetId of targets) {
                const clip = sessionRef.current.clips.find((entry) => entry.id === targetId);
                if (!clip) continue;
                const patch = cycledFadePatch(clip, side);
                dispatch(setClipFades({ clipId: targetId, ...patch }));
                updates.push({ clipId: targetId, ...patch });
            }
            if (updates.length > 0) {
                void dispatch(setClipsStateBulkRemote({ updates, checkpoint }));
            }
        },
        [dispatch, sessionRef, multiSelectedClipIds, multiSelectedSet],
    );

    // Ctrl+点击循环切换：普通包络线只切该线；交叉点抓手同时切换两侧
    // （前者淡出 + 后者淡入）。
    const handleFadeShapeCycleClick = React.useCallback(
        (clipId: string, side: "in" | "out") => {
            cycleOneFade(clipId, side);
        },
        [cycleOneFade],
    );
    const handleCrossfadeCycleClick = React.useCallback(
        (sides: Array<{ clipId: string; isOut: boolean }>) => {
            // 交叉点双列循环 = 一次手势：开 undo group 把两侧循环合并为
            // 单个撤销步（否则两笔 checkpoint:true 会变成两个撤销步）。
            void (async () => {
                await webApi.beginUndoGroup("edit_clip");
                try {
                    for (const side of sides) {
                        cycleOneFade(side.clipId, side.isOut ? "out" : "in", false);
                    }
                } finally {
                    await webApi.endUndoGroup();
                }
            })().catch(() => undefined);
        },
        [cycleOneFade],
    );

    return { handleFadeShapeCycleClick, handleCrossfadeCycleClick };
}
