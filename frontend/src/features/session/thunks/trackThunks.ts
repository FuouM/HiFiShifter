import { createAsyncThunk } from "@reduxjs/toolkit";
import { webApi } from "../../../services/webviewApi";
import type { SessionRoot } from "../selectors/sessionRoot";
import { selectSelectedClipId } from "../selectors/selection";

export const setTrackStateRemote = createAsyncThunk(
    "session/setTrackStateRemote",
    async (payload: {
        trackId: string;
        muted?: boolean;
        solo?: boolean;
        volume?: number;
        composeEnabled?: boolean;
        pitchAnalysisAlgo?: string;
        color?: string;
        name?: string;
        previewGestureId?: string;
    }) => {
        return webApi.setTrackState(payload);
    },
);

export const removeSelectedClipRemote = createAsyncThunk(
    "session/removeSelectedClipRemote",
    async (_, { getState, rejectWithValue }) => {
        const state = getState() as SessionRoot;
        const selectedClipId = selectSelectedClipId(state);
        if (!selectedClipId) {
            return rejectWithValue("no_selected_clip");
        }
        return webApi.removeClip(selectedClipId);
    },
);
