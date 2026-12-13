// Thunk lifecycle cases that write only the editPipeline slice (registered as its extraReducers).
import type { ActionReducerMapBuilder } from "@reduxjs/toolkit";
import {
    convertClipsToPitchReferenceRemote,
    updatePitchReferenceRemote,
    packClipsIntoTakesRemote,
    explodeClipTakesRemote,
    duplicateClipTakeRemote,
    removeClipTakeRemote,
    renameClipTakeRemote,
    addClipTakeFromMediaRemote,
    replaceClipSourceRemote,
    replaceMidiClipDataRemote,
    addClipOnTrack,
    createClipsRemote,
    removeSilenceRemote,
    glueClipsRemote,
    groupClipsRemote,
    ungroupClipsRemote,
    toggleGroupDisabledRemote,
    closeTrackGapsRemote,
    setProjectLengthRemote,
} from "../thunks/timelineThunks";
import { isPluginMode } from "../../../services/hostCapabilities";
import { newProjectRemote } from "../thunks/projectThunks";
import { fetchTimeline } from "../thunks/transportThunks";
import { removeSelectedClipRemote } from "../thunks/trackThunks";
import type { EditPipelineState } from "./editPipelineSlice";

export function registerEditPipelineCases(builder: ActionReducerMapBuilder<EditPipelineState>) {
    builder
        .addCase(convertClipsToPitchReferenceRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(updatePitchReferenceRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(packClipsIntoTakesRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(explodeClipTakesRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(duplicateClipTakeRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(removeClipTakeRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(renameClipTakeRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(addClipTakeFromMediaRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(replaceClipSourceRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(replaceMidiClipDataRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(fetchTimeline.pending, (state, action) => {
            if (isPluginMode())
                state._pluginTimelineFetchEpochs[action.meta.requestId] =
                    state._pluginTimelineEpoch;
        })
        .addCase(fetchTimeline.rejected, (state, action) => {
            delete state._pluginTimelineFetchEpochs[action.meta.requestId];
        })
        .addCase(newProjectRemote.pending, (state) => {
            // 新建工程为权威替换：作废一切在途编辑响应。
            state._latestEditRequestId = null;
        })
        .addCase(addClipOnTrack.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(createClipsRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(removeSelectedClipRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(closeTrackGapsRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(removeSilenceRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(glueClipsRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(groupClipsRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(ungroupClipsRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(toggleGroupDisabledRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        })
        .addCase(setProjectLengthRemote.pending, (state, action) => {
            state._latestEditRequestId = action.meta.requestId;
        });
}
