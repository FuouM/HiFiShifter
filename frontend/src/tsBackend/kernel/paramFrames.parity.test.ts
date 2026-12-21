/**
 * Parameter-frame parity with the kernel (stage D2c-1): `tests/fixtures/ts-port/
 * param-frames-trace.json` holds a script of `get_param_frames`, `set_param_frames`,
 * `restore_param_frames`, `get_static_param` and `set_static_param` calls on the
 * `v4-midi-legacy` project (pinned by `tests/ts_port_param_frames.rs`). The TS commands replay
 * it and must give the same payloads, history operations, dirty marks (the app also bumps the revision on a checkpoint;
 * the kernel host counts `mark_dirty` alone) and state hashes.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/param-frames-trace.json?raw";
import {
    getParamFrames,
    getStaticParam,
    restoreParamFrames,
    setParamFrames,
    setStaticParam,
} from "../session/paramCommands.ts";
import { Session } from "../session/session.ts";
import { blake3Hex } from "./blake3.ts";
import { memoryFs } from "./memoryFs.ts";
import { Names, seed, stateText } from "./testing/parityTrace.ts";

type Op = Record<string, unknown> & { op: string; track: string; param: string };
interface Step {
    result: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };

/** `"nan"`, `"inf"` and `"-inf"` stand for the values JSON cannot hold. */
function float(v: unknown): number {
    if (v === "nan") return NaN;
    if (v === "inf") return Infinity;
    if (v === "-inf") return -Infinity;
    return v as number;
}

const opt = <T>(v: unknown) => (v === undefined ? null : (v as T));

function call(session: Session, names: Names, op: Op): unknown {
    const track = names.id(op.track);
    const start = op.start as number;
    const checkpoint = opt<boolean>(op.checkpoint);
    switch (op.op) {
        case "get": {
            const payload = getParamFrames(session, {
                trackId: track,
                param: op.param,
                startFrame: start,
                frameCount: op.count as number,
                stride: opt(op.stride),
                binary: opt(op.binary),
                withSentinel: opt(op.sentinel),
            });
            delete payload.pitch_edit_backend_available;
            return payload;
        }
        case "set":
            return setParamFrames(
                session,
                track,
                op.param,
                start,
                (op.values as unknown[]).map((v) => Math.fround(float(v))),
                checkpoint,
                opt(op.present),
            );
        case "restore":
            return restoreParamFrames(
                session,
                track,
                op.param,
                start,
                op.count as number,
                checkpoint,
            );
        case "static_get":
            return getStaticParam(session, track, op.param);
        case "static_set":
            return setStaticParam(session, track, op.param, op.value as number, checkpoint);
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

describe("parameter frames", () => {
    it(
        "replays the kernel's parameter commands with the same payloads and states",
        { timeout: 120_000 },
        async () => {
            const session = new Session({ fs: memoryFs({ flavor: "posix", cwd: "/" }) });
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
                const result = call(session, names, op);
                names.noteTimeline(session.timeline);
                const expected = fixture.trace[step];
                const label = `step ${step} (${op.op} ${op.track} ${op.param})`;
                expect(
                    names.renameJson({
                        result,
                        history,
                        dirty,
                    }),
                    label,
                ).toEqual(expected.result);
                const text = stateText(names, session.timeline);
                expect(blake3Hex(new TextEncoder().encode(text)), label).toBe(
                    expected.state_blake3,
                );
            }
        },
    );
});
