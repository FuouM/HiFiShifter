/**
 * Curve preparation for "normalize block pitch": read each logical frame range of a
 * pitch block at full resolution and shift it to the nearest semitone, keeping only the
 * ranges whose values change. Curve reads are injected so the function is testable.
 */
import { normalizePitchToNearestSemitone } from "../paramBlockPitch";

/** One logical frame range of a block (see `paramBlockLogicalFrameRanges`). */
export type PitchNormalizeRange = { readonly startFrame: number; readonly frameCount: number };

/** One rewritten curve window. */
export type PitchNormalizeSegment = { startFrame: number; values: number[] };

/**
 * Builds the curve patch of a pitch normalization.
 *
 * @param input.modeCenter The block's average pitch; `null` means "take the first voiced
 *   frame of the first range read".
 * @param input.fetchCurve Reads the full-resolution curve of `[startFrame, endFrame]`.
 */
export async function preparePitchNormalizeSegments(input: {
    readonly ranges: readonly PitchNormalizeRange[];
    readonly modeCenter: number | null;
    readonly fetchCurve: (
        startFrame: number,
        endFrame: number,
    ) => Promise<{ readonly startFrame: number; readonly values: number[] }>;
}): Promise<PitchNormalizeSegment[]> {
    const segments: PitchNormalizeSegment[] = [];
    let modeCenter = input.modeCenter;
    for (const range of input.ranges) {
        const startFrame = Math.max(0, range.startFrame);
        const endFrame = Math.max(startFrame, range.startFrame + range.frameCount - 1);
        const curve = await input.fetchCurve(startFrame, endFrame);
        if (modeCenter === null && curve.values.length > 0) {
            modeCenter = curve.values.find((value) => value > 0) ?? null;
        }
        const normalized = normalizePitchToNearestSemitone({
            values: curve.values,
            modeCenter,
        });
        if (normalized.every((value, index) => value === curve.values[index])) continue;
        segments.push({ startFrame: curve.startFrame, values: normalized });
    }
    return segments;
}
