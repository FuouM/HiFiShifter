/** Background job status: busy flag, status text, errors and job-result dialogs. Every read of these session fields goes through here. */
import type { SessionRoot } from "./sessionRoot";

export const selectBusy = (state: SessionRoot) => state.session.busy;
export const selectStatus = (state: SessionRoot) => state.session.status;
export const selectStatusDetail = (state: SessionRoot) => state.session.statusDetail;
export const selectError = (state: SessionRoot) => state.session.error;
export const selectLastResult = (state: SessionRoot) => state.session.lastResult;
export const selectImportInFlight = (state: SessionRoot) => state.session.importInFlight;
export const selectVocalShifterSkippedFilesDialog = (state: SessionRoot) =>
    state.session.vocalShifterSkippedFilesDialog;
export const selectReaperSkippedFilesDialog = (state: SessionRoot) =>
    state.session.reaperSkippedFilesDialog;
export const selectSaveVersionConflictDialog = (state: SessionRoot) =>
    state.session.saveVersionConflictDialog;
