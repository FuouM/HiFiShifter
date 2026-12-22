/**
 * Builds the `view` group of the piano-roll model: inputs of the panel's outer
 * frame and of the playhead bridge.
 */
import type { PianoRollCoreStateResult } from "./usePianoRollCoreState";
import type { PianoRollViewportStateResult } from "./usePianoRollViewportState";

export function usePianoRollViewModel(
    core: PianoRollCoreStateResult,
    viewport: PianoRollViewportStateResult,
) {
    const { editParam, hostRef, invalidate, paramEditorRef, visualPlayheadSecRef } = core;
    const {
        contentWidth,
        paramViewsRef,
        pitchViewRef,
        pxPerSecRef,
        scrollerRef,
        setParamViewport,
        setPitchView,
        viewSizeRef,
    } = viewport;

    return {
        paramEditorRef,
        visualPlayheadSecRef,
        hostRef,
        scrollerRef,
        pxPerSecRef,
        contentWidth,
        invalidate,
        // Middle-button pan on the panel root (PianoRollPanel).
        editParam,
        pitchViewRef,
        paramViewsRef,
        viewSizeRef,
        setPitchView,
        setParamViewport,
    };
}
