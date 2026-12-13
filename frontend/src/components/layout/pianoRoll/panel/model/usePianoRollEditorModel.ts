/**
 * Builds the `editor` group of the piano-roll model: everything EditorArea reads,
 * including the ruler tick and time-format controls.
 */
import { useTimelineDisplayControls } from "../useTimelineDisplayControls";
import type { PianoRollCoreStateResult } from "./usePianoRollCoreState";
import type { PianoRollViewportStateResult } from "./usePianoRollViewportState";
import type { PianoRollCurveStateResult } from "./usePianoRollCurveState";
import type { PianoRollInteractionStateResult } from "./usePianoRollInteractionState";
import type { ParamBlockGestureModelResult } from "./useParamBlockGestureModel";

export function usePianoRollEditorModel(
    core: PianoRollCoreStateResult,
    viewport: PianoRollViewportStateResult,
    curves: PianoRollCurveStateResult,
    interaction: PianoRollInteractionStateResult,
    blockGestures: ParamBlockGestureModelResult,
) {
    const {
        attachRulerPlayheadHead,
        attachRulerPlayheadLine,
        axisToggleAvailable,
        axisUnitToggleAvailable,
        axisValuePreview,
        canvasRef,
        captureBandsRef,
        dispatch,
        editParam,
        editParamAxisUnit,
        effectiveProjectScale,
        formatParamValuePreview,
        paramValuePreview,
        resolvedVibratoPresets,
        s,
        t,
        tf,
        vibratoDragHud,
        waveformColors,
    } = core;
    const {
        axisCanvasRef,
        axisWrapRef,
        contentWidth,
        currentParamRange,
        dynamicProjectSec,
        getScrollLeftLive,
        glAxisCanvasRef,
        glCanvasRef,
        glOverlayCanvasRef,
        gridLayerRef,
        hScrollbarThumbRef,
        paddedContentWidth,
        pxPerBeat,
        pxPerSec,
        rulerContentRef,
        scrollLeft,
        scrollerRef,
        setTimeDisplaySettingsOpen,
        vScrollbarThumbRef,
        viewSize,
    } = viewport;
    const { canvasCursor, clipPeaks, pianoRollAmplitudeMap, prTickAxis } = curves;
    const {
        attachHorizontalScrollbarTrack,
        attachVerticalScrollbarTrack,
        handleRulerWheel,
        interactions,
        onScrollerScroll,
    } = interaction;
    const { onCanvasDoubleClick, onCanvasPointerMoveForBlocks } = blockGestures;

    // 标尺刻度 / 时间格式 / 复制播放头时间整块在 `useTimelineDisplayControls` 里
    // （见该文件头）。它们只依赖会话切片与刻度轴。
    const {
        timelineTicks,
        timeContext,
        handleTempoMapChange,
        handleTempoMapCommit,
        handleCopyPlayheadTime,
    } = useTimelineDisplayControls({ dispatch, s, prTickAxis });

    return {
        attachHorizontalScrollbarTrack,
        attachRulerPlayheadHead,
        attachRulerPlayheadLine,
        attachVerticalScrollbarTrack,
        axisCanvasRef,
        axisToggleAvailable,
        axisUnitToggleAvailable,
        axisValuePreview,
        axisWrapRef,
        canvasCursor,
        canvasRef,
        captureBandsRef,
        clipPeaks,
        contentWidth,
        currentParamRange,
        dynamicProjectSec,
        editParam,
        editParamAxisUnit,
        effectiveProjectScale,
        formatParamValuePreview,
        getScrollLeftLive,
        glAxisCanvasRef,
        glCanvasRef,
        glOverlayCanvasRef,
        gridLayerRef,
        hScrollbarThumbRef,
        handleCopyPlayheadTime,
        handleRulerWheel,
        handleTempoMapChange,
        handleTempoMapCommit,
        interactions,
        onScrollerScroll,
        onCanvasDoubleClick,
        onCanvasPointerMoveForBlocks,
        paddedContentWidth,
        paramValuePreview,
        pianoRollAmplitudeMap,
        prTickAxis,
        pxPerBeat,
        pxPerSec,
        resolvedVibratoPresets,
        rulerContentRef,
        s,
        scrollLeft,
        scrollerRef,
        setTimeDisplaySettingsOpen,
        t,
        tf,
        timeContext,
        timelineTicks,
        vScrollbarThumbRef,
        vibratoDragHud,
        viewSize,
        waveformColors,
    };
}
