/**
 * Undo history parity with the kernel: `tests/fixtures/ts-port/history-trace.json` holds a
 * script of checkpoints, jumps and selection notes and the kernel's history after each step
 * (`tests/ts_port_history.rs`). The TS port replays the script and must give the same trace.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/history-trace.json?raw";
import { defaultTimelineState } from "./defaults.ts";
import {
    checkpoint,
    emptyHistory,
    historyDepths,
    jump,
    type HistoryJumpIntent,
    type TimelineHistory,
} from "./history.ts";

interface Op {
    op: "checkpoint" | "jump" | "select";
    label?: string;
    bpm?: number;
    notes?: string | null;
    target?: number;
    intent?: HistoryJumpIntent;
    before?: Array<[number, number]>;
    after?: Array<[number, number]>;
    trace?: boolean;
}

const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: unknown[] };

const timeline = (bpm: number) => ({ ...defaultTimelineState(), bpm });
const f32Ranges = (r: Array<[number, number]>) =>
    r.map(([a, b]) => [Math.fround(a), Math.fround(b)] as [number, number]);

function stateOf(h: TimelineHistory) {
    const [undo, redo] = historyDepths(h);
    return {
        position: h.position,
        undo_depth: undo,
        redo_depth: redo,
        records: h.records.map((r) => ({
            label: r.label,
            bpm: r.state ? r.state.bpm : null,
            notes: r.notesMarkdown,
            selection: r.paramSelection
                ? { before: r.paramSelection.before, after: r.paramSelection.after }
                : null,
        })),
    };
}

describe("undo history", () => {
    it("replays the kernel's script to the same trace", () => {
        const h = emptyHistory();
        const trace: unknown[] = [];
        for (const op of fixture.script) {
            let result: unknown = null;
            if (op.op === "checkpoint") {
                const evicted = checkpoint(
                    h,
                    timeline(op.bpm!),
                    op.label!,
                    () => op.notes ?? null,
                    1,
                );
                result = { evicted };
            } else if (op.op === "jump") {
                const out = jump(h, timeline(op.bpm!), op.target!, op.intent!, op.notes ?? null);
                result = out
                    ? { bpm: out.state.bpm, notes: out.notes, selection: out.selection }
                    : null;
            } else {
                h.records[h.position].paramSelection = {
                    before: f32Ranges(op.before!),
                    after: f32Ranges(op.after!),
                };
            }
            if (op.trace !== false) trace.push({ result, history: stateOf(h) });
        }
        expect(trace).toEqual(fixture.trace);
    });
});
