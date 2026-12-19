/**
 * Pitch / child-offset snapping of a drawn value (snap state XOR the toggle
 * modifier, scale-aware via the tempo map, with a cents tolerance).
 */

import type { ParamName, ParamViewSegment } from "../types";
import { snapToScale, snapToSemitone, type ScaleLike } from "../../../../utils/musicalScales";
import {
    isChildPitchOffsetCentsParam,
    isChildPitchOffsetDegreesParam,
    snapChildPitchOffsetValue,
} from "../childPitchOffsetParams";

/** Snap settings the hook passes in; `paramView` supplies the frame period. */
export interface DrawValueSnapOptions {
    readonly pitchSnapEnabled: boolean | undefined;
    readonly pitchSnapUnit: "semitone" | "scale" | "midi_note" | undefined;
    readonly projectScale: ScaleLike | undefined;
    readonly scaleAtSec: ((sec: number) => ScaleLike | undefined) | undefined;
    readonly pitchSnapToleranceCents: number | undefined;
    /** MIDI 音符吸附：给定工程秒与当前值，返回吸附后的音高（null = 不吸附）。 */
    readonly midiSnapPitchAtSec:
        ((sec: number, value: number, toleranceSemitone: number) => number | null) | undefined;
    readonly editParam: ParamName;
    readonly paramView: ParamViewSegment | null;
}

/** Apply pitch snap to a drawn value when editParam is "pitch" and snap is enabled.
 *  When snapToggleHeld=true, the snap state is toggled (XOR with pitchSnapEnabled). */
export function snapDrawValue(
    v: number,
    snapToggleHeld: boolean,
    frame: number | undefined,
    options: DrawValueSnapOptions,
): number {
    const {
        pitchSnapEnabled,
        pitchSnapUnit,
        projectScale,
        scaleAtSec,
        pitchSnapToleranceCents,
        midiSnapPitchAtSec,
        editParam,
        paramView,
    } = options;
    const effective = snapToggleHeld ? !pitchSnapEnabled : pitchSnapEnabled;
    if (!effective) return v;

    if (isChildPitchOffsetCentsParam(editParam) || isChildPitchOffsetDegreesParam(editParam)) {
        return snapChildPitchOffsetValue(editParam, v);
    }

    if (editParam !== "pitch") return v;
    const toleranceSemitone = Math.max(0, Number(pitchSnapToleranceCents ?? 0) / 100);
    const framePeriodMs = paramView?.framePeriodMs;
    if (
        pitchSnapUnit === "midi_note" &&
        frame != null &&
        framePeriodMs != null &&
        midiSnapPitchAtSec
    ) {
        const snapped = midiSnapPitchAtSec((frame * framePeriodMs) / 1000, v, toleranceSemitone);
        return snapped == null ? v : snapped;
    }
    // Tempo Map 感知：优先按帧时刻解析生效音阶。
    const effectiveScale =
        pitchSnapUnit === "scale"
            ? frame != null && framePeriodMs != null
                ? (scaleAtSec?.((frame * framePeriodMs) / 1000) ?? projectScale)
                : projectScale
            : undefined;
    const snapped =
        pitchSnapUnit === "scale" && effectiveScale
            ? snapToScale(v, effectiveScale)
            : snapToSemitone(v);
    if (Math.abs(v - snapped) <= toleranceSemitone) {
        return v;
    }
    return snapped + (v - snapped > 0 ? 1 : -1) * toleranceSemitone;
}
