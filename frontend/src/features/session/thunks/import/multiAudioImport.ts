/**
 * Multi-file audio import thunks (across time / across tracks / as takes).
 * Re-exported by `thunks/importThunks.ts`; import from there.
 */

import { createAsyncThunk } from "@reduxjs/toolkit";
import { webApi } from "../../../../services/webviewApi";
import type { SessionState } from "../../sessionSlice";
import { checkpointHistory, applyTimelinePayload } from "../../sessionSlice";
import {
    currentImportGeneration,
    isImportCancelled,
    registerImportRun,
} from "../importCancellation";
import { isPluginMode } from "../../../../services/hostCapabilities";
import type { TrackDispatch } from "./importPipeline";
import {
    createTrackForImport,
    endUndoGroupQuietly,
    importHostBatch,
    syncAutoCrossfadeFromLatestTimeline,
} from "./importPipeline";
import { importAudioAtPosition, importAudioFileAtPosition } from "./audioImport";

export const importMultipleAudioAtPosition = createAsyncThunk(
    "session/importMultipleAudioAtPosition",
    async (
        payload: {
            audioPaths: string[];
            mode: "across-time" | "across-tracks" | "as-takes";
            trackId?: string | null;
            startSec?: number;
        },
        { dispatch, rejectWithValue, getState },
    ) => {
        const { audioPaths, mode, startSec = 0 } = payload;
        if (audioPaths.length === 0) return { ok: true };
        if (isPluginMode()) {
            if (mode === "as-takes")
                return rejectWithValue(
                    "Alternative take batch import is not implemented in plugin mode",
                );
            const generation = currentImportGeneration();
            const run = registerImportRun();
            try {
                return await importHostBatch({
                    inputs: audioPaths,
                    mode,
                    trackId: payload.trackId,
                    startSec,
                    getSession: () => (getState() as { session: SessionState }).session,
                    publish: (timeline) => {
                        dispatch(applyTimelinePayload(timeline));
                    },
                    cancelled: () => isImportCancelled(generation),
                });
            } catch (error) {
                return rejectWithValue(
                    error instanceof Error ? error.message : "host batch import failed",
                );
            } finally {
                run.finish();
            }
        }

        // Single file → delegate to importAudioAtPosition
        if (audioPaths.length === 1) {
            return dispatch(
                importAudioAtPosition({
                    audioPath: audioPaths[0],
                    trackId: payload.trackId,
                    startSec,
                }),
            ).unwrap();
        }

        // Create a single undo checkpoint for the entire batch
        dispatch(checkpointHistory());

        // 取消闸门的代际必须**先**捕获（与 importAudioAtPosition /
        // importAudioFileAtPosition 等兄弟 thunk 同一口径）：若历史跳转在下面
        // beginUndoGroup 的往返期间发生，事后取的代际已是跳转后的新值 —— 导入
        // 不会被判定为已取消，从而把媒体写进刚刚被撤销掉的时间线上。
        const importGen = currentImportGeneration();
        // 登记这次导入：历史跳转前会等它收尾（见 registerImportRun）。
        const importRun = registerImportRun();
        await webApi.beginUndoGroup("import_media");
        try {
            const beforeClipIds = new Set(
                (getState() as { session: SessionState }).session.clips.map((c) => c.id),
            );

            let lastImported: unknown = null;
            const accumulatedNewClipIds: string[] = [];
            // across-time 逐文件认领新建片段用的差集（见循环内的说明）。
            const claimedClipIds = new Set<string>();

            if (mode === "as-takes") {
                const imported = await webApi.importMediaFilesAsTakes({
                    paths: audioPaths,
                    trackId: payload.trackId,
                    startSec,
                });
                if ((imported as { ok?: boolean }).ok) {
                    lastImported = imported;
                    const result = imported as { clips?: Array<{ id?: string }> };
                    for (const c of result.clips ?? []) {
                        if (c.id) accumulatedNewClipIds.push(c.id);
                    }
                } else {
                    // 单次全有全无调用：失败必须显式拒绝而不是返回 ok:true
                    // 的空结果（missing_files 携带后端给出的具体原因）。
                    const missing = (imported as { missing_files?: string[] }).missing_files;
                    return rejectWithValue(
                        missing?.join("; ") || "import_media_files_as_takes_failed",
                    );
                }
            } else if (mode === "across-time") {
                // Import files sequentially on the same track
                let cursor = startSec;
                let targetTrackId: string | undefined;

                if (payload.trackId === null) {
                    // 整批落在同一条新轨道上 → 以**这批的第一个**文件命名。
                    const createdId = await createTrackForImport({
                        dispatch: dispatch as unknown as TrackDispatch,
                        getState,
                        nameFromFile: audioPaths[0],
                    });
                    if (!createdId) {
                        return rejectWithValue("add_track_failed");
                    }
                    targetTrackId = createdId;
                } else {
                    targetTrackId = payload.trackId ?? undefined;
                }

                for (const audioPath of audioPaths) {
                    if (isImportCancelled(importGen)) break;
                    const imported = await webApi.importAudioItem(audioPath, targetTrackId, cursor);
                    if (!(imported as { ok?: boolean }).ok) continue;
                    lastImported = imported;
                    const result = imported as {
                        clips?: Array<{
                            id?: string;
                            start_sec?: number;
                            length_sec?: number;
                        }>;
                    };
                    const allClips = result.clips ?? [];
                    // 【游标推进必须认**新建**的片段】`allClips` 是后端的**全量**片段
                    // 表（含既有片段）：按"start 与游标差 < 10ms"挑选会把恰好停在
                    // 落点上的旧片段当成新片段（播放头 / 点击后常停在既有片段起点
                    // 上），游标按错误的长度推进，后续文件全部错位；反过来后端把
                    // 落点钳制 / 吸附到别处时旧写法找不到片段，游标不动，余下文件
                    // 全部叠在同一点。用 before-id 差集认领真正新建的片段（与
                    // `importHostBatch` 的处理同一思路），并把游标推进到它的**实际
                    // 右缘**（start + length）：落点被钳制时按请求位置累加会与真实
                    // 落点漂移。找不到可认领的新片段时游标原地不动 —— 至少不会把
                    // 后续文件推进到未知区域。
                    const newClips = allClips.filter(
                        (c) =>
                            typeof c.id === "string" &&
                            !beforeClipIds.has(c.id) &&
                            !claimedClipIds.has(c.id as string),
                    );
                    for (const c of newClips) {
                        // 【不得写回 beforeClipIds】循环结束后的
                        // `accumulatedNewClipIds.filter(… !beforeClipIds.has(id))`
                        // 靠原样的 before 集合把新片段认出来；把新 id 写回去会把
                        // 本批导入全部从 newClipIds 里剔除。已认领的记入独立的
                        // claimed 集合，防止下一轮迭代把上一轮的片段再认领一遍。
                        claimedClipIds.add(c.id as string);
                        accumulatedNewClipIds.push(c.id as string);
                    }
                    let newEnd = cursor;
                    for (const c of newClips) {
                        const end = (c.start_sec ?? cursor) + (c.length_sec ?? 0);
                        if (end > newEnd) newEnd = end;
                    }
                    cursor = newEnd;
                }
            } else {
                // "across-tracks" — start from current track, then use subsequent existing tracks,
                // only creating new tracks when we run out of existing ones.
                const state = getState() as { session: SessionState };
                // Get root-level tracks sorted by order/index
                const rootTracks = state.session.tracks
                    .filter((t) => !t.parentId)
                    .sort((a, b) => {
                        // Use the index in the tracks array as order proxy
                        const ai = state.session.tracks.indexOf(a);
                        const bi = state.session.tracks.indexOf(b);
                        return ai - bi;
                    });

                // Find the starting index: the track the user dropped onto
                let startIdx = 0;
                if (payload.trackId) {
                    const idx = rootTracks.findIndex((t) => t.id === payload.trackId);
                    if (idx >= 0) startIdx = idx;
                }

                for (let i = 0; i < audioPaths.length; i++) {
                    if (isImportCancelled(importGen)) break;
                    const audioPath = audioPaths[i];
                    const trackIdx = startIdx + i;
                    let targetTrackId: string | undefined;

                    if (trackIdx < rootTracks.length) {
                        // Use existing track
                        targetTrackId = rootTracks[trackIdx].id;
                    } else {
                        // 需要新建轨道：across-tracks 下每条新轨道各自以**它承载的
                        // 那个文件**命名（不是这批的第一个）—— 循环变量 `audioPath` 就是它。
                        const createdId = await createTrackForImport({
                            dispatch: dispatch as unknown as TrackDispatch,
                            getState,
                            nameFromFile: audioPath,
                        });
                        if (!createdId) continue;
                        targetTrackId = createdId;
                    }

                    try {
                        const imported = await webApi.importAudioItem(
                            audioPath,
                            targetTrackId,
                            startSec,
                        );
                        if ((imported as { ok?: boolean }).ok) {
                            lastImported = imported;
                            const result = imported as {
                                clips?: Array<{
                                    id?: string;
                                    start_sec?: number;
                                    length_sec?: number;
                                }>;
                            };
                            for (const c of result.clips ?? []) {
                                if (c.id) accumulatedNewClipIds.push(c.id);
                            }
                        }
                    } catch {
                        // Continue with remaining files
                    }
                }
            }

            // 用户撤销 / 跳转历史 → 循环提前退出。**不带**时间线快照：带回去会把
            // 用户刚撤销掉的东西又画回来（`imported: null` 让 reducer 跳过套用）。
            if (isImportCancelled(importGen)) {
                return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
            }

            // Detect new clips from all import responses
            const newClipIds = accumulatedNewClipIds.filter((id) => !!id && !beforeClipIds.has(id));

            const latestTimeline = await syncAutoCrossfadeFromLatestTimeline({
                dispatch: dispatch as unknown as (
                    action: unknown,
                ) => Promise<unknown> & { unwrap: () => Promise<unknown> },
                getState,
                newClipIds,
            });

            // 导入后将光标定位到起始位置（经独立字段交 reducer 采纳，
            // 塞进 imported.playhead_sec 会被快照应用静默丢弃）。
            const importedResult = latestTimeline ?? lastImported;

            return { ok: true, imported: importedResult, newClipIds, playheadSec: startSec };
        } finally {
            importRun.finish();
            endUndoGroupQuietly();
        }
    },
);

/** 目录导入计划里的一棵子树（`FolderImportPlanNode` 去掉 `dir`：导入不需要它）。 */

export const importMultipleAudioFilesAtPosition = createAsyncThunk(
    "session/importMultipleAudioFilesAtPosition",
    async (
        payload: {
            files: File[];
            mode: "across-time" | "across-tracks";
            trackId?: string | null;
            startSec?: number;
        },
        { dispatch, rejectWithValue, getState },
    ) => {
        const { files, mode, startSec = 0 } = payload;
        if (!files || files.length === 0) return { ok: true };
        if (isPluginMode()) {
            const generation = currentImportGeneration();
            const run = registerImportRun();
            try {
                return await importHostBatch({
                    inputs: files,
                    mode,
                    trackId: payload.trackId,
                    startSec,
                    getSession: () => (getState() as { session: SessionState }).session,
                    publish: (timeline) => {
                        dispatch(applyTimelinePayload(timeline));
                    },
                    cancelled: () => isImportCancelled(generation),
                });
            } catch (error) {
                return rejectWithValue(
                    error instanceof Error ? error.message : "host File batch import failed",
                );
            } finally {
                run.finish();
            }
        }

        // Single file → delegate to importAudioFileAtPosition
        if (files.length === 1) {
            return dispatch(
                importAudioFileAtPosition({ file: files[0], trackId: payload.trackId, startSec }),
            ).unwrap();
        }

        // ── 多文件、无本地路径 ──────────────────────────────────────────────
        //
        // 【为什么这里只剩一条委派】时间轴的拖放只有两条通道：带本地路径的（Tauri
        // 原生拖放 / dataTransfer 里的 path）走 importMultipleAudioAtPosition，不带
        // 路径的 File 兜底分支每次只取 dt.files[0]（见 useTimelineFileDrop）。插件
        // 形态则由上面那条 importHostBatch 接手。于是这里原本那两段
        // "读文件 → base64 → importAudioBytes" 的循环是**不可达的重复实现**：它们
        // 与单文件路径做同一件事，却各自维护一份落点、错误文案与取消闸门。
        //
        // 现在退化成逐个委派：真有一天多文件从别的入口进来，行为也仍然是"每个文件
        // 各导入一个 clip"，只是落点与错误处理只有单文件那一处实现。
        // 取消闸门要在第一批 await 之前捕获：每个被委派的单文件 thunk 各自
        // 读代际，若历史跳转发生在首次 beginUndoGroup 的往返里，后面的文件会
        // 读到"跳转后"的新代际，继续把媒体写进刚被撤销的时间线。
        const importGen = currentImportGeneration();
        let lastResult: unknown = null;
        // 与 importFolderAtPosition.fulfilled 的汇总契约一致：failedFiles 是
        // **文件名数组**，状态栏靠 length 求失败数。这里必须用 File.name，
        // 才能在部分文件解码失败时给出可核对的清单，也不让数字伪装成数组。
        const failedFiles: string[] = [];
        let attempted = 0;
        let accumulatedClipIds: string[] = [];
        for (const file of files) {
            if (isImportCancelled(importGen)) break;
            attempted += 1;
            try {
                const result = (await dispatch(
                    importAudioFileAtPosition({ file, trackId: payload.trackId, startSec }),
                ).unwrap()) as { imported?: unknown; newClipIds?: string[] };
                lastResult = result.imported ?? null;
                accumulatedClipIds = accumulatedClipIds.concat(result.newClipIds ?? []);
            } catch {
                // 单个文件解码/读取失败只跳过该文件（与 importMultipleAudioAtPosition
                // 跨时循环的失败语义一致）：中止整个批次会把已导入的 clip 报成
                // "导入失败"，而它们其实已经在时间线上。
                failedFiles.push(file.name);
                continue;
            }
        }
        // 历史跳转已在途：回报取消而不带时间线快照（带回去会把撤销画面画回来）。
        if (isImportCancelled(importGen)) {
            return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
        }
        return {
            ok: true,
            imported: lastResult,
            newClipIds: accumulatedClipIds,
            playheadSec: startSec,
            failedFiles,
            attempted,
        };
    },
);
