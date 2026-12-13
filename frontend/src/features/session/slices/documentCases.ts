// Thunk lifecycle cases that write only the document slice (registered as its extraReducers).
import type { ActionReducerMapBuilder } from "@reduxjs/toolkit";
import type { GridSize } from "../sessionTypes";
import {
    setProjectSaveUndoHistoryRemote,
    setProjectStretchSettingsRemote,
    setProjectTimelineSettingsRemote,
} from "../thunks/projectThunks";
import { clampDenominator, TEMPO_DENOMINATORS } from "../../../utils/tempoMap";
import { clamp, applyOptimisticTrackState } from "../sessionSlice/helpersCore";
import { VALID_GRID_SIZES } from "../sessionSlice/settings";
import type { StretchAlgorithmOption } from "../sessionSlice/types";
import { analyzeSilenceRemote } from "../thunks/timelineThunks";
import { setTrackStateRemote } from "../thunks/trackThunks";
import type { DocumentState } from "./documentSlice";

export function registerDocumentCases(builder: ActionReducerMapBuilder<DocumentState>) {
    builder
        .addCase(setProjectSaveUndoHistoryRemote.fulfilled, (state, action) => {
            const payload = action.payload as {
                ok?: boolean;
                project?: { save_undo_history?: boolean; dirty?: boolean };
            };
            if (!payload.ok || !payload.project) return;
            if (payload.project.save_undo_history != null) {
                state.project.saveUndoHistory = Boolean(payload.project.save_undo_history);
            }
            if (payload.project.dirty != null) {
                state.project.dirty = Boolean(payload.project.dirty);
            }
        })
        .addCase(setProjectTimelineSettingsRemote.fulfilled, (state, action) => {
            const payload = action.payload as {
                ok?: boolean;
                project?: {
                    beats_per_bar?: number;
                    time_signature_denominator?: number;
                    grid_size?: string;
                    dirty?: boolean;
                };
            };
            if (!payload.ok) {
                return;
            }
            const beats = clamp(Number(payload.project?.beats_per_bar ?? state.beats), 1, 32);
            const denominator = (TEMPO_DENOMINATORS as readonly number[]).includes(
                Number(payload.project?.time_signature_denominator),
            )
                ? Number(payload.project?.time_signature_denominator)
                : clampDenominator(state.project.timeSignatureDenominator);
            const gridRaw = String(payload.project?.grid_size ?? state.grid);
            const valid = VALID_GRID_SIZES.has(gridRaw as GridSize);
            const grid = (valid ? gridRaw : "1/4") as GridSize;

            state.beats = beats;
            state.grid = grid;
            state.project.beatsPerBar = beats;
            state.project.timeSignatureDenominator = denominator;
            state.project.gridSize = grid;
            if (typeof payload.project?.dirty === "boolean") {
                state.project.dirty = payload.project.dirty;
            }
        })
        .addCase(setProjectStretchSettingsRemote.fulfilled, (state, action) => {
            const payload = action.payload as {
                ok?: boolean;
                project?: {
                    stretch_algorithm_override?: StretchAlgorithmOption | null;
                    hifigan_mel_stretch_override?: boolean | null;
                    dirty?: boolean;
                };
            };
            if (!payload.ok) {
                return;
            }
            if (payload.project?.stretch_algorithm_override !== undefined) {
                state.project.stretchAlgorithmOverride =
                    payload.project.stretch_algorithm_override ?? null;
            }
            if (payload.project?.hifigan_mel_stretch_override !== undefined) {
                state.project.hifiganMelStretchOverride =
                    payload.project.hifigan_mel_stretch_override ?? null;
            }
            if (typeof payload.project?.dirty === "boolean") {
                state.project.dirty = payload.project.dirty;
            }
        })
        .addCase(analyzeSilenceRemote.pending, (state, action) => {
            state._silencePreviewRequestId = action.meta.requestId;
        })
        .addCase(analyzeSilenceRemote.rejected, (state, action) => {
            // 失败：与最新请求匹配时清掉过期预览（旧参数的区域不能再
            // 停留在覆盖层上误导用户）；非最新请求直接忽略。
            if (state._silencePreviewRequestId !== action.meta.requestId) {
                return;
            }
            state._silencePreviewRequestId = null;
            state.silencePreviewSegments = null;
        })
        .addCase(analyzeSilenceRemote.fulfilled, (state, action) => {
            // 乱序守卫：只采纳最近一次预览请求（防抖后旧响应覆盖新参数结果）。
            if (state._silencePreviewRequestId !== action.meta.requestId) {
                return;
            }
            state._silencePreviewRequestId = null;
            const map: Record<string, Array<[number, number]>> = {};
            for (const report of action.payload.reports) {
                if (report.ok && report.regions.length > 0) {
                    map[report.clipId] = report.regions.map(
                        (g) => [g.startSec, g.endSec] as [number, number],
                    );
                }
            }
            state.silencePreviewSegments = map;
        })
        .addCase(setTrackStateRemote.pending, (state, action) => {
            applyOptimisticTrackState(state, action.meta.arg);
        });
}
