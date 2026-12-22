/**
 * Glue parity with the kernel (stage D2c-6): `tests/fixtures/ts-port/glue-trace.json` and
 * `glue-no-info-trace.json` hold `glue_clips` runs (the bake plan, audio glue with and without
 * a baked source, pitch-reference glue), pinned by
 * `backend/hifishifter-kernel/tests/ts_port_glue.rs`. The TS session replays them through
 * `glue_clips`, the baked files handed in through `SessionHost.bakeGlue`, and must give the
 * same plans, summary and state hash.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/glue-trace.json?raw";
import noInfoText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/glue-no-info-trace.json?raw";
import { blake3Hex } from "../kernel/blake3.ts";
import { syncTakeFromFlat } from "../kernel/clip.ts";
import type { BakedGlueSource, GlueBakePlan } from "../kernel/glue.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { clipPitchSourceNotes } from "../kernel/pitchReference.ts";
import { Names, seed, stateText } from "../kernel/testing/parityTrace.ts";
import type { Clip, TimelineState } from "../serde/kernelSchema.gen.ts";
import { formatFloat } from "../serde/ser.ts";
import { glueClipsCommand } from "./glueCommands.ts";
import { Session } from "./session.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    summary: unknown;
    state_blake3: string;
}
interface Fixture {
    script: Op[];
    trace: Step[];
}

/** Rust's `{}` of an f64 and of an f32. */
const display = (v: number) => (Number.isInteger(v) ? String(v) : formatFloat(v, "f64"));
const displayF32 = (v: number) => (Number.isInteger(v) ? String(v) : formatFloat(v, "f32"));

interface BakedJson {
    path: string;
    info: {
        sample_rate: number;
        total_frames: number;
        duration_sec: number;
        channels: number;
        preview: number[];
    } | null;
}

let nextBake: BakedJson | null = null;
let plans: GlueBakePlan[] = [];
let schedules: string[] = [];

function toBaked(v: BakedJson | null): BakedGlueSource | null {
    if (v === null) return null;
    const i = v.info;
    return {
        path: v.path,
        info:
            i === null
                ? null
                : {
                      sampleRate: i.sample_rate,
                      totalFrames: i.total_frames,
                      durationSec: i.duration_sec,
                      channels: i.channels,
                      waveformPreview: i.preview,
                  },
    };
}

async function run(session: Session, names: Names, op: Op): Promise<unknown> {
    const tl = session.timeline;
    switch (op.op) {
        case "geom": {
            const clip = tl.clips.find((c) => c.id === names.id(op.clip as string))!;
            for (const [key, v] of Object.entries(op.set as Record<string, unknown>)) {
                (clip as unknown as Record<string, unknown>)[key] =
                    key === "track_id" ? names.id(v as string) : v;
            }
            syncTakeFromFlat(clip);
            return null;
        }
        case "glue": {
            nextBake = op.baked as BakedJson | null;
            plans = [];
            await glueClipsCommand(session, {
                clipIds: (op.clips as string[]).map((c) => names.id(c)),
            });
            const plan = plans[0];
            return {
                plan:
                    plan === undefined
                        ? null
                        : {
                              track: names.name(plan.trackId),
                              start_sec: plan.startSec,
                              end_sec: plan.endSec,
                              clips: [...plan.clipIds].map(names.name).sort(),
                          },
            };
        }
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

function clipLine(c: Clip, n: (id: string) => string): string {
    const notes = clipPitchSourceNotes(c) ?? [];
    const src = c.source_path === null ? "None" : `Some("${c.source_path.split("/").at(-1)}")`;
    const shown = notes
        .slice(0, 8)
        .map((e) => `[${display(e.start_sec)}..${display(e.end_sec)} ${displayF32(e.note)}]`)
        .join("");
    return (
        `${n(c.id)} on ${n(c.track_id)} ${display(c.start_sec)}+${display(c.length_sec)} ` +
        `src=${src} takes=${c.takes.length} notes=${notes.length} ${shown}`
    );
}

function summary(tl: TimelineState, names: Names): unknown {
    return {
        clips: tl.clips.map((c) => clipLine(c, names.name)),
        project_sec: tl.project_sec,
        selected: tl.selected_clip_id === null ? null : names.name(tl.selected_clip_id),
    };
}

async function replay(fixture: Fixture): Promise<void> {
    const session = new Session({
        fs: memoryFs({ flavor: "posix", cwd: "/" }),
        bakeGlue: async (_tl, plan) => {
            plans.push(plan);
            return toBaked(nextBake);
        },
        schedulePitchOrig: (root) => schedules.push(root),
    });
    session.timeline = await seed();
    const names = new Names();
    names.noteTimeline(session.timeline);
    let last: unknown = null;
    for (const [step, op] of fixture.script.entries()) {
        const result = await run(session, names, op);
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
}

describe("glue_clips", () => {
    it("replays the kernel's glue trace", async () => {
        await replay(JSON.parse(fixtureText) as Fixture);
    });

    it("replays a bake whose info could not be read", async () => {
        await replay(JSON.parse(noInfoText) as Fixture);
    });

    it("checkpoints and schedules the roots only for a real glue", async () => {
        const session = new Session({
            fs: memoryFs({ flavor: "posix", cwd: "/" }),
            schedulePitchOrig: (root) => schedules.push(root),
        });
        session.timeline = await seed();
        const names = new Names();
        names.noteTimeline(session.timeline);
        schedules = [];
        const before = session.history.records.length;
        await glueClipsCommand(session, { clipIds: [names.id("clip_audio"), "nope"] });
        expect(session.history.records.length).toBe(before);
        expect(schedules).toEqual([]);
        // No bake hook: the first clip's source over the merged span.
        const payload = await glueClipsCommand(session, {
            clipIds: [names.id("clip_follow"), names.id("clip_audio")],
        });
        expect(session.history.records.length).toBeGreaterThan(before);
        expect(schedules).toEqual([names.id("track_bus")]);
        expect(payload.project).toBeDefined();
        const glued = session.timeline.clips.at(-1)!;
        expect([glued.name, glued.start_sec, glued.length_sec]).toEqual(["Glued", 1, 6]);
        expect(glued.source_path?.endsWith("a.wav")).toBe(true);
    });
});
