/** Track, clip and parameter selection. Every read of these session fields goes through here. */
import { selectClips } from "./document";
import { createFieldBundleSelector, type SessionRoot } from "./sessionRoot";

export const selectSelectedTrackId = (state: SessionRoot) => state.selection.selectedTrackId;
export const selectSelectedClipId = (state: SessionRoot) => state.selection.selectedClipId;
export const selectMultiSelectedClipIds = (state: SessionRoot) =>
    state.selection.multiSelectedClipIds;
export const selectMultiSelectionIntentional = (state: SessionRoot) =>
    state.selection.multiSelectionIntentional;
export const selectParamSelectionActive = (state: SessionRoot) =>
    state.selection.paramSelectionActive;
export const selectSelectionContext = (state: SessionRoot) => state.selection.selectionContext;
export const selectPendingParamSelectionRestore = (state: SessionRoot) =>
    state.selection.pendingParamSelectionRestore;
export const selectParamSelectionRestoreSeq = (state: SessionRoot) =>
    state.selection._paramSelectionRestoreSeq;

/** The clips together with the clip selection that refers to them. */
export const selectClipSelection = createFieldBundleSelector({
    clips: selectClips,
    selectedClipId: selectSelectedClipId,
    multiSelectedClipIds: selectMultiSelectedClipIds,
});

/** The clip selection snapshot (`ids` + `primaryId` + `intentional`), the single source of truth. */
export const selectClipSelectionSnapshot = (state: SessionRoot) => state.selection.clipSelection;
export const selectClipSelectionIds = (state: SessionRoot) => state.selection.clipSelection.ids;
export const selectPrimaryClipId = (state: SessionRoot) => state.selection.clipSelection.primaryId;
