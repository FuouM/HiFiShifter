/** Project document state: tracks, clips, tempo, project metadata and per-clip analysis caches. Every read of these session fields goes through here. */
import type { SessionRoot } from "./sessionRoot";

export const selectBpm = (state: SessionRoot) => state.document.bpm;
export const selectBeats = (state: SessionRoot) => state.document.beats;
export const selectGrid = (state: SessionRoot) => state.document.grid;
export const selectProjectSec = (state: SessionRoot) => state.document.projectSec;
export const selectTempoMap = (state: SessionRoot) => state.document.tempoMap;
export const selectTracks = (state: SessionRoot) => state.document.tracks;
export const selectClips = (state: SessionRoot) => state.document.clips;
export const selectTrackMeters = (state: SessionRoot) => state.document.trackMeters;
export const selectClipPitchRanges = (state: SessionRoot) => state.document.clipPitchRanges;
export const selectClipPitchCurves = (state: SessionRoot) => state.document.clipPitchCurves;
export const selectClipFormantStatus = (state: SessionRoot) => state.document.clipFormantStatus;
export const selectClipFormantAnalysis = (state: SessionRoot) => state.document.clipFormantAnalysis;
export const selectDisabledGroupIds = (state: SessionRoot) => state.document.disabledGroupIds;
export const selectSelectedTrackSummary = (state: SessionRoot) =>
    state.document.selectedTrackSummary;
export const selectProject = (state: SessionRoot) => state.document.project;
export const selectHostAudio = (state: SessionRoot) => state.document.hostAudio;
export const selectAudioPath = (state: SessionRoot) => state.document.audioPath;
export const selectOutputPath = (state: SessionRoot) => state.document.outputPath;
export const selectPendingImports = (state: SessionRoot) => state.document.pendingImports;
export const selectSilencePreviewSegments = (state: SessionRoot) =>
    state.document.silencePreviewSegments;
export const selectSilencePreviewRequestId = (state: SessionRoot) =>
    state.document._silencePreviewRequestId;
export const selectMidiEditorBinding = (state: SessionRoot) => state.document.midiEditorBinding;
