/** Background job status: busy flag, status text, errors and job-result dialogs. Every read of these session fields goes through here. */
import type { SessionRoot } from "./sessionRoot";

export const selectBusy = (state: SessionRoot) => state.jobs.busy;
export const selectStatus = (state: SessionRoot) => state.jobs.status;
export const selectStatusDetail = (state: SessionRoot) => state.jobs.statusDetail;
export const selectError = (state: SessionRoot) => state.jobs.error;
export const selectLastResult = (state: SessionRoot) => state.jobs.lastResult;
export const selectImportInFlight = (state: SessionRoot) => state.jobs.importInFlight;
export const selectVocalShifterSkippedFilesDialog = (state: SessionRoot) =>
    state.jobs.vocalShifterSkippedFilesDialog;
export const selectReaperSkippedFilesDialog = (state: SessionRoot) =>
    state.jobs.reaperSkippedFilesDialog;
export const selectSaveVersionConflictDialog = (state: SessionRoot) =>
    state.jobs.saveVersionConflictDialog;
