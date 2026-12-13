/**
 * MIDI-as-clip import thunk.
 * Re-exported by `thunks/importThunks.ts`; import from there.
 */

import { createAsyncThunk } from "@reduxjs/toolkit";
import { webApi } from "../../../../services/webviewApi";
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

            const imported = await webApi.importMidiAsClip(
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
