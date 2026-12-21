/**
 * Clip-edit parity with the kernel (stage D2a): `tests/fixtures/ts-port/clip-edits-trace.json`
 * holds a script of clip moves, ripple edits, gap closing, linked parameter curves and clip
 * groups run on the `v4-midi-legacy` project (pinned by `tests/ts_port_clip_edits.rs`). The
 * TS port replays it and must give the same results and the same state hashes.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/clip-edits-trace.json?raw";
import { typeDefault } from "../serde/codec.ts";
import type { TimelineState, TrackParamsState } from "../serde/kernelSchema.gen.ts";
import { toJsonText } from "../serde/ser.ts";
import { blake3Hex } from "./blake3.ts";
import {
    closeTrackGapsMoves,
    groupClips,
    moveClipPayloadFromWire,
    moveClips,
    moveClipsWithRipple,
    removeClipsWithRipple,
    rippleModeFrom,
    toggleGroupDisabled,
    ungroupClips,
    type MoveClipPayload,
} from "./clipMoves.ts";
import {
    applyLinkedParamsToClip,
    extractClipLinkedParams,
    linkedParamsFromWire,
    linkedParamsToWire,
} from "./linkedParams.ts";
import { f32 } from "./numeric.ts";
import { Names, seed, stateValue } from "./testing/parityTrace.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };

/** The test-only `draw` op of the Rust test: values written into a root's curve. */
function draw(tl: TimelineState, root: string, key: string, first: number, values: number[]) {
    const entry = (tl.params_by_root_track[root] ??= typeDefault(
        "TrackParamsState",
    ) as TrackParamsState);
    let curve: number[];
    let pad = 0;
    if (key === "pitch_edit") {
        entry.pitch_edit_user_modified = true;
        curve = entry.pitch_edit;
    } else if (key === "tension_edit") {
        curve = entry.tension_edit;
    } else {
        const param = key.slice("extra:".length);
        pad = param === "volume" || param === "breath_gain" ? 1 : param === "dyn" ? -1 : 0;
        curve = entry.extra_curves[param] ??= [];
    }
    while (curve.length < first + values.length) curve.push(pad);
    values.forEach((v, i) => (curve[first + i] = f32(v)));
}

function run(tl: TimelineState, names: Names, op: Op): unknown {
    const id = (key: string) => names.id(op[key] as string);
    const ids = (key: string) => (op[key] as string[]).map(names.id);
    const moves = (): MoveClipPayload[] =>
        (op.moves as unknown[]).map((raw) => {
            const m = moveClipPayloadFromWire(raw);
            m.clip_id = names.id(m.clip_id);
            if (m.track_id) m.track_id = names.id(m.track_id);
            return m;
        });
    const ripple = () => ({
        mode: rippleModeFrom(true, op.mode as string),
        linkParams: op.link as boolean,
    });
    switch (op.op) {
        case "draw":
            draw(tl, id("root"), op.key as string, op.first as number, op.values as number[]);
            return null;
        case "get_linked": {
            const linked = extractClipLinkedParams(tl, id("clip"));
            return linked === null ? null : linkedParamsToWire(linked, true);
        }
        case "apply_linked":
            return applyLinkedParamsToClip(tl, id("clip"), linkedParamsFromWire(op.linked));
        case "move":
            moveClips(tl, moves(), op.linked as boolean);
            return null;
        case "move_ripple":
            return [...moveClipsWithRipple(tl, moves(), op.linked as boolean, ripple())].sort();
        case "remove_ripple":
            return [...removeClipsWithRipple(tl, ids("clips"), ripple())].sort();
        case "close_gaps": {
            const plan = closeTrackGapsMoves(tl, id("track"), op.from as number);
            if (plan.length > 0) moveClips(tl, plan, op.link as boolean);
            return plan.length;
        }
        case "group":
            groupClips(tl, ids("clips"));
            return null;
        case "ungroup":
            ungroupClips(tl, ids("clips"));
            return null;
        case "toggle_group":
            return toggleGroupDisabled(tl, id("group"));
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

describe("clip edits", () => {
    it(
        "replay the kernel's script with the same results and states",
        { timeout: 120_000 },
        async () => {
            const tl = await seed();
            const names = new Names();
            names.noteTimeline(tl);
            expect(fixture.trace).toHaveLength(fixture.script.length);
            fixture.script.forEach((op, step) => {
                const result = run(tl, names, op);
                names.noteTimeline(tl);
                const expected = fixture.trace[step];
                const label = `step ${step} (${op.op})`;
                expect(names.renameJson(result) ?? null, label).toEqual(expected.result);
                const text = toJsonText(names.rename(stateValue(tl)), { asValue: true });
                const hash = blake3Hex(new TextEncoder().encode(text));
                expect(hash, label).toBe(expected.state_blake3);
            });
        },
    );
});
