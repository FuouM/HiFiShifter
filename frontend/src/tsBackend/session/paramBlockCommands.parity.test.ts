/**
 * Parameter block parity with the kernel (stage D2c-5): `tests/fixtures/ts-port/
 * param-blocks-trace.json` holds `get_param_block_view`, `set_param_block_edits` (CAS, curve
 * patches, v1 `groupedFrom`) and `restore_game_param_blocks` runs over syllable analysis,
 * GAME baselines and MIDI notes under reverse, rate and loop geometry, pinned by
 * `backend/hifishifter-kernel/tests/ts_port_param_blocks.rs`. The TS session replays them
 * through its commands and must give the same replies, summary and state hash.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/param-blocks-trace.json?raw";
import { blake3Hex } from "../kernel/blake3.ts";
import { syncTakeFromFlat } from "../kernel/clip.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { f32 } from "../kernel/numeric.ts";
import { rootPitchLayoutKey } from "../kernel/paramFrames.ts";
import { Names, seed, stateText } from "../kernel/testing/parityTrace.ts";
import { decode } from "../serde/codec.ts";
import type {
    GameBlockBaseline,
    TakeSyllableAnalysis,
    TimelineState,
} from "../serde/kernelSchema.gen.ts";
import type { Wire } from "../serde/wire.ts";
import { compareCodePoints } from "../kernel/numeric.ts";
import {
    getParamBlockView,
    restoreGameParamBlocks,
    setParamBlockEdits,
} from "./paramBlockCommands.ts";
import { Session } from "./session.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    summary: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };

function outcome(f: () => unknown): unknown {
    try {
        return f();
    } catch (e) {
        return { error: (e as Error).message };
    }
}

function run(session: Session, names: Names, op: Op): unknown {
    const tl = session.timeline;
    const root = () => names.id(op.root as string);
    switch (op.op) {
        case "geom": {
            const clip = tl.clips.find((c) => c.id === names.id(op.clip as string))!;
            for (const [key, v] of Object.entries(op.set as Record<string, unknown>)) {
                (clip as unknown as Record<string, unknown>)[key] =
                    key === "playback_rate" ? f32(v as number) : v;
            }
            syncTakeFromFlat(clip);
            return null;
        }
        case "analysis": {
            const clip = tl.clips.find((c) => c.id === names.id(op.clip as string))!;
            const take = clip.takes.find((t) => t.id === names.id(op.take as string))!;
            if ("syllable" in op)
                take.syllable_analysis =
                    op.syllable === null
                        ? null
                        : (decode(
                              "TakeSyllableAnalysis",
                              op.syllable as Wire,
                          ) as TakeSyllableAnalysis);
            if ("baseline" in op)
                take.game_block_baseline =
                    op.baseline === null
                        ? null
                        : (decode("GameBlockBaseline", op.baseline as Wire) as GameBlockBaseline);
            return null;
        }
        case "get":
            return outcome(() => getParamBlockView(session, { rootTrackId: root() }));
        case "set": {
            const signature =
                op.expectedGeometrySignature === "<current>"
                    ? rootPitchLayoutKey(tl, root())
                    : op.expectedGeometrySignature;
            return outcome(() =>
                setParamBlockEdits(session, {
                    rootTrackId: root(),
                    expectedEditRevision: op.expectedEditRevision,
                    edits: op.edits,
                    curvePatches: op.curvePatches,
                    expectedCurveRevision: op.expectedCurveRevision,
                    expectedGeometrySignature: signature,
                }),
            );
        }
        case "restore":
            return outcome(() =>
                restoreGameParamBlocks(session, { rootTrackId: root(), ranges: op.ranges }),
            );
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

function summary(tl: TimelineState, names: Names): unknown {
    const rows = Object.entries(tl.params_by_root_track)
        .filter(([, params]) => params.param_block_edits.blocks.length > 0)
        .map(([root, params]): [string, string] => {
            const edits = params.param_block_edits;
            return [
                names.name(root),
                `rev=${edits.revision} blocks=${edits.blocks.length} curves=${Object.keys(params.extra_curves).length}`,
            ];
        })
        .sort((a, b) => compareCodePoints(a[0], b[0]));
    return { edit_sets: Object.fromEntries(rows) };
}

describe("parameter block commands", () => {
    it("replays the kernel's param block views, edits and GAME restores", async () => {
        const session = new Session({ fs: memoryFs({ flavor: "posix", cwd: "/" }) });
        session.timeline = await seed();
        const events: unknown[] = [];
        session.listen("param_block_view_updated", (p) => events.push(p));
        const names = new Names();
        names.noteTimeline(session.timeline);
        let last: unknown = null;
        for (const [step, op] of fixture.script.entries()) {
            const result = run(session, names, op);
            names.noteTimeline(session.timeline);
            const expected = fixture.trace[step];
            const label = `step ${step} (${JSON.stringify(op).slice(0, 120)})`;
            expect(names.renameJson(result), label).toEqual(expected.result);
            const now = summary(session.timeline, names);
            const shown = JSON.stringify(now) === JSON.stringify(last) ? null : now;
            last = now;
            expect(shown, label).toEqual(expected.summary);
            const text = stateText(names, session.timeline);
            expect(blake3Hex(new TextEncoder().encode(text)), label).toBe(expected.state_blake3);
        }
        // Every successful set / restore announced its view.
        const announced = fixture.trace.filter(
            (s, i) =>
                ["set", "restore"].includes(fixture.script[i].op) &&
                (s.result as { ok?: boolean }).ok === true,
        ).length;
        expect(events.length).toBe(announced);
    });
});
