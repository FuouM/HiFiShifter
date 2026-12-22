/**
 * Selection hand-off after an import completes.
 * Keeps an existing valid selected clip as the parameter editor's anchor.
 * Design notes: docs/frontend/features/session/sessionSlice/importSelection.md
 */
export interface ImportSelectionState {
    selectedClipId: string | null;
    multiSelectedClipIds: string[];
    multiSelectionIntentional: boolean;
}

export function applyImportSelection(
    state: ImportSelectionState,
    newClipIds: readonly string[],
): void {
    if (newClipIds.length === 0) return;
    state.multiSelectedClipIds = [...newClipIds];
    state.multiSelectionIntentional = false;
    if (state.selectedClipId === null) {
        state.selectedClipId = newClipIds[0] ?? null;
    }
}
