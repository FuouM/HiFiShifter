// Undo / redo / history-jump are cross-slice transactions: they may only replace the
// slices a timeline snapshot owns. Preference, preset, job and file-browser slices must
// keep their identity, or every subscriber to them re-renders on each undo.
import { describe, expect, it } from "vitest";
import type { UnknownAction } from "@reduxjs/toolkit";
import { appReducer } from "../../app/rootReducer";
import type { TimelineState } from "../../types/api";
import { redoRemote, setHistoryPositionRemote, undoRemote } from "./thunks/projectThunks";

const MAY_CHANGE: Record<string, true> = {
    document: true,
    selection: true,
    editPipeline: true,
    transport: true,
};

function snapshot(startSec: number, undoDepth: number, redoDepth: number) {
    return {
        ok: true,
        undo_depth: undoDepth,
        redo_depth: redoDepth,
        param_selection_restore: [[0, 10]],
        tracks: [{ id: "track", name: "Track", volume: 1, muted: false, solo: false }],
        clips: [
            {
                id: "clip",
                track_id: "track",
                name: "clip",
                start_sec: startSec,
                length_sec: 1,
                source_start_sec: 0,
                source_end_sec: 1,
                playback_rate: 1,
                gain: 1,
                muted: false,
            },
        ],
        selected_track_id: "track",
        selected_clip_id: "clip",
        playhead_sec: startSec,
        project_sec: 10,
        bpm: 120,
        disabled_group_ids: [],
    } as unknown as TimelineState;
}

type Thunk = typeof undoRemote | typeof redoRemote | typeof setHistoryPositionRemote;

const cases: Array<[string, Thunk, unknown]> = [
    ["undo", undoRemote, undefined],
    ["redo", redoRemote, undefined],
    ["history jump", setHistoryPositionRemote, 3],
];

describe("history transactions keep unrelated slices", () => {
    it.each(cases)("%s fulfilled replaces only snapshot-owned slices", (_name, thunk, arg) => {
        let state = appReducer(undefined, { type: "@@test/init" });
        state = appReducer(state, thunk.pending("req", arg as never) as UnknownAction);
        const before = state;
        const after = appReducer(
            before,
            thunk.fulfilled(snapshot(4, 2, 1) as never, "req", arg as never) as UnknownAction,
        );

        const changed = Object.keys(after).filter(
            (key) => after[key as keyof typeof after] !== before[key as keyof typeof before],
        );
        expect(changed.length).toBeGreaterThan(0);
        expect(changed.filter((key) => !MAY_CHANGE[key])).toEqual([]);
        expect(after.document.clips[0].startSec).toBe(4);
    });
});
