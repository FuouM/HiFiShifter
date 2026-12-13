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
    const { hostRef, invalidate, paramEditorRef, visualPlayheadSecRef } = core;
    const { contentWidth, pxPerSecRef, scrollerRef } = viewport;

    return {
        paramEditorRef,
        visualPlayheadSecRef,
        hostRef,
        scrollerRef,
        pxPerSecRef,
        contentWidth,
        invalidate,
    };
}
