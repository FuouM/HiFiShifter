/**
 * MIDI import thunks: MIDI-as-clip (dialog path) and the dialog-free direct import.
 * Re-exported by `thunks/importThunks.ts`; import from there.
 */

import { createAsyncThunk } from "@reduxjs/toolkit";
import { webApi } from "../../../../services/webviewApi";
import { hostMode } from "../../../../services/hostCapabilities";
import { paramsApi } from "../../../../services/api/params";
import { MIDI_DIRECT_IMPORT, planMidiDirectImport } from "../../../timeline/midiImport";
import { addTrackRemote } from "../timelineThunks";
import {
    currentImportGeneration,
    isImportCancelled,
    registerImportRun,
} from "../importCancellation";
import { endUndoGroupQuietly } from "./importPipeline";
import { selectClips, selectTracks } from "../../selectors/document";
import type { SessionRoot } from "../../selectors/sessionRoot";

export const importMidiAsClip = createAsyncThunk(
    "session/importMidiAsClip",
    async (
        payload: {
            midiPath: string;
            trackIndices: number[];
            trackId?: string | null;
            startSec?: number;
            fillGaps?: boolean;
            multiTrackMerge?: boolean;
            noteBpmMode?: string;
            specifiedBpm?: number;
            importBpmAsProject?: boolean;
            clipboardGuid?: string;
            closeLeadingGap?: boolean;
            importAsTempoMap?: boolean;
            importTempo?: boolean;
            importTimeSignature?: boolean;
            importKeySignature?: boolean;
            /** 走"MIDI Take"导入路径（否则走旧音高线导入）。 */
            asMidiTake?: boolean;
            /** 导入后是否作为音高来源。 */
            midiPitchSource?: boolean;
        },
        { dispatch, rejectWithValue, getState },
    ) => {
        // 取消闸门：撤销 / 跳转历史 / 打开工程后，在途的建轨 / 导入命令落地时
        // 后端可能凭空造出 Track（见 importCancellation）。
        const importGen = currentImportGeneration();
        await webApi.beginUndoGroup("import_midi");
        const importRun = registerImportRun();
        try {
            if (isImportCancelled(importGen)) {
                return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
            }
            // 必须在发起导入前捕获现有 clip id 集合（契约见 openVocalShifterFromDialog）：
            // await 期间其他 thunk 的 fulfilled 可能已把新 clip 写进 state，
            // 事后取差集会漏掉真正新增的 clip。
            const beforeClipIds = new Set(selectClips(getState() as SessionRoot).map((c) => c.id));
            let targetTrackId: string | undefined;
            if (payload.trackId === null || payload.trackId === undefined) {
                const state = getState() as SessionRoot;
                const beforeIds = new Set(selectTracks(state).map((t) => t.id));
                const added = await dispatch(
                    addTrackRemote({ name: undefined, parentTrackId: null }),
                ).unwrap();
                targetTrackId =
                    added.tracks.find((t) => !beforeIds.has(t.id))?.id ??
                    added.selected_track_id ??
                    added.tracks[added.tracks.length - 1]?.id ??
                    undefined;
            } else {
                targetTrackId = payload.trackId;
            }
            // 建轨在途期间被撤销：不要继续往即将消失的轨道上灌 clip。
            if (isImportCancelled(importGen)) {
                return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
            }

            const imported = payload.asMidiTake
                ? await webApi.importMidiAsTake(
                      payload.midiPath,
                      payload.trackIndices,
                      targetTrackId,
                      payload.startSec ?? 0,
                      payload.multiTrackMerge,
                      payload.noteBpmMode,
                      payload.specifiedBpm,
                      payload.importBpmAsProject,
                      payload.clipboardGuid,
                      payload.closeLeadingGap,
                      payload.midiPitchSource ?? false,
                  )
                : await webApi.importMidiAsClip(
                      payload.midiPath,
                      payload.trackIndices,
                      targetTrackId,
                      payload.startSec ?? 0,
                      payload.fillGaps,
                      payload.multiTrackMerge,
                      payload.noteBpmMode,
                      payload.specifiedBpm,
                      payload.importBpmAsProject,
                      payload.clipboardGuid,
                      payload.closeLeadingGap,
                      payload.importAsTempoMap,
                      payload.importTempo,
                      payload.importTimeSignature,
                      payload.importKeySignature,
                  );
            if (isImportCancelled(importGen)) {
                return { ok: true, canceled: true, imported: null, newClipIds: [] as string[] };
            }
            if (!(imported as { ok?: boolean }).ok) {
                const errMsg =
                    (imported as { missing_files?: string[] }).missing_files?.[0] ??
                    "import_midi_clip_failed";
                return rejectWithValue(errMsg);
            }
            const result = imported as { clips?: Array<{ id?: string }> };
            const newClipIds = (result.clips ?? [])
                .map((c) => c.id)
                .filter((id): id is string => !!id && !beforeClipIds.has(id));
            return { ok: true, imported, newClipIds };
        } catch (err) {
            return rejectWithValue(err instanceof Error ? err.message : "import_midi_clip_failed");
        } finally {
            importRun.finish();
            endUndoGroupQuietly();
        }
    },
);

/**
 * **没有对话框**的 MIDI 导入（拖放 / 文件菜单 / 文件浏览器的默认路径）。
 *
 * 旧流程要先回答五个问题（哪条轨道 / 导到哪里 / 用什么角色 / 用什么 BPM /
 * 要不要顺带导 tempo map）才肯落下一个片段 —— 而用户拖一个 .mid 进来时想的是
 * "放下它"。默认值集中在 `MIDI_DIRECT_IMPORT`，轨道集取"文件里所有含音符的轨道"。
 *
 * 角色是 `midi_take`：**音高参考是一个内容角色，不是导入目标**。想改随时可以在
 * 片段右键菜单里转，不需要在导入前决定。
 *
 * @returns `clipId` —— 这次导入新建的那一条。独立 App 由回包里的 clip 列表算出；
 * 插件用宿主回执的 `imported_clip_id`（宿主自己造 item，身份只有它知道）。调用方
 * **不得**拿它去改写 MIDI 编辑器的绑定：导入是数据操作，不是「打开某物」。
 */
export const importMidiDirectRemote = createAsyncThunk(
    "session/importMidiDirectRemote",
    async (
        payload: { midiPath: string; trackId: string | null; startSec: number },
        { dispatch },
    ) => {
        const listed = await paramsApi.getMidiTracks(payload.midiPath);
        const plan = listed.ok
            ? planMidiDirectImport({
                  midiPath: payload.midiPath,
                  tracks: listed.tracks ?? [],
                  trackId: payload.trackId,
                  startSec: payload.startSec,
              })
            : null;
        // 文件里一个音符都没有：不建空片段。
        if (!plan) {
            return { ok: false as const, clipId: null, trackCount: 0, notesCount: 0 };
        }

        if (hostMode() === "plugin") {
            const created = await webApi.importMidiAsHostTake(
                plan.midiPath,
                plan.trackIndices,
                plan.trackId ?? undefined,
                plan.startSec,
                MIDI_DIRECT_IMPORT.multiTrackMerge,
                MIDI_DIRECT_IMPORT.noteBpmMode,
                undefined,
                false,
                undefined,
                MIDI_DIRECT_IMPORT.closeLeadingGap,
                MIDI_DIRECT_IMPORT.midiPitchSource,
            );
            /*
             * 【只带回身份，不碰工作台】宿主已经在自己的工程里造出了 item，并会
             * 把新清单推给我们（这条命令在宿主侧会追加一次 `get_timeline_state`）。
             * 这里只把「新建的是哪一条」如实交出去 —— 打开编辑器是用户的动作
             * （双击片段），不是导入的副作用（产品决定：导入不自动打开编辑器）。
             */
            const createdClipId = (created as { imported_clip_id?: string }).imported_clip_id;
            return {
                ok: true as const,
                clipId: createdClipId ?? null,
                trackCount: plan.trackIndices.length,
                notesCount: plan.notesCount,
            };
        }

        const result = await dispatch(
            importMidiAsClip({
                midiPath: plan.midiPath,
                trackIndices: plan.trackIndices,
                trackId: plan.trackId,
                startSec: plan.startSec,
                fillGaps: MIDI_DIRECT_IMPORT.fillGaps,
                multiTrackMerge: MIDI_DIRECT_IMPORT.multiTrackMerge,
                noteBpmMode: MIDI_DIRECT_IMPORT.noteBpmMode,
                closeLeadingGap: MIDI_DIRECT_IMPORT.closeLeadingGap,
                asMidiTake: MIDI_DIRECT_IMPORT.asMidiTake,
                midiPitchSource: MIDI_DIRECT_IMPORT.midiPitchSource,
            }),
        ).unwrap();
        const clipId = (result as { newClipIds?: string[] } | null)?.newClipIds?.[0] ?? null;
        return {
            ok: true as const,
            clipId,
            trackCount: plan.trackIndices.length,
            notesCount: plan.notesCount,
        };
    },
);
