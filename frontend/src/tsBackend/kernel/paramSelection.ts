/**
 * Port of `editor::selection::ParamSelectionWindow`: the parameter editor's (multi-range)
 * selection as a paste constraint. Data aligns to the start of the first range and only frames
 * inside some range are written; gaps keep their values.
 */

/** `SelectionFrameRange` (camelCase on the wire). */
export interface SelectionFrameRange {
    startFrame: number;
    frameCount: number;
}

/** `usize::MAX`: the end of a legacy window without a frame budget. */
const UNBOUNDED = Number.POSITIVE_INFINITY;

export class ParamSelectionWindow {
    readonly origin: number | null;
    /** Writable intervals [start, end): ascending, disjoint, touching ones merged. */
    readonly ranges: ReadonlyArray<readonly [number, number]>;

    /**
     * Built from the ranges; without them from the legacy single window (start and an optional
     * frame budget). A frame count counts as at least 1, as the frontend clamps it.
     */
    constructor(
        selectionRanges: readonly SelectionFrameRange[] | null,
        selectionStartFrame: number | null,
        selectionMaxFrames: number | null,
    ) {
        const ranges: [number, number][] = [];
        if (selectionRanges !== null) {
            for (const r of selectionRanges)
                ranges.push([r.startFrame, r.startFrame + Math.max(r.frameCount, 1)]);
        } else if (selectionStartFrame !== null) {
            const end =
                selectionMaxFrames === null
                    ? UNBOUNDED
                    : selectionStartFrame + Math.max(selectionMaxFrames, 1);
            ranges.push([selectionStartFrame, end]);
        }
        ranges.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
        const merged: [number, number][] = [];
        for (const [start, end] of ranges) {
            const last = merged.at(-1);
            if (last !== undefined && start <= last[1]) {
                if (end > last[1]) last[1] = end;
            } else merged.push([start, end]);
        }
        this.origin = merged[0]?.[0] ?? null;
        this.ranges = merged;
    }

    /** Whether the frame may be written (always, without a selection). */
    allows(idx: number): boolean {
        if (this.ranges.length === 0) return true;
        return this.ranges.some(([start, end]) => idx >= start && idx < end);
    }
}
