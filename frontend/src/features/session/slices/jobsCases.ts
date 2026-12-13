// Thunk lifecycle cases that write only the jobs slice (registered as its extraReducers).
import { loadDefaultModel, loadModel } from "../thunks/modelThunks";
import {
    applyPitchShift,
    exportAudio,
    exportAudioAdvanced,
    exportSeparated,
    pasteVocalShifterClipboard,
    pasteReaperClipboard,
    pickOutputPath,
    processAudio,
    synthesizeAudio,
} from "../thunks/audioThunks";
import { importMidiAsClip } from "../thunks/importThunks";
import { setPending, setRejected } from "../sessionSlice/extraReducers/shared";
import type { ActionReducerMapBuilder } from "@reduxjs/toolkit";
import { scanAndConvertFakeStereoRemote } from "../thunks/timelineThunks";
import {
    openProjectFromDialog,
    openProjectFromPath,
    openProjectFromPathForced,
    pickProjectToImport,
    importProjectFromPath,
    openVocalShifterFromDialog,
    openVocalShifterFromPath,
    openReaperFromDialog,
    openReaperFromPath,
    saveProjectToPathRemote,
    setProjectSaveUndoHistoryRemote,
} from "../thunks/projectThunks";
import { setTempoMapRemote } from "../thunks/tempoMapThunks";
import {
    clearRenderCacheRemote,
    clearWaveformCacheRemote,
    refreshRuntime,
} from "../thunks/runtimeThunks";
import type { JobsState } from "./jobsSlice";
import { playOriginal, stopAudioPlayback } from "../thunks/transportThunks";

export function registerJobsCases(builder: ActionReducerMapBuilder<JobsState>) {
    builder
        .addCase(loadDefaultModel.pending, (state) => setPending(state, "Loading default model..."))
        .addCase(loadDefaultModel.fulfilled, (state, action) => {
            state.busy = false;
            state.lastResult = action.payload;
            state.status = (action.payload as { ok?: boolean }).ok
                ? "Default model loaded"
                : "Load default model failed";
        })
        .addCase(loadDefaultModel.rejected, (state, action) => setRejected(state, action))
        .addCase(loadModel.pending, (state) => setPending(state, "Loading model..."))
        .addCase(loadModel.fulfilled, (state, action) => {
            state.busy = false;
            state.lastResult = action.payload;
            state.status = (action.payload as { ok?: boolean }).ok
                ? "Model loaded"
                : "Load model failed";
        })
        .addCase(loadModel.rejected, (state, action) => setRejected(state, action))
        .addCase(processAudio.pending, (state) => setPending(state, "Processing audio..."))
        .addCase(processAudio.rejected, (state, action) => setRejected(state, action))
        .addCase(importMidiAsClip.pending, (state) => setPending(state, "Importing MIDI clip..."))
        .addCase(importMidiAsClip.rejected, (state, action) => setRejected(state, action))
        .addCase(pickOutputPath.pending, (state) => setPending(state, "Selecting output path..."))
        .addCase(pickOutputPath.rejected, (state, action) => setRejected(state, action))
        .addCase(applyPitchShift.pending, (state) => setPending(state, "Applying pitch shift..."))
        .addCase(applyPitchShift.fulfilled, (state, action) => {
            state.busy = false;
            state.lastResult = action.payload;
            state.status = (action.payload as { ok?: boolean }).ok
                ? "Pitch shift applied"
                : "Pitch shift failed";
        })
        .addCase(applyPitchShift.rejected, (state, action) => setRejected(state, action))
        .addCase(synthesizeAudio.pending, (state) => setPending(state, "Synthesizing..."))
        .addCase(synthesizeAudio.fulfilled, (state, action) => {
            state.busy = false;
            state.lastResult = action.payload;
            state.status = (action.payload as { ok?: boolean }).ok
                ? "Synthesis done"
                : "Synthesis failed";
        })
        .addCase(synthesizeAudio.rejected, (state, action) => setRejected(state, action))
        .addCase(exportAudio.pending, (state) => setPending(state, "Exporting WAV..."))
        .addCase(exportAudio.fulfilled, (state, action) => {
            state.busy = false;
            state.lastResult = action.payload;
            const payload = action.payload as {
                ok?: boolean;
                path?: string;
            };
            if (payload.ok) {
                // 状态栏文本会先匹配 statusKey 前缀 "Export done"，
                // 再把路径附加在后面，用户能看到 "导出完成 — D:\xxx.wav"。
                const suffix = payload.path ? ` — ${payload.path}` : "";
                state.status = `Export done${suffix}`;
            } else {
                state.status = "Export failed";
            }
        })
        .addCase(exportAudio.rejected, (state, action) => setRejected(state, action))
        .addCase(exportSeparated.pending, (state) =>
            setPending(state, "Exporting separated tracks..."),
        )
        .addCase(exportSeparated.fulfilled, (state, action) => {
            state.busy = false;
            state.lastResult = action.payload;
            const payload = action.payload as {
                ok?: boolean;
                count?: number;
                output_dir?: string;
            };
            if (payload.ok) {
                const suffix = payload.output_dir
                    ? ` — ${payload.output_dir} (${payload.count ?? 0} tracks)`
                    : "";
                state.status = `Export separated done${suffix}`;
            } else {
                state.status = "Export separated failed";
            }
        })
        .addCase(exportSeparated.rejected, (state, action) => setRejected(state, action))
        .addCase(exportAudioAdvanced.pending, (state) => setPending(state, "Exporting audio..."))
        .addCase(exportAudioAdvanced.fulfilled, (state, action) => {
            state.busy = false;
            state.lastResult = action.payload;
            const payload = action.payload as {
                ok?: boolean;
                mode?: "project" | "separated";
                path?: string;
                output_dir?: string;
                count?: number;
            };
            if (!payload.ok) {
                state.status =
                    payload.mode === "separated" ? "Export separated failed" : "Export failed";
                return;
            }
            if (payload.mode === "separated") {
                const suffix = payload.output_dir
                    ? ` — ${payload.output_dir} (${payload.count ?? 0} tracks)`
                    : "";
                state.status = `Export separated done${suffix}`;
                return;
            }
            const suffix = payload.path ? ` — ${payload.path}` : "";
            state.status = `Export done${suffix}`;
        })
        .addCase(exportAudioAdvanced.rejected, (state, action) => setRejected(state, action))
        .addCase(pasteVocalShifterClipboard.pending, (state) =>
            setPending(state, "Pasting VocalShifter clipboard data..."),
        )
        .addCase(pasteVocalShifterClipboard.rejected, (state, action) => {
            state.busy = false;
            state.error = (action.payload as string) ?? action.error?.message ?? "Request failed";
            state.status = "Failed";
        })
        .addCase(pasteReaperClipboard.pending, (state) =>
            setPending(state, "Pasting Reaper clipboard data..."),
        )
        .addCase(pasteReaperClipboard.rejected, (state, action) => {
            state.busy = false;
            state.error =
                (action.payload as string) ??
                action.error?.message ??
                "Paste Reaper clipboard failed";
            state.status = "Failed";
        })
        .addCase(scanAndConvertFakeStereoRemote.fulfilled, (state, action) => {
            const payload = action.payload as {
                ok?: boolean;
                scanned?: number;
                converted?: number;
                pending?: number;
                eligibility?: {
                    /** 后端 `snake_case` 序列化：字段名必须逐字一致。 */
                    project_clips?: number;
                    matched_clips?: number;
                    takes_seen?: number;
                    skipped_no_source?: number;
                };
            };
            if (!payload.ok) {
                state.status = "Fake-stereo scan rejected";
                return;
            }
            const scanned = payload.scanned ?? 0;
            const converted = payload.converted ?? 0;
            const pending = payload.pending ?? 0;

            // 一个候选都没有时，**按真实计数**说清为什么。过去这里会猜一个
            // 原因，而计数本身因为字段名不一致恒为 0 —— 于是界面随口断言
            // "选中的音频块在工程里找不到"，一句听起来像用户操作有误、
            // 实际完全虚假的话。
            if (scanned === 0) {
                const eligibility = payload.eligibility ?? {};
                const projectClips = eligibility.project_clips ?? 0;
                const matched = eligibility.matched_clips ?? 0;
                const seen = eligibility.takes_seen ?? 0;
                const noSource = eligibility.skipped_no_source ?? 0;
                if (projectClips === 0) {
                    state.status = "Fake-stereo scan: project has no clips";
                } else if (matched === 0) {
                    state.status = `Fake-stereo scan: range matches no clip (${projectClips} in project)`;
                } else if (seen === 0) {
                    state.status = `Fake-stereo scan: ${matched} clip(s) have no takes`;
                } else if (noSource > 0) {
                    state.status = `Fake-stereo scan: ${noSource} take(s) have no source`;
                } else {
                    state.status = "Fake-stereo scan: nothing to decide";
                }
                return;
            }

            // 后缀在 App.tsx 的 statusText 里解析（`statusKey` 映射 + 双数量
            // 正则）。"unreadable"必须与"已折叠"区分开：前者下次打开会自动
            // 重试，后者永远不会再判。计数一律写成 {converted}/{scanned} 分数，
            // 比逐个念数量短一半。
            const pendingSuffix = pending > 0 ? `, ${pending} unreadable` : "";
            state.status = action.meta.arg.dryRun
                ? `Fake-stereo scan: ${converted}/${scanned} foldable${pendingSuffix}`
                : `Fake-stereo scan: ${converted}/${scanned} folded${pendingSuffix}`;
        })
        .addCase(scanAndConvertFakeStereoRemote.rejected, (state, action) => {
            setRejected(state, action);
        })
        .addCase(openProjectFromDialog.rejected, (state, action) => {
            state.busy = false;
            state.error = action.error?.message ?? "Open project failed";
            state.status = "Open failed";
        })
        .addCase(openProjectFromPath.rejected, (state, action) => {
            state.busy = false;
            state.error = action.error?.message ?? "Open project failed";
            state.status = "Open failed";
        })
        .addCase(openProjectFromPathForced.rejected, (state, action) => {
            state.busy = false;
            state.error = action.error?.message ?? "Open project failed";
            state.status = "Open failed";
        })
        .addCase(pickProjectToImport.pending, (state) =>
            setPending(state, "Picking project to import..."),
        )
        .addCase(pickProjectToImport.fulfilled, (state, action) => {
            state.busy = false;
            const payload = action.payload as
                { ok: true; canceled: true } | { ok: true; canceled: false; path: string };
            if (!payload || (payload as { canceled?: boolean }).canceled) {
                state.status = "Import canceled";
            }
        })
        .addCase(pickProjectToImport.rejected, (state, action) => {
            state.busy = false;
            state.error = action.error?.message ?? "Import project failed";
            state.status = "Import failed";
        })
        .addCase(importProjectFromPath.pending, (state) =>
            setPending(state, "Importing project..."),
        )
        .addCase(importProjectFromPath.rejected, (state, action) => {
            state.busy = false;
            state.error =
                (action.payload as string) ?? action.error?.message ?? "Import project failed";
            state.status = "Import failed";
        })
        .addCase(openVocalShifterFromDialog.pending, (state) =>
            setPending(state, "Importing VocalShifter project..."),
        )
        .addCase(openVocalShifterFromDialog.rejected, (state, action) => {
            state.busy = false;
            state.error =
                (action.payload as string) ?? action.error?.message ?? "Import VocalShifter failed";
            state.status = "Import failed";
        })
        .addCase(openVocalShifterFromPath.pending, (state) =>
            setPending(state, "Importing VocalShifter project..."),
        )
        .addCase(openVocalShifterFromPath.rejected, (state, action) => {
            state.busy = false;
            state.error =
                (action.payload as string) ?? action.error?.message ?? "Import VocalShifter failed";
            state.status = "Import failed";
        })
        .addCase(openReaperFromDialog.pending, (state) =>
            setPending(state, "Importing Reaper project..."),
        )
        .addCase(openReaperFromDialog.rejected, (state, action) => {
            state.busy = false;
            state.error =
                (action.payload as string) ?? action.error?.message ?? "Import Reaper failed";
            state.status = "Import failed";
        })
        .addCase(openReaperFromPath.pending, (state) =>
            setPending(state, "Importing Reaper project..."),
        )
        .addCase(openReaperFromPath.rejected, (state, action) => {
            state.busy = false;
            state.error =
                (action.payload as string) ?? action.error?.message ?? "Import Reaper failed";
            state.status = "Import failed";
        })
        .addCase(saveProjectToPathRemote.rejected, (state) => {
            state.status = "Save failed";
        })
        .addCase(setProjectSaveUndoHistoryRemote.rejected, (state, action) =>
            setRejected(state, action),
        )
        .addCase(setTempoMapRemote.rejected, (state, action) => setRejected(state, action))
        .addCase(refreshRuntime.pending, (state) => setPending(state, "Refreshing runtime..."))
        .addCase(refreshRuntime.rejected, (state, action) => setRejected(state, action))
        .addCase(clearWaveformCacheRemote.pending, (state) =>
            setPending(state, "Clearing waveform cache..."),
        )
        .addCase(clearWaveformCacheRemote.fulfilled, (state, action) => {
            state.busy = false;
            const payload = action.payload as {
                ok?: boolean;
                removed_files?: number;
                removed_bytes?: number;
                dir?: string;
            };
            if (payload.ok) {
                const n = Number(payload.removed_files ?? 0) || 0;
                state.status = `Waveform cache cleared (${n} files)`;
            } else {
                state.status = "Clear waveform cache failed";
            }
        })
        .addCase(clearWaveformCacheRemote.rejected, (state, action) => setRejected(state, action))
        .addCase(clearRenderCacheRemote.pending, (state) =>
            setPending(state, "Clearing render cache..."),
        )
        .addCase(clearRenderCacheRemote.fulfilled, (state, action) => {
            state.busy = false;
            const payload = action.payload as {
                ok?: boolean;
                removedFiles?: number;
                error?: string;
            };
            if (payload.ok) {
                const n = Number(payload.removedFiles ?? 0) || 0;
                state.status = `Render cache cleared (${n} entries)`;
            } else {
                state.status = "Clear render cache failed";
            }
        })
        .addCase(clearRenderCacheRemote.rejected, (state, action) => setRejected(state, action))
        .addCase(playOriginal.rejected, (state, action) => {
            setRejected(state, action);
        })
        .addCase(stopAudioPlayback.rejected, (state, action) => {
            // `quiet`：调用方只是"尽力停一下"（基准测试），宿主不提供 ARA 播放
            // 控制时不该把"停不了"变成用户可见的错误 —— 那与它要做的事无关。
            // 其余情况（用户按 Stop）照旧报错。
            if ((action.meta.arg as { quiet?: boolean } | undefined)?.quiet) {
                state.busy = false;
                state.status = "Ready";
                return;
            }
            setRejected(state, action);
        });
}
