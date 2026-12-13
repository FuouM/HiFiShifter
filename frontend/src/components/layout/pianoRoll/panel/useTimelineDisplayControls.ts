/**
 * Derived values for ruler and time display: ticks, time-format context and "copy playhead time".
 * Ticks share one source (`buildTimelineTicks`) with the timeline panel.
 * Design notes: docs/frontend/components/layout/pianoRoll/panel/useTimelineDisplayControls.md
 */
import { useCallback, useMemo } from "react";
import { setTempoMap } from "../../../../features/session/slices/documentSlice";
import { setTempoMapRemote } from "../../../../features/session/thunks/tempoMapThunks";
import type { TempoMap } from "../../../../utils/tempoMap";
import { buildTimelineTicks } from "../../timeline/runtime/buildTimelineTicks.js";
import type { createTickAxis } from "../../timeline/runtime/tickAxis.js";
import type { TimeFormatContext } from "../../timeline";
import { copyPlayheadTimeToClipboard } from "../../timeline/playheadTimeClipboard";
import type { ModelDeps } from "./modelDeps";

type TimelineDisplayInputs = Pick<ModelDeps, "dispatch" | "s"> & {
    /** 刻度专用轴（比绘制轴更保守的窗口，见模型里的说明）。 */
    prTickAxis: ReturnType<typeof createTickAxis>;
};

/**
 * 标尺与时间显示的派生值。
 *
 * 调用点必须固定在模型里原来的位置：这里注册的 `useMemo` / `useCallback` 数量与顺序
 * 是 hook 序列的一部分。
 */
export function useTimelineDisplayControls({ dispatch, s, prTickAxis }: TimelineDisplayInputs) {
    // 统一刻度源：标尺刻度与背景网格线共用，与时间线侧同一实现，
    // 保证两个面板的网格/标尺位置严格同源于 axis 投影。
    const timelineTicks = useMemo(
        () =>
            buildTimelineTicks({
                axis: prTickAxis.axis,
                bpm: s.bpm,
                beatsPerBar: Math.max(1, Math.round(s.beats || 4)),
                grid: s.grid,
                primaryUnit: s.primaryTimeUnit,
                secondaryUnit: s.secondaryTimeUnit,
                minLabelSpacingPx: s.rulerLabelSpacingPx,
                minGridSpacingPx: s.timelineSnap.gridMinSpacingPx,
                swingPercent: s.timelineSnap.swingEnabled ? s.timelineSnap.swingPercent : 0,
                tempoMap: s.tempoMap,
            }),
        [
            prTickAxis,
            s.bpm,
            s.beats,
            s.grid,
            s.primaryTimeUnit,
            s.secondaryTimeUnit,
            s.rulerLabelSpacingPx,
            s.timelineSnap,
            s.tempoMap,
        ],
    );
    const timeContext = useMemo<TimeFormatContext>(
        () => ({
            bpm: s.bpm,
            beatsPerBar: Math.max(1, Math.round(s.beats || 4)),
            grid: s.grid,
            tempoMap: s.tempoMap,
        }),
        [s.bpm, s.beats, s.grid, s.tempoMap],
    );

    const handleTempoMapChange = useCallback(
        (next: TempoMap | null) => {
            dispatch(setTempoMap(next));
        },
        [dispatch],
    );
    const handleTempoMapCommit = useCallback(
        (next: TempoMap | null) => {
            dispatch(setTempoMap(next));
            void dispatch(setTempoMapRemote(next));
        },
        [dispatch],
    );
    // 与时间轴标尺、读数菜单共用同一份"复制光标时间"：同一个菜单项在两处复制出
    // 不同的值（一处用视觉插值、一处用已提交位置）是没人会报、但一定有人踩的偏差。
    const handleCopyPlayheadTime = useCallback(() => {
        copyPlayheadTimeToClipboard();
    }, []);
    return {
        timelineTicks,
        timeContext,
        handleTempoMapChange,
        handleTempoMapCommit,
        handleCopyPlayheadTime,
    };
}
