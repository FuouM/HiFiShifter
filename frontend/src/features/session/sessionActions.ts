// Synchronous actions that write more than one state slice (or decide from another slice's
// fields). The session coordinator (`./coordinator.ts`) handles them; no slice reducer does.
// The type strings keep their historical `session/` prefix.
import { createAction } from "@reduxjs/toolkit";
import type { TimelineState } from "../../types/api";
import type { PendingImportRecord } from "./sessionSlice/types";
import type { ClipSyllableAnalysisPayload } from "./sessionSlice/syllableMetadata";

/** Ends a continuous interaction; at depth 0 the deferred timeline snapshot lands. */
export const endInteraction = createAction("session/endInteraction");
/** Ends a gesture session; at depth 0 the deferred timeline snapshot lands. */
export const endGesture = createAction("session/endGesture");
/** Applies a full backend timeline snapshot (e.g. a recording import). */
export const applyTimelinePayload = createAction<TimelineState>("session/applyTimelinePayload");
/**
 * Applies a scoped timeline payload from a MIDI write-back / materialization. Keeps the
 * timeline selection and the playhead (an editor-internal action).
 */
export const applyMidiEditPayload = createAction<unknown>("session/applyMidiEditPayload");
/**
 * Applies the scoped payload of an explicit "new MIDI clip": adopts the backend selection,
 * keeps the playhead.
 */
export const applyMidiCreatePayload = createAction<unknown>("session/applyMidiCreatePayload");
/** Marks the project dirty and bumps the params epoch. */
export const checkpointHistory = createAction("session/checkpointHistory");
export const importPendingAdded = createAction<PendingImportRecord>("session/importPendingAdded");
export const importReady = createAction<{ item?: string; clipId?: string }>("session/importReady");
export const setClipPitchData = createAction<{
    clipId: string;
    curveStartSec: number;
    sourceWindowSec?: [number, number];
    midiCurve: number[];
    framePeriodMs: number;
    geometryKey?: number;
    emitSeq?: number;
}>("session/setClipPitchData");
export const setClipPlaybackRate = createAction<{ clipId: string; clipPlaybackRate: number }>(
    "session/setClipPlaybackRate",
);
export const setClipSourceRange = createAction<{
    clipId: string;
    sourceStartSec?: number;
    sourceEndSec?: number;
}>("session/setClipSourceRange");
export const setSelectedClip = createAction<string | null>("session/setSelectedClip");
export const toggleVisibleReferenceRootTrackId = createAction<string>(
    "session/toggleVisibleReferenceRootTrackId",
);
export const applyClipSyllableAnalysis = createAction<ClipSyllableAnalysisPayload>(
    "session/applyClipSyllableAnalysis",
);
