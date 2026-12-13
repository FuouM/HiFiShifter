/**
 * Pure math of the "shift parameter line up/down" command: which frame window
 * to read around the selected clips, and how to offset + edge-smooth the
 * frames inside it. No IO; `paramShiftCommands.ts` does the backend round trip.
 */

const clampNum = (v: number, minV: number, maxV: number) => Math.min(maxV, Math.max(minV, v));

/** Default framePeriodMs = 5. */
export const PARAM_SHIFT_FRAME_PERIOD_MS = 5;

export interface ParamShiftWindow {
    /** First frame of the selection. */
    startFrame: number;
    /** Frames in the selection. */
    frameCount: number;
    /** First frame of the extended read window. */
    extStart: number;
    /** Frames in the extended read window. */
    extCount: number;
    /** Selection start inside the extended window. */
    selOffset: number;
    /** Edge smoothness, 0..100. */
    smoothness: number;
    transitionFrames: number;
    halfSpan: number;
}

/**
 * Frame window for a selection `[minSec, maxSec)`, widened by the smoothing
 * transition so the edges can be blended into the untouched neighbours.
 */
export function planParamShiftWindow(
    minSec: number,
    maxSec: number,
    edgeSmoothnessPercent: number,
): ParamShiftWindow {
    const fp = PARAM_SHIFT_FRAME_PERIOD_MS;
    const startFrame = Math.max(0, Math.floor((minSec * 1000) / fp));
    const frameCount = Math.max(1, Math.min(200_000, Math.ceil(((maxSec - minSec) * 1000) / fp)));
    const smoothness = clampNum(Number(edgeSmoothnessPercent) || 0, 0, 100);
    const maxTransitionFrames = Math.floor(frameCount / 2);
    const transitionFrames =
        smoothness > 0 && maxTransitionFrames > 0
            ? Math.round((smoothness / 100) * maxTransitionFrames)
            : 0;
    const halfSpan = transitionFrames > 0 ? transitionFrames / 2 : 0;
    const extend = Math.max(0, Math.ceil(halfSpan));
    const extStart = Math.max(0, startFrame - extend);
    const extCount = frameCount + Math.max(0, startFrame - extStart) + extend;
    const selOffset = startFrame - extStart;
    return {
        startFrame,
        frameCount,
        extStart,
        extCount,
        selOffset,
        smoothness,
        transitionFrames,
        halfSpan,
    };
}

/**
 * Adds `delta` to every selected frame of `beforeDense` (the extended window)
 * and blends the two selection edges. Returns `null` when the selection does
 * not fall inside the frames that came back.
 *
 * `isPitch`: unvoiced pitch frames (0) are left out of the mean comparison.
 */
export function applyParamShift(
    beforeDense: readonly number[],
    plan: ParamShiftWindow,
    delta: number,
    isPitch: boolean,
): number[] | null {
    if (beforeDense.length === 0) return null;
    const { selOffset, frameCount, smoothness, transitionFrames, halfSpan } = plan;
    const selEnd = Math.min(beforeDense.length - 1, selOffset + frameCount - 1);
    if (selOffset < 0 || selOffset >= beforeDense.length || selEnd < selOffset) {
        return null;
    }
    const actualSelLen = selEnd - selOffset + 1;
    const editedDense = beforeDense.slice();
    for (let i = 0; i < actualSelLen; i += 1) {
        const orig = beforeDense[selOffset + i] ?? 0;
        editedDense[selOffset + i] = orig + delta;
    }

    if (smoothness > 0 && transitionFrames > 0) {
        const calcMean = (arr: readonly number[]) => {
            let sum = 0;
            let count = 0;
            for (let i = 0; i < actualSelLen; i += 1) {
                const v = Number(arr[selOffset + i] ?? 0);
                if (isPitch && v === 0) continue;
                sum += v;
                count += 1;
            }
            return { sum, count };
        };

        const beforeMean = calcMean(beforeDense);
        const afterMean = calcMean(editedDense);
        const meanDelta =
            beforeMean.count > 0 && afterMean.count > 0
                ? Math.abs(afterMean.sum / afterMean.count - beforeMean.sum / beforeMean.count)
                : 0;

        let boundaryDelta = 0;
        let boundaryCount = 0;
        if (selOffset > 0) {
            boundaryDelta += Math.abs(
                Number(beforeDense[selOffset] ?? 0) - Number(beforeDense[selOffset - 1] ?? 0),
            );
            boundaryCount += 1;
        }
        if (selEnd < beforeDense.length - 1) {
            boundaryDelta += Math.abs(
                Number(beforeDense[selEnd] ?? 0) - Number(beforeDense[selEnd + 1] ?? 0),
            );
            boundaryCount += 1;
        }
        const boundaryMean = boundaryCount > 0 ? boundaryDelta / boundaryCount : 0;
        const changeFactor = clampNum(meanDelta / (meanDelta + boundaryMean + 1e-6), 0, 1);

        if (changeFactor > 0) {
            const snapshot = editedDense.slice();
            const span = Math.max(1e-9, 2 * halfSpan);
            if (selOffset > 0) {
                const left = Math.max(0, Math.floor(selOffset - halfSpan));
                const right = Math.min(editedDense.length - 1, Math.ceil(selOffset + halfSpan));
                for (let idx = left; idx <= right; idx += 1) {
                    const t = clampNum((idx - (selOffset - halfSpan)) / span, 0, 1);
                    const outsideIdx = Math.min(selOffset - 1, idx);
                    const insideIdx = Math.max(selOffset, idx);
                    const outsideVal = snapshot[outsideIdx] ?? editedDense[idx];
                    const insideVal = snapshot[insideIdx] ?? editedDense[idx];
                    const smoothed = outsideVal + (insideVal - outsideVal) * t;
                    editedDense[idx] = snapshot[idx] + (smoothed - snapshot[idx]) * changeFactor;
                }
            }
            if (selEnd < editedDense.length - 1) {
                const left = Math.max(0, Math.floor(selEnd - halfSpan));
                const right = Math.min(editedDense.length - 1, Math.ceil(selEnd + halfSpan));
                for (let idx = left; idx <= right; idx += 1) {
                    const t = clampNum((idx - (selEnd - halfSpan)) / span, 0, 1);
                    const insideIdx = Math.min(selEnd, idx);
                    const outsideIdx = Math.max(selEnd + 1, idx);
                    const insideVal = snapshot[insideIdx] ?? editedDense[idx];
                    const outsideVal = snapshot[outsideIdx] ?? editedDense[idx];
                    const smoothed = insideVal + (outsideVal - insideVal) * t;
                    editedDense[idx] = snapshot[idx] + (smoothed - snapshot[idx]) * changeFactor;
                }
            }
        }
    }
    return editedDense;
}
