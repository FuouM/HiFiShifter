/** Project document state: tracks, clips, tempo, project metadata and per-clip analysis caches. Every read of these session fields goes through here. */
import type { SessionRoot } from "./sessionRoot";

export const selectBpm = (state: SessionRoot) => state.session.bpm;
export const selectBeats = (state: SessionRoot) => state.session.beats;
export const selectGrid = (state: SessionRoot) => state.session.grid;
export const selectProjectSec = (state: SessionRoot) => state.session.projectSec;
export const selectTempoMap = (state: SessionRoot) => state.session.tempoMap;
export const selectTracks = (state: SessionRoot) => state.session.tracks;
export const selectClips = (state: SessionRoot) => state.session.clips;
export const selectTrackMeters = (state: SessionRoot) => state.session.trackMeters;
export const selectClipPitchRanges = (state: SessionRoot) => state.session.clipPitchRanges;
export const selectClipPitchCurves = (state: SessionRoot) => state.session.clipPitchCurves;
export const selectClipFormantStatus = (state: SessionRoot) => state.session.clipFormantStatus;
export const selectClipFormantAnalysis = (state: SessionRoot) => state.session.clipFormantAnalysis;
export const selectDisabledGroupIds = (state: SessionRoot) => state.session.disabledGroupIds;
export const selectSelectedTrackSummary = (state: SessionRoot) =>
    state.session.selectedTrackSummary;
export const selectProject = (state: SessionRoot) => state.session.project;
export const selectHostAudio = (state: SessionRoot) => state.session.hostAudio;
export const selectAudioPath = (state: SessionRoot) => state.session.audioPath;
export const selectOutputPath = (state: SessionRoot) => state.session.outputPath;
export const selectPendingImports = (state: SessionRoot) => state.session.pendingImports;
export const selectSilencePreviewSegments = (state: SessionRoot) =>
    state.session.silencePreviewSegments;
export const selectSilencePreviewRequestId = (state: SessionRoot) =>
    state.session._silencePreviewRequestId;
