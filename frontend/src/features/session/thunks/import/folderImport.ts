/**
 * Folder import thunk: delegates flat layouts, creates folder track groups itself.
 * Re-exported by `thunks/importThunks.ts`; import from there.
 */

import { createAsyncThunk } from "@reduxjs/toolkit";
import { webApi } from "../../../../services/webviewApi";
import { checkpointHistory, applyTimelinePayload } from "../../sessionActions";
import {
    currentImportGeneration,
    isImportCancelled,
    registerImportRun,
} from "../importCancellation";
import { trackNameForMedia } from "../../mediaTrackName";
import { setFolderImportProgress } from "../../interactionSlice";
import { endUndoGroupQuietly, syncAutoCrossfadeFromLatestTimeline } from "./importPipeline";
import { importMultipleAudioAtPosition } from "./multiAudioImport";
import { selectClips } from "../../selectors/document";
import type { SessionRoot } from "../../selectors/sessionRoot";

export interface FolderImportTreeNode {
    /** 轨道名（目录名的最后一段）。 */
    name: string;
    /** 该目录**直属**的媒体文件（已排序）。 */
    files: string[];
    children: FolderImportTreeNode[];
}

export interface ImportFolderAtPositionPayload {
    /** 目录树（仅"创建轨道组"模式需要）。 */
    roots: FolderImportTreeNode[];
    /** 直接拖入的散文件（不属于任何目录）。 */
    looseFiles: string[];
    /** 扁平文件顺序（其余三种落位方式用）。 */
    orderedFiles: string[];
    mode: "across-time" | "across-tracks" | "as-takes";
    /** 为每个文件夹创建轨道组（仅 `across-tracks` 有效）。 */
    createFolderTracks: boolean;
    trackId?: string | null;
    startSec?: number;
    /** 新建根轨道的落点（根级下标）。 */
    insertIndex?: number | null;
}

/**
 * 目录导入进度条的出现阈值（文件数）。
 *
 * 【为什么需要阈值】单个文件导入几十毫秒，为一个 3 个文件的目录闪一下状态栏只是噪音。
 * 超过这个量级才值得让用户看到"还要多久"。
 */
const FOLDER_IMPORT_PROGRESS_THRESHOLD = 12;

/**
 * 目录导入。
 *
 * 【与 `importMultipleAudioAtPosition` 的关系】不创建轨道组时**直接委托**给它 ——
 * 目录的贡献就是"它里面的媒体文件"，三种排布方式的语义、撤销分组、自动交叉淡化
 * 全部照旧，一行都不用重写。只有"创建轨道组"是一条新路径。
 *
 * 【为什么"创建轨道组"必须自己走一遍】它要求：每个文件夹一条**空白**的根轨道、
 * 每个媒体文件一条挂在它下面的子轨道。这与 `across-tracks` 的"复用已有轨道、
 * 不够才新建"是相反的语义（用户明确要求"必定新建，不要利用旧轨道"），没法用
 * 参数表达，只能另写。
 */
export const importFolderAtPosition = createAsyncThunk(
    "session/importFolderAtPosition",
    async (payload: ImportFolderAtPositionPayload, { dispatch, rejectWithValue, getState }) => {
        const { roots, looseFiles, orderedFiles, mode, createFolderTracks, startSec = 0 } = payload;
        const useFolderTracks = mode === "across-tracks" && createFolderTracks && roots.length > 0;

        if (!useFolderTracks) {
            return dispatch(
                importMultipleAudioAtPosition({
                    audioPaths: orderedFiles,
                    mode,
                    trackId: payload.trackId,
                    startSec,
                }),
            ).unwrap();
        }

        // 展平成"父在子前"的下标序列（`add_track_tree` 的要求）。
        interface TreeSpec {
            name: string;
            parentIndex: number | null;
            files: string[];
        }
        const specs: TreeSpec[] = [];
        const walk = (node: FolderImportTreeNode, parentIndex: number | null) => {
            const index = specs.length;
            // 文件夹轨道自身**空白** —— 它代表这个文件夹，媒体文件挂在它的子轨道上。
            specs.push({ name: node.name, parentIndex, files: [] });
            // 子目录整棵在前，然后才是本目录的媒体文件：与文件浏览器的
            // `foldersFirst` 默认一致（列表里看到的顺序就是导入后的顺序）。
            for (const child of node.children) walk(child, index);
            for (const file of node.files) {
                specs.push({ name: trackNameForMedia(file), parentIndex: index, files: [file] });
            }
        };
        for (const root of roots) walk(root, null);
        // 散文件各建一条根轨道：与"每个目录一条根轨道"同构，不引入第三种规则。
        for (const file of looseFiles) {
            specs.push({ name: trackNameForMedia(file), parentIndex: null, files: [file] });
        }

        // 没有任何可建的轨道（既无目录也无散文件）：没什么可做。
        if (specs.length === 0) {
            return { ok: true, imported: null, newClipIds: [] as string[], playheadSec: startSec };
        }

        dispatch(checkpointHistory());
        // 进度：逐个文件导入，含上千个文件的目录会有肉眼可见的等待。低于阈值时不显示，
        // 免得为一次 200ms 的操作闪一下状态栏。状态放在 interaction 切片，
        // 独立窗口的进度才能经 detachBridge 复制到主窗口状态栏。
        const totalFiles = specs.reduce((count, spec) => count + spec.files.length, 0);
        let processed = 0;
        const reportProgress = (active: boolean) =>
            dispatch(
                setFolderImportProgress({
                    active: active && totalFiles >= FOLDER_IMPORT_PROGRESS_THRESHOLD,
                    done: processed,
                    total: totalFiles,
                }),
            );
        reportProgress(true);
        // 取消闸门：用户在本循环进行中撤销 / 跳转历史 / 打开别的工程时，下一轮就退出。
        const importGen = currentImportGeneration();
        // 登记这次导入：历史跳转前会等它收尾（见 registerImportRun）。
        const importRun = registerImportRun();
        try {
            const beforeClipIds = new Set(selectClips(getState() as SessionRoot).map((c) => c.id));

            /*
             * 打点在**建树之前**：整个导入（轨道组 + 全部 clip）是一个不可分割的
             * 用户操作，一次撤销就该把它整体撤掉。
             *
             * 【为什么不放在建树之后】放在建树之后时，撤销的落点是"有轨道树、无
             * clip"——用户按一次 Ctrl+Z 只撤掉文件，因导入新建的轨道还留在时间线上，
             * 与"我撤销了这次导入"的直觉不符（用户明确要求：撤销导入必须连轨道一起撤）。
             * 放在建树之前，落点就是导入前的那个状态；配合下面的取消闸门，循环不会
             * 再往已消失的 trackId 上灌 clip（那正是撤销栈被写坏的根因）。
             */
            await webApi.beginUndoGroup("import_folder");
            if (isImportCancelled(importGen)) {
                return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
            }

            const created = await webApi.addTrackTree({
                nodes: specs.map((spec) => ({
                    name: spec.name,
                    parentIndex: spec.parentIndex,
                })),
                insertIndex: payload.insertIndex ?? null,
            });
            const trackIds = created.createdTrackIds ?? [];
            if (trackIds.length !== specs.length) {
                // 轨道树没建全就继续导入，会把 clip 落到错误的轨道上 —— 宁可不导。
                return rejectWithValue("add_track_tree_failed");
            }
            if (isImportCancelled(importGen)) {
                // 撤销恰好落在"建树在途"的那几毫秒里：`notifyHistoryJump` 会等这一步
                // 收尾之后才真正跳转历史，因此这棵树随后会被那次撤销一并还原 ——
                // 这里只需停止继续导入。
                return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
            }
            // 轨道树先落地：即使随后一个文件都没导成（全部不可解码），用户也该看到
            // 自己刚建出来的轨道组，而不是一片空白。
            if (created.timeline) {
                dispatch(applyTimelinePayload(created.timeline));
            }

            const accumulatedNewClipIds: string[] = [];
            const failedFiles: string[] = [];
            let attempted = 0;
            let lastImported: unknown = null;
            for (let index = 0; index < specs.length; index += 1) {
                const trackId = trackIds[index];
                for (const file of specs[index].files) {
                    // 每一轮先问一句"我还在被期待吗"：用户撤销后时间线已回到导入前
                    // （轨道组也没了），继续灌只会把撤销栈写坏。
                    if (isImportCancelled(importGen)) break;
                    attempted += 1;
                    try {
                        const imported = await webApi.importAudioItem(file, trackId, startSec);
                        if (!(imported as { ok?: boolean }).ok) {
                            // 不可解码 / 文件已消失：记下来汇总报告，不中断整批。
                            failedFiles.push(file);
                            continue;
                        }
                        lastImported = imported;
                        const result = imported as { clips?: Array<{ id?: string }> };
                        for (const clip of result.clips ?? []) {
                            if (clip.id) accumulatedNewClipIds.push(clip.id);
                        }
                    } catch {
                        failedFiles.push(file);
                    } finally {
                        processed += 1;
                        reportProgress(true);
                    }
                }
                if (isImportCancelled(importGen)) break;
            }

            if (isImportCancelled(importGen)) {
                // 取消：**不带**时间线快照 —— 用户的撤销已经让后端回到导入前，
                // 带回去只会把刚撤销掉的东西又画回来。复用既有取消语义
                // （`sessionSlice` 翻成"已取消导入"），不走 rejectWithValue
                // （那会把状态栏写成"导入失败"，而用户做的是撤销）。
                return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
            }

            const newClipIds = accumulatedNewClipIds.filter((id) => !!id && !beforeClipIds.has(id));
            const latestTimeline = await syncAutoCrossfadeFromLatestTimeline({
                dispatch: dispatch as unknown as (
                    action: unknown,
                ) => Promise<unknown> & { unwrap: () => Promise<unknown> },
                getState,
                newClipIds,
            });

            return {
                ok: true,
                imported: latestTimeline ?? lastImported,
                newClipIds,
                playheadSec: startSec,
                /** 未成功导入的文件（汇总报告用；空数组表示全部成功）。 */
                failedFiles,
                /** 尝试导入的媒体文件总数（成功数 = 它减去失败数）。 */
                attempted,
            };
        } finally {
            reportProgress(false);
            importRun.finish();
            endUndoGroupQuietly();
        }
    },
);
