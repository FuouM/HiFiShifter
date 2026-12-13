/** Edit pipeline bookkeeping: params epoch, timeline revision, interaction locks and undo history. Every read of these session fields goes through here. */
import type { SessionRoot } from "./sessionRoot";

export const selectParamsEpoch = (state: SessionRoot) => state.session.paramsEpoch;
export const selectTimelineRevision = (state: SessionRoot) => state.session.timelineRevision;
export const selectInteractionLockCount = (state: SessionRoot) =>
    state.session._interactionLockCount;
export const selectPluginTimelineEpoch = (state: SessionRoot) => state.session._pluginTimelineEpoch;
export const selectPluginTimelineFetchEpochs = (state: SessionRoot) =>
    state.session._pluginTimelineFetchEpochs;
export const selectPluginClipEditRequests = (state: SessionRoot) =>
    state.session._pluginClipEditRequests;
export const selectGestureDepth = (state: SessionRoot) => state.session._gestureDepth;
export const selectGestureKind = (state: SessionRoot) => state.session._gestureKind;
export const selectGestureBaseRevision = (state: SessionRoot) => state.session._gestureBaseRevision;
export const selectDeferredSnapshot = (state: SessionRoot) => state.session._deferredSnapshot;
export const selectLatestEditRequestId = (state: SessionRoot) => state.session._latestEditRequestId;
export const selectLatestHistoryOpRequestId = (state: SessionRoot) =>
    state.session._latestHistoryOpRequestId;
export const selectHistoryUndoDepth = (state: SessionRoot) => state.session.historyUndoDepth;
export const selectHistoryRedoDepth = (state: SessionRoot) => state.session.historyRedoDepth;
export const selectHistoryRecords = (state: SessionRoot) => state.session.historyRecords;
