/**
 * Root-level reducer for cross-slice transactions.
 *
 * An action whose case writes more than one session-derived slice, or decides from another
 * slice's fields, is handled here and nowhere else. The app reducer runs it after the
 * combined slice reducers. Each case gets one immer draft object whose members are the
 * slice drafts (`state.document.clips`, `state.editPipeline.timelineRevision`, ...); only
 * the slices a case touched get a new identity, the rest of the root keeps its references.
 *
 * Action types matched by the coordinator's matchers (plugin edit epochs, in-flight
 * imports) keep all their cases here too, so that an action type is handled by slice
 * reducers or by the coordinator, never both. Single-slice cases of other thunks live in
 * `slices/*Cases.ts`, registered as their slice's `extraReducers`.
 */
import { createReducer, type Action } from "@reduxjs/toolkit";
import type { DocumentState } from "./slices/documentSlice";
import type { SelectionState } from "./slices/selectionSlice";
import type { TransportState } from "./slices/transportSlice";
import type { EditPipelineState } from "./slices/editPipelineSlice";
import type { JobsState } from "./slices/jobsSlice";
import type { PresetsState } from "./slices/presetsSlice";
import type { TimelinePrefsState } from "./slices/timelinePrefsSlice";
import type { ParamEditorPrefsState } from "./slices/paramEditorPrefsSlice";
import type { AppPrefsState } from "./slices/appPrefsSlice";
import type { FileBrowserState } from "../fileBrowser/fileBrowserSlice";
import { registerRuntime } from "./sessionSlice/extraReducers/runtime";
import { registerAudio } from "./sessionSlice/extraReducers/audio";
import { registerTransport } from "./sessionSlice/extraReducers/transport";
import { registerHistory } from "./sessionSlice/extraReducers/history";
import { registerProject } from "./sessionSlice/extraReducers/project";
import { registerTimelineEdits } from "./sessionSlice/extraReducers/timelineEdits";
import { registerClipState } from "./sessionSlice/extraReducers/clipState";
import { registerTrack } from "./sessionSlice/extraReducers/track";
import { registerSessionActions } from "./sessionSlice/extraReducers/sessionActions";
import { registerMatchers } from "./sessionSlice/extraReducers/matchers";

/** The slices a coordinator case may read and write, keyed by their root-state key. */
export interface SessionDrafts {
    document: DocumentState;
    selection: SelectionState;
    transport: TransportState;
    editPipeline: EditPipelineState;
    jobs: JobsState;
    presets: PresetsState;
    timelinePrefs: TimelinePrefsState;
    paramEditorPrefs: ParamEditorPrefsState;
    appPrefs: AppPrefsState;
    fileBrowser: FileBrowserState;
}

function pickDrafts(root: SessionDrafts): SessionDrafts {
    return {
        document: root.document,
        selection: root.selection,
        transport: root.transport,
        editPipeline: root.editPipeline,
        jobs: root.jobs,
        presets: root.presets,
        timelinePrefs: root.timelinePrefs,
        paramEditorPrefs: root.paramEditorPrefs,
        appPrefs: root.appPrefs,
        fileBrowser: root.fileBrowser,
    };
}

const coordinatorReducer = createReducer({} as SessionDrafts, (builder) => {
    registerRuntime(builder);
    registerAudio(builder);
    registerTransport(builder);
    registerHistory(builder);
    registerProject(builder);
    registerTimelineEdits(builder);
    registerClipState(builder);
    registerTrack(builder);
    registerSessionActions(builder);
    // RTK requires every `addMatcher` after the last `addCase`.
    registerMatchers(builder);
});

/**
 * Runs the cross-slice cases for `action` over `root`'s session slices. Returns `root`
 * itself when no case changed anything, otherwise a shallow copy with only the changed
 * slices replaced.
 */
export function coordinateSession<R extends SessionDrafts>(root: R, action: Action): R {
    const drafts = pickDrafts(root);
    const next = coordinatorReducer(drafts, action);
    return next === drafts ? root : { ...root, ...next };
}
