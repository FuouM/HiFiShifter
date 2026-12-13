/**
 * Tempo Map utilities: a time-anchored model (change points anchored at absolute seconds with BPM, time signature, key signature).
 * Musical time is derived entirely from the Tempo Map; editing change points moves no audio.
 * Design notes: docs/frontend/utils/tempoMap.md
 */

export type {
    TempoMapScaleData,
    TempoTimeSignature,
    TempoPoint,
    TempoMap,
    BarBeat,
    TempoAtSec,
    TempoGridLine,
} from "./tempoMap/types.ts";
export {
    TEMPO_BPM_MIN,
    TEMPO_BPM_MAX,
    TEMPO_NUMERATOR_MAX,
    TEMPO_DENOMINATORS,
    createTempoPointId,
    clampBpm,
    isSameTempoMap,
    clampNumerator,
    clampDenominator,
    isTempoMapEmpty,
    beatsPerBarOf,
    makeTimeSignature,
    normalizeTimeSignature,
    formatTempoBpm,
    applyWheelToTempoText,
    formatTimeSignature,
    normalizeTempoMap,
    normalizeScaleData,
    fromBackendTempoMap,
    toBackendTempoMap,
    scaleDataToScaleLike,
    scaleLikeToScaleData,
} from "./tempoMap/core.ts";
export {
    pointIndexAtSec,
    DEFAULT_TIME_SIGNATURE,
    effectiveTimeSignatures,
    effectiveTimeSignatureAt,
    tempoAtSec,
    pointAtSec,
    effectiveScaleAtSec,
    previousScaleAtSec,
    scaleChangesInRange,
    tempoMapScaleSignature,
} from "./tempoMap/query.ts";
export type { TempoMapBeatCache } from "./tempoMap/beats.ts";
export {
    buildBeatCache,
    secToBeat,
    beatToSec,
    beatToBarBeat,
    barBeatAtSec,
} from "./tempoMap/beats.ts";
export {
    snapSecToTempoGrid,
    buildTempoGridLines,
    buildTempoGridLineXsForViewport,
} from "./tempoMap/grid.ts";
export {
    insertTempoPoint,
    updateTempoPoint,
    clampTempoPointSec,
    removeTempoPoint,
    createTempoPointAt,
} from "./tempoMap/edit.ts";
export type { TempoFloatingLabelState, TempoSegment } from "./tempoMap/display.ts";
export {
    tempoPointFlagLabel,
    tempoPointScaleShortLabel,
    tempoFlagLabelWidthPx,
    computeTempoFloatingLabelState,
    tempoPointHitTest,
    parseTempoPointText,
    tempoMapSegments,
    buildScaleSegments,
    scaleLikeEquals,
} from "./tempoMap/display.ts";
