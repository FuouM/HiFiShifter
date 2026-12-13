/** Track, clip and parameter selection. Every read of these session fields goes through here. */
import { selectClips } from "./document";
import { createFieldBundleSelector, type SessionRoot } from "./sessionRoot";

export const selectSelectedTrackId = (state: SessionRoot) => state.session.selectedTrackId;
export const selectSelectedClipId = (state: SessionRoot) => state.session.selectedClipId;
export const selectMultiSelectedClipIds = (state: SessionRoot) =>
    state.session.multiSelectedClipIds;
export const selectMultiSelectionIntentional = (state: SessionRoot) =>
    state.session.multiSelectionIntentional;
export const selectParamSelectionActive = (state: SessionRoot) =>
    state.session.paramSelectionActive;
export const selectSelectionContext = (state: SessionRoot) => state.session.selectionContext;
export const selectPendingParamSelectionRestore = (state: SessionRoot) =>
    state.session.pendingParamSelectionRestore;
export const selectParamSelectionRestoreSeq = (state: SessionRoot) =>
    state.session._paramSelectionRestoreSeq;

/** The clips together with the clip selection that refers to them. */
export const selectClipSelection = createFieldBundleSelector({
    clips: selectClips,
    selectedClipId: selectSelectedClipId,
    multiSelectedClipIds: selectMultiSelectedClipIds,
});
