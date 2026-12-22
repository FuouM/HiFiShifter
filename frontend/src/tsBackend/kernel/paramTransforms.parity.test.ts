/**
 * Whole-root curve transforms against the kernel (stage D2c-2): `tests/fixtures/ts-port/
 * param-transforms-trace.json` holds a script of `stretch_track_linked_params` and
 * `convert_mix_param` calls on the `v4-midi-legacy` project (pinned by
 * `tests/ts_port_param_transforms.rs`). The TS commands replay it and must give the same
 * results, history operations, dirty marks and state hashes.
 *
 * A `baseline` step stands in for dyn analysis: it writes a `dyn_orig` curve and marks it
 * current with the key the kernel computed (taken from the fixture), so the host reports no
 * pending analysis.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/param-transforms-trace.json?raw";
import type { StretchLinkedRange } from "./paramTransforms.ts";
import { convertMixParam, stretchTrackLinkedParams } from "../session/paramCommands.ts";
import { Session } from "../session/session.ts";
import { blake3Hex } from "./blake3.ts";
import { ensureParamsForRoot, targetParamFrames } from "./linkedParams.ts";
import { memoryFs } from "./memoryFs.ts";
import { DEFAULT_FRAME_PERIOD_MS } from "./defaults.ts";
import { draw, Names, seed, stateText } from "./testing/parityTrace.ts";
import { resolveRootTrackId } from "./timeline.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: { result: unknown };
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };

const floats = (v: unknown) =>
    (v as unknown[]).map((x) => Math.fround(x === "nan" ? NaN : (x as number)));

function call(session: Session, names: Names, op: Op, expected: Step): unknown {
    const id = (k: string) => names.id(op[k] as string);
    const tl = session.timeline;
    switch (op.op) {
        case "draw":
            draw(tl, id("root"), op.key as string, op.first as number, floats(op.values));
            return null;
        case "pitch_orig": {
            const entry = ensureParamsForRoot(tl, id("root"));
            floats(op.values).forEach((v, i) => (entry.pitch_orig[(op.first as number) + i] = v));
            return null;
        }
        case "baseline": {
            const root = resolveRootTrackId(tl, id("track"))!;
            const entry = ensureParamsForRoot(tl, root);
            const { key } = expected.result.result as { key: string };
            entry.dyn_orig = new Array<number>(targetParamFrames(tl, DEFAULT_FRAME_PERIOD_MS)).fill(
                0,
            );
            floats(op.values).forEach((v, i) => (entry.dyn_orig[(op.first as number) + i] = v));
            entry.dyn_orig_key = key;
            entry.dyn_orig_source_key = key;
            return { key };
        }
        case "stretch":
            return stretchTrackLinkedParams(
                session,
                id("track"),
                op.mappings as StretchLinkedRange[],
                (op.checkpoint as boolean | undefined) ?? null,
            );
        case "convert":
            return convertMixParam(
                session,
                id("track"),
                op.from as string,
                op.ranges as Array<{ startFrame: number; frameCount: number }>,
            );
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

describe("parameter transforms", () => {
    it(
        "replays the kernel's stretch mapping and mix conversion with the same states",
        { timeout: 120_000 },
        async () => {
            // The scheduler has nothing to do while the root's baseline is current.
            const session: Session = new Session({
                fs: memoryFs({ flavor: "posix", cwd: "/" }),
                scheduleDynOrig: (root): boolean =>
                    session.timeline.params_by_root_track[root]?.dyn_orig_key == null,
            });
            session.timeline = await seed();
            const history: string[] = [];
            const checkpoint = session.checkpointTimeline.bind(session);
            session.checkpointTimeline = (op: string) => {
                history.push(op);
                checkpoint(op);
            };
            let dirty = 0;
            const markParamsDirty = session.markParamsDirty.bind(session);
            session.markParamsDirty = () => {
                dirty += 1;
                markParamsDirty();
            };
            const names = new Names();
            names.noteTimeline(session.timeline);
            expect(fixture.trace).toHaveLength(fixture.script.length);
            for (const [step, op] of fixture.script.entries()) {
                history.length = 0;
                dirty = 0;
                const expected = fixture.trace[step];
                const result = call(session, names, op, expected);
                names.noteTimeline(session.timeline);
                const label = `step ${step} (${op.op} ${JSON.stringify(op.track ?? op.root)})`;
                expect(names.renameJson({ result, history, dirty }), label).toEqual(
                    expected.result,
                );
                const text = stateText(names, session.timeline);
                expect(blake3Hex(new TextEncoder().encode(text)), label).toBe(
                    expected.state_blake3,
                );
            }
        },
    );
});
