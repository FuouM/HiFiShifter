/**
 * Single-audio import thunks: pending-import completion, dialog, path and drop-at-position imports.
 * Re-exported by `thunks/importThunks.ts`; import from there.
 */

import { createAsyncThunk } from "@reduxjs/toolkit";
import { webApi } from "../../../../services/webviewApi";
import { fileBrowserApi } from "../../../../services/api";
import { isVideoFilePath } from "../../../../components/layout/timeline/dnd";
import { setAudioPath } from "../../slices/documentSlice";
import { applyTimelinePayload, importPendingAdded, importReady } from "../../sessionActions";
import {
    currentImportGeneration,
    isImportCancelled,
    registerImportRun,
} from "../importCancellation";
import { isPluginMode } from "../../../../services/hostCapabilities";
import { getPluginHost } from "../../../../services/pluginHost";
import type { TimelineResult } from "../../../../types/api";
import type { PostImportDispatch, TrackDispatch } from "./importPipeline";
import {
    createTrackForImport,
    endUndoGroupQuietly,
    runPostImportPipeline,
    syncAutoCrossfadeFromLatestTimeline,
} from "./importPipeline";
import { selectClips, selectPendingImports, selectTracks } from "../../selectors/document";
import { selectSelectedTrackId } from "../../selectors/selection";
import { selectPlayheadSec } from "../../selectors/transport";
import type { SessionRoot } from "../../selectors/sessionRoot";

export const completePendingImport = createAsyncThunk(
    "session/completePendingImport",
    async (payload: { item: string; clipId?: string }, { dispatch, getState }) => {
        const state = getState() as SessionRoot;
        const record = selectPendingImports(state).find((entry) => entry.item === payload.item);
        const clipId = payload.clipId ?? record?.clipId;
        const timeline = await webApi.getTimelineState().catch(() => null);
        if (timeline?.ok) {
            dispatch(applyTimelinePayload(timeline));
        }
        if (clipId) {
            // 【与立即成功那条路**同一份**后处理】这里此前只补了规格化，于是"导入后
            // 自动交叉淡化"在 REAPER 的每一次导入里都缺席（它 100% 走这条路）。
            // `latest` 传的就是上面刚取的那份：不要为同一次转正取两遍同一份快照。
            const latest = await runPostImportPipeline({
                dispatch: dispatch as unknown as PostImportDispatch,
                getState,
                clipIds: [clipId],
                timeline: timeline ?? undefined,
                latest: timeline ?? undefined,
                normalize: record?.normalizeAfterImport === true,
                cancelled: () => false,
            });
            // 【为什么还要再套一次】管线会写回淡化/增益并**重取**一次时间线；那份快照
            // 比上面 apply 过的新。直接返回它给 reducer 才能让 UI 与后端同一步，
            // 否则淡化的回声要等下一次 full-refresh 才追上。
            if (latest && latest !== timeline && (latest as { ok?: boolean }).ok) {
                dispatch(applyTimelinePayload(latest as TimelineResult));
            }
        }
        dispatch(importReady({ item: payload.item, clipId }));
        return { ok: true, clipId };
    },
);

export const importAudioFromDialog = createAsyncThunk(
    "session/importAudioFromDialog",
    async (_, { dispatch, rejectWithValue, getState }) => {
        const picked = await webApi.openAudioDialogMultiple();
        if (!picked.ok) {
            return rejectWithValue("open_audio_dialog_failed");
        }
        const pickedPaths = Array.isArray(picked.paths)
            ? picked.paths.filter((p): p is string => Boolean(p))
            : [];
        if (picked.canceled || pickedPaths.length === 0) {
            return { ok: true, canceled: true };
        }

        // Use current playhead position as import start and preserve playhead.
        const state = getState() as SessionRoot;
        const startSec = selectPlayheadSec(state) ?? 0;
        // 【`?? undefined` 而不是 `?? null`】"没有选中轨"是**未指定**，不是"给我新建
        // 一条轨"。`null` 在这条链上已经专指"显式新建"（见 `importAudioAtPosition`）。
        const trackId = selectSelectedTrackId(state) ?? undefined;
        const firstPath = pickedPaths[0];

        dispatch(setAudioPath(firstPath));

        if (pickedPaths.length > 1) {
            return {
                ok: true,
                canceled: false,
                path: firstPath,
                requiresModeChoice: true,
                audioPaths: pickedPaths,
                trackId,
                startSec,
            };
        }

        // 多音轨视频：让用户在“文件”菜单导入流程中选择要抽取的音轨。
        if (isVideoFilePath(firstPath)) {
            try {
                const streams = await fileBrowserApi.getMediaAudioStreams(firstPath);
                if (Array.isArray(streams) && streams.length > 1) {
                    return {
                        ok: true,
                        canceled: false,
                        path: firstPath,
                        requiresStreamChoice: true,
                        mediaAudioStreams: streams,
                        trackId,
                        startSec,
                    };
                }
            } catch {
                // 流枚举失败时退回默认音轨导入。
            }
        }

        // Delegate to importAudioAtPosition so imported clips start at playhead
        // and selection/undo handling is consistent with other import flows.
        try {
            const res = (await dispatch(
                importAudioAtPosition({
                    audioPath: firstPath,
                    trackId,
                    startSec,
                }),
            ).unwrap()) as {
                canceled?: boolean;
                imported?: unknown;
                newClipIds?: string[];
            };
            // 被委托的位置导入若因撤销 / 工程切换而取消，必须原样上报取消 ——
            // 否则会被当成"导入失败"写进状态栏（见 importAudioAtPosition）。
            if (res.canceled) {
                return { ok: true, canceled: true };
            }
            return {
                ok: true,
                canceled: false,
                path: firstPath,
                imported: res.imported ?? res,
                newClipIds: res.newClipIds,
            };
        } catch (err) {
            return rejectWithValue(err instanceof Error ? err.message : "import_audio_item_failed");
        }
    },
);

export const importAudioFromPath = createAsyncThunk(
    "session/importAudioFromPath",
    async (audioPath: string, { dispatch, rejectWithValue, getState }) => {
        // 取消闸门：撤销 / 跳转历史 / 打开工程后，在途的导入命令落地时后端
        // 可能凭空造出 Track（见 importCancellation）。登记在途直到收尾，
        // 历史跳转前会等它（见 registerImportRun）。
        const importGen = currentImportGeneration();
        const importRun = registerImportRun();
        try {
            dispatch(setAudioPath(audioPath));
            // 在发起导入前捕获现有 clip id 集合：await 期间其他 thunk 的
            // fulfilled 可能已把新 clip 写进 state，事后取差集会得到空集。
            const beforeClipIds = new Set(selectClips(getState() as SessionRoot).map((c) => c.id));
            const imported = await webApi.importAudioItem(audioPath);
            if (isImportCancelled(importGen)) {
                return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
            }
            if (!(imported as { ok?: boolean }).ok) {
                const failure = imported as {
                    error?: { message?: string };
                    missing_files?: string[];
                };
                return rejectWithValue(
                    failure.error?.message ??
                        failure.missing_files?.[0] ??
                        "import_audio_item_failed",
                );
            }
            const result = imported as { clips?: Array<{ id?: string }> };
            const newClipIds = (result.clips ?? [])
                .map((c) => c.id)
                .filter((id): id is string => !!id && !beforeClipIds.has(id));
            return {
                ok: true,
                path: audioPath,
                imported,
                newClipIds,
            };
        } finally {
            importRun.finish();
        }
    },
);

export const importAudioAtPosition = createAsyncThunk(
    "session/importAudioAtPosition",
    async (
        payload: {
            audioPath: string;
            trackId?: string | null;
            startSec?: number;
            normalizeAfterImport?: boolean;
            mediaAudioStreamIndex?: number;
        },
        { dispatch, rejectWithValue, getState },
    ) => {
        dispatch(setAudioPath(payload.audioPath));

        // 取消闸门：撤销 / 跳转历史 / 打开工程后，在途的建轨 / 导入命令落地时
        // 后端可能凭空造出 Track（见 importCancellation）。
        const importGen = currentImportGeneration();
        await webApi.beginUndoGroup("import_media");
        const importRun = registerImportRun();
        try {
            if (isImportCancelled(importGen)) {
                return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
            }
            // 【三态必须原样透传，谁也不许改写谁】`trackId` 在这条链上有**三个**意思，
            // 而且三层（业务 → `invoke` → 后端）必须对同一个词给出同一个结论：
            //   * `undefined` = **未指定** ⇒ 载荷里不出现 `trackId` 键 ⇒ 后端用"当前轨"
            //     （插件里就是本实例所在的 FX 轨；独立 App 里是选中轨 / 首轨）；
            //   * `null` = **显式新建** ⇒ 插件由宿主建一条轨并由插件采纳它；独立 App
            //     在下面先建本地轨，再把它的**具体 id** 发出去；
            //   * `string` = 指定轨道。
            //
            // 【为什么这是一处真实缺陷而不是洁癖】旧实现把插件模式下的 `null` 改写成
            // `null`（"交给插件决定"），而后端把它读成"新建一条宿主轨"：于是"文件 →
            // 导入音频"每次都建轨，那条轨还没被采纳 ⇒ 它的 item 永远进不了清单，时间线上
            // 反而多出一行没有 region 的 sequence。让同一个值在三层有两个意思，迟早还有
            // 第四处会踩。
            let targetTrackId: string | null | undefined;
            if (payload.trackId === null && !isPluginMode()) {
                // "插入到新轨道"：新轨道以这个文件命名。
                const createdId = await createTrackForImport({
                    dispatch: dispatch as unknown as TrackDispatch,
                    getState,
                    nameFromFile: payload.audioPath,
                });
                if (!createdId) {
                    return rejectWithValue("add_track_failed");
                }
                targetTrackId = createdId;
            } else {
                targetTrackId = payload.trackId;
            }
            // 建轨在途期间被撤销：不要继续往即将消失的轨道上灌 clip。
            if (isImportCancelled(importGen)) {
                return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
            }

            const beforeClipIds = new Set(selectClips(getState() as SessionRoot).map((c) => c.id));

            const imported = await webApi.importAudioItem(
                payload.audioPath,
                targetTrackId,
                payload.startSec,
                payload.mediaAudioStreamIndex,
            );
            if (isImportCancelled(importGen)) {
                return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
            }
            if (!(imported as { ok?: boolean }).ok) {
                const failure = imported as {
                    error?: { message?: string };
                    missing_files?: string[];
                };
                return rejectWithValue(
                    failure.error?.message ??
                        failure.missing_files?.[0] ??
                        "import_audio_item_failed",
                );
            }

            // 【宿主已建 item、ARA 还没认领】回执照旧成功，只是这一条要等一条事件。
            const pendingReply = imported as {
                import_pending?: boolean;
                imported_item?: string;
                imported_clip_id?: string;
            };
            const importPending = pendingReply.import_pending === true;

            const result = imported as { clips?: Array<{ id?: string }> };
            const newClipIds = (result.clips ?? [])
                .map((c) => c.id)
                .filter((id): id is string => !!id && !beforeClipIds.has(id));

            if (importPending && pendingReply.imported_item) {
                // 【为什么要登记而不是就地等一下】宿主的 ARA 图什么时候发布不由我们决定
                // （现场 212~299 ms，且只发生在它自己的编辑会话边界上）。把这条记进会话
                // 状态，规格化就能等到 `import_ready` 那一刻再做 —— 那时 clip 才有
                // `source_path`，而"拿不到源就静默跳过"正是用户勾了规格化却什么也没发生的成因。
                dispatch(
                    importPendingAdded({
                        item: pendingReply.imported_item,
                        clipId: pendingReply.imported_clip_id,
                        normalizeAfterImport: payload.normalizeAfterImport === true,
                        sourcePath: payload.audioPath,
                    }),
                );
            }

            // 【待定时不跑后处理】这一刻时间线里还没有这条 clip（回执只是"宿主已经建了
            // item"），自动交叉淡化会算在空集合上、规格化拿不到 `source_path`。硬跑
            // 等于把"导入前 + 一个占位"那份快照当成最终结果带回去 —— 那正是两条路
            // 语义分叉的起点。转正时 `completePendingImport` 会跑**同一条**管线。
            const latestTimeline = importPending
                ? null
                : await runPostImportPipeline({
                      dispatch: dispatch as unknown as PostImportDispatch,
                      getState,
                      clipIds: newClipIds,
                      timeline: imported,
                      normalize: payload.normalizeAfterImport === true,
                      cancelled: () => isImportCancelled(importGen),
                  });
            // 后处理在途期间被撤销：不得把快照带回去。
            if (isImportCancelled(importGen)) {
                return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
            }

            // 导入后将光标定位到第一个音频块的起始位置。必须以独立字段交给
            // reducer 显式采纳：playhead_sec 是传输层字段，全量快照应用默认
            // 不采纳（防播放中编辑的光标跳变），塞进 imported 里会被静默丢弃。
            const importedResult = latestTimeline ?? imported;

            return {
                ok: true,
                imported: importedResult,
                newClipIds,
                // 待定的那一条要等 `import_ready`：前端据此显示「等待宿主提供音频」
                // 而不是红色错误条（回执本身是成功的）。只在为真时出现，
                // 老调用点（单测）不必为了一个布尔补字段。
                ...(importPending ? { pending: true as const } : {}),
                playheadSec:
                    !isPluginMode() && typeof payload.startSec === "number"
                        ? payload.startSec
                        : undefined,
            };
        } finally {
            importRun.finish();
            endUndoGroupQuietly();
        }
    },
);

export const importAudioFileAtPosition = createAsyncThunk(
    "session/importAudioFileAtPosition",
    async (
        payload: { file: File; trackId?: string | null; startSec?: number },
        { dispatch, rejectWithValue, getState },
    ) => {
        // 取消闸门：撤销 / 跳转历史 / 打开工程后，在途的建轨 / 导入命令落地时
        // 后端可能凭空造出 Track（见 importCancellation）。
        const importGen = currentImportGeneration();
        await webApi.beginUndoGroup("import_media");
        const importRun = registerImportRun();
        try {
            if (isImportCancelled(importGen)) {
                return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
            }
            let targetTrackId: string | null | undefined;
            if (payload.trackId === null && !isPluginMode()) {
                // "插入到新轨道"：新轨道以这个文件命名。
                const createdId = await createTrackForImport({
                    dispatch: dispatch as unknown as TrackDispatch,
                    getState,
                    nameFromFile: payload.file.name,
                });
                if (!createdId) {
                    return rejectWithValue("add_track_failed");
                }
                targetTrackId = createdId;
            } else {
                targetTrackId =
                    isPluginMode() &&
                    payload.trackId === null &&
                    selectTracks(getState() as SessionRoot).length > 0
                        ? null
                        : (payload.trackId ?? undefined);
            }
            // 建轨在途期间被撤销：不要继续往即将消失的轨道上灌 clip。
            if (isImportCancelled(importGen)) {
                return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
            }

            const beforeClipIds = new Set(selectClips(getState() as SessionRoot).map((c) => c.id));

            const fileName = String(payload.file.name ?? "dropped-audio");
            const host = getPluginHost();
            const dataUrl = host
                ? null
                : await new Promise<string>((resolve, reject) => {
                      const reader = new FileReader();
                      reader.onerror = () => reject(new Error("read_failed"));
                      reader.onload = () => resolve(String(reader.result ?? ""));
                      reader.readAsDataURL(payload.file);
                  });

            const commaIdx = dataUrl?.indexOf(",") ?? -1;
            const base64 = dataUrl
                ? commaIdx !== -1
                    ? dataUrl.substring(commaIdx + 1)
                    : dataUrl
                : "";

            const imported = host
                ? await host.invoke<TimelineResult>(
                      "import_native_audio_file",
                      { trackId: targetTrackId, startSec: payload.startSec },
                      [payload.file],
                  )
                : await webApi.importAudioBytes(fileName, base64, targetTrackId, payload.startSec);
            if (isImportCancelled(importGen)) {
                return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
            }
            if (!(imported as { ok?: boolean }).ok) {
                return rejectWithValue(
                    (imported as { error?: { message?: string } }).error?.message ??
                        "import_audio_bytes_failed",
                );
            }

            const result = imported as { clips?: Array<{ id?: string }> };
            const newClipIds = (result.clips ?? [])
                .map((c) => c.id)
                .filter((id): id is string => !!id && !beforeClipIds.has(id));

            const latestTimeline = await syncAutoCrossfadeFromLatestTimeline({
                dispatch: dispatch as unknown as (
                    action: unknown,
                ) => Promise<unknown> & { unwrap: () => Promise<unknown> },
                getState,
                newClipIds,
            });
            // 自动交叉淡化 / 重取时间线在途期间被撤销：不得把快照带回去。
            if (isImportCancelled(importGen)) {
                return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
            }

            // 导入后将光标定位到第一个音频块的起始位置（经独立字段交 reducer 采纳）。
            const importedResult = latestTimeline ?? imported;

            return {
                ok: true,
                imported: importedResult,
                newClipIds,
                playheadSec:
                    !isPluginMode() && typeof payload.startSec === "number"
                        ? payload.startSec
                        : undefined,
            };
        } catch (err) {
            return rejectWithValue(
                err instanceof Error ? err.message : "import_audio_bytes_failed",
            );
        } finally {
            importRun.finish();
            endUndoGroupQuietly();
        }
    },
);

/**
 * 多文件导入，支持三种模式:
 * - "across-time": 在同一轨道依次排列（按顺序首尾相连）
 * - "across-tracks": 每个文件分配到不同的新轨道，起始位置相同
 * - "as-takes": 所有文件合并为一个 Clip 的多个 Take，长度取最长媒体
 */
