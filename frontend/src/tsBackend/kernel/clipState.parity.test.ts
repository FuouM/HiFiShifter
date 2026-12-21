/**
 * Clip-state parity with the kernel (stage D2b): `tests/fixtures/ts-port/clip-state-trace.json`
 * holds a script of clip state patches, splits (plain and with the split transition) and bulk
 * duplicates run on the `v4-midi-legacy` project (pinned by `tests/ts_port_clip_state.rs`).
 * The TS port replays it and must give the same results and the same state hashes.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/clip-state-trace.json?raw";
import { decode } from "../serde/codec.ts";
import type { DuplicateClipsBulkPayload, TimelineState } from "../serde/kernelSchema.gen.ts";
import { toJsonText } from "../serde/ser.ts";
import type { Wire } from "../serde/wire.ts";
import { blake3Hex } from "./blake3.ts";
import {
    bulkClipPatchesFromWire,
    clipPatchFromWire,
    patchClipState,
    patchClipsState,
    type ClipPolicy,
} from "./clipPatch.ts";
import { duplicateClipsBulk } from "./duplicate.ts";
import {
    canSplitAt,
    splitClip,
    splitClipsAt,
    splitClipWithTransition,
    splitTransitionOptions,
    type SplitTransitionSettings,
} from "./split.ts";
import { draw, Names, seed, stateValue } from "./testing/parityTrace.ts";
import { selectTrack } from "./tracks.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };

function run(tl: TimelineState, names: Names, op: Op): unknown {
    const id = (key: string) => names.id(op[key] as string);
    const ids = (key: string) => (op[key] as string[]).map(names.id);
    const transition = () =>
        op.transition === null
            ? null
            : splitTransitionOptions(op.transition as SplitTransitionSettings);
    switch (op.op) {
        case "draw":
            draw(tl, id("root"), op.key as string, op.first as number, op.values as number[]);
            return null;
        case "patch":
            patchClipState(tl, id("clip"), clipPatchFromWire(op.patch), op.policy as ClipPolicy);
            return null;
        case "patches": {
            const updates = bulkClipPatchesFromWire(op.updates).map((u) => ({
                ...u,
                clipId: names.id(u.clipId),
            }));
            patchClipsState(tl, updates, op.policy as ClipPolicy);
            return null;
        }
        case "can_split":
            return canSplitAt(tl, id("clip"), op.sec as number);
        case "split": {
            const opts = transition();
            const sec = op.sec as number;
            return opts === null
                ? splitClip(tl, id("clip"), sec)
                : splitClipWithTransition(tl, id("clip"), sec, opts);
        }
        case "split_many":
            splitClipsAt(tl, ids("clips"), op.sec as number, transition());
            return null;
        case "set_group": {
            const clips = new Set(ids("clips"));
            for (const c of tl.clips) if (clips.has(c.id)) c.group_id = op.group as string;
            return null;
        }
        case "dup": {
            const p = decode(
                "DuplicateClipsBulkPayload",
                op.payload as Wire,
                "payload",
            ) as DuplicateClipsBulkPayload;
            p.source_clip_ids = p.source_clip_ids.map(names.id);
            const mode = p.track_mode;
            if (typeof mode === "object" && mode.variant === "ExplicitMapping")
                mode.mapping = Object.fromEntries(
                    Object.entries(mode.mapping).map(([k, v]) => [names.id(k), names.id(v)]),
                );
            return duplicateClipsBulk(tl, p);
        }
        case "select_track":
            selectTrack(tl, id("track"));
            return null;
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

describe("clip state, splits and duplicates", () => {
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
