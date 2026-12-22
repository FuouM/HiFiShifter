// Thunk lifecycle cases that write only the selection slice (registered as its extraReducers).
import type { TimelineState } from "../../../types/api";
import type { ActionReducerMapBuilder } from "@reduxjs/toolkit";
import { selectClipRemote, selectTrackRemote } from "../thunks/timelineThunks";
import type { SelectionState } from "./selectionSlice";

export function registerSelectionCases(builder: ActionReducerMapBuilder<SelectionState>) {
    builder
        .addCase(selectClipRemote.fulfilled, (state, action) => {
            const payload = action.payload as {
                ok?: boolean;
                __preserveTrackFocus?: boolean;
            } & TimelineState;
            if (!payload.ok) {
                return;
            }
            const currentSelectedTrackId = state.selectedTrackId;
            state.selectedClipId = payload.selected_clip_id;
            if (payload.__preserveTrackFocus) {
                state.selectedTrackId = currentSelectedTrackId;
            } else if (payload.selected_track_id !== undefined) {
                state.selectedTrackId = payload.selected_track_id;
            }
        })
        .addCase(selectTrackRemote.pending, (state, action) => {
            state.selectedTrackId =
                typeof action.meta.arg === "string" ? action.meta.arg : action.meta.arg.trackId;
            // 换轨手势（轨道头 / 时间轴行 / 键盘）即参数编辑器重定向：
            // 剪贴板上下文记为参数侧。
            //
            // 特殊说明：换轨**不**恢复后端记住的 `selected_clip_id`——所有
            // `selectTrackRemote` 调用点都传 `{ applySelectedClip: false }`
            // （见 fulfilled 分支的闸门）。后端的选中记忆是全工程唯一的、
            // 不是每轨一份，因此"恢复该轨道记住的 Clip"并非真实语义。
            state.selectionContext = "param";
        });
}
