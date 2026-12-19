/** Edit pipeline bookkeeping: params epoch, timeline revision, interaction locks and undo history. Every read of these session fields goes through here. */
import type { SessionRoot } from "./sessionRoot";

export const selectParamsEpoch = (state: SessionRoot) => state.editPipeline.paramsEpoch;
export const selectTimelineRevision = (state: SessionRoot) => state.editPipeline.timelineRevision;
export const selectInteractionLockCount = (state: SessionRoot) =>
    state.editPipeline._interactionLockCount;
export const selectPluginTimelineEpoch = (state: SessionRoot) =>
    state.editPipeline._pluginTimelineEpoch;
export const selectPluginTimelineFetchEpochs = (state: SessionRoot) =>
    state.editPipeline._pluginTimelineFetchEpochs;
export const selectPluginClipEditRequests = (state: SessionRoot) =>
    state.editPipeline._pluginClipEditRequests;
export const selectGestureDepth = (state: SessionRoot) => state.editPipeline._gestureDepth;
export const selectGestureKind = (state: SessionRoot) => state.editPipeline._gestureKind;
export const selectGestureBaseRevision = (state: SessionRoot) =>
    state.editPipeline._gestureBaseRevision;
export const selectDeferredSnapshot = (state: SessionRoot) => state.editPipeline._deferredSnapshot;
export const selectLatestEditRequestId = (state: SessionRoot) =>
    state.editPipeline._latestEditRequestId;
export const selectLatestHistoryOpRequestId = (state: SessionRoot) =>
    state.editPipeline._latestHistoryOpRequestId;
export const selectHistoryUndoDepth = (state: SessionRoot) => state.editPipeline.historyUndoDepth;
export const selectHistoryRedoDepth = (state: SessionRoot) => state.editPipeline.historyRedoDepth;
export const selectHistoryRecords = (state: SessionRoot) => state.editPipeline.historyRecords;
export const selectHistoryRevision = (state: SessionRoot) => state.editPipeline.historyRevision;
export const selectLastParamsRevision = (state: SessionRoot) =>
    state.editPipeline.lastParamsRevision;
export const selectGestureOpenedAtMs = (state: SessionRoot) =>
    state.editPipeline._gestureOpenedAtMs;
export const selectGestureAbortReason = (state: SessionRoot) =>
    state.editPipeline._gestureAbortReason;
