/**
 * Import-merge parity with the kernel (stage E4a): `tests/fixtures/ts-port/interchange-merge-trace.json`
 * holds a script of literal param merges in each mode, an `.rpp` import merged with `Replace`,
 * and REAPER clipboard pastes at the target derived from the timeline (pinned by
 * `tests/ts_port_interchange_merge.rs`). Every step must give the same result and state hash.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/interchange-merge-trace.json?raw";
import { decode } from "../../serde/codec.ts";
import type { TimelineState, TrackParamsState } from "../../serde/kernelSchema.gen.ts";
import { toJsonText } from "../../serde/ser.ts";
import { parseJsonWire } from "../../serde/wire.ts";
import { blake3Hex } from "../blake3.ts";
import { PathOps } from "../host.ts";
import { memoryFs, type MemoryFs } from "../memoryFs.ts";
import { DASHED_UUID, FIXTURES, Names, seed, stateValue } from "../testing/parityTrace.ts";
import {
    mergeImport,
    pitchSourceRoots,
    reaperPasteTarget,
    tracksWithPitchOffset,
    type ParamsMerge,
} from "./merge.ts";
import { importReaperClipboard, importRpp, type ImportEnv } from "./reaper/import.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };
const MEDIA_DIR = "ts-port/reaper";

/** The fixture folder's `ts-port/reaper` files, under the virtual fixture folder. */
async function fixtureFs(): Promise<MemoryFs> {
    const nodeFs = (await import(/* @vite-ignore */ "node:fs" as string)) as {
        readdirSync(path: string, options: { recursive: true }): string[];
        statSync(path: string): { isFile(): boolean };
        readFileSync(path: string): Uint8Array;
    };
    const root = new URL(
        `../../../../../backend/hifishifter-kernel/tests/fixtures/${MEDIA_DIR}/`,
        import.meta.url,
    ).pathname;
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    for (const rel of nodeFs.readdirSync(root, { recursive: true })) {
        if (!nodeFs.statSync(root + rel).isFile()) continue;
        fs.writeFile(
            `${FIXTURES}/${MEDIA_DIR}/${rel}`,
            new Uint8Array(nodeFs.readFileSync(root + rel)),
        );
    }
    return fs;
}

/** The generated `MIDI <uuid>` names, made stable (as the Rust test does). */
function normalize(tl: TimelineState): void {
    const fix = (name: string) =>
        name.startsWith("MIDI ") && DASHED_UUID.test(name.slice(5)) ? "MIDI #auto" : name;
    for (const clip of tl.clips) {
        clip.name = fix(clip.name);
        for (const take of clip.takes) take.name = fix(take.name);
    }
}

function literalParams(names: Names, raw: Record<string, Record<string, unknown>>) {
    const out: Record<string, TrackParamsState> = {};
    for (const [key, value] of Object.entries(raw)) {
        const p = decode(
            "TrackParamsState",
            parseJsonWire(JSON.stringify(value)),
        ) as TrackParamsState;
        if ("pending_pitch_offset" in value)
            p.pending_pitch_offset = value.pending_pitch_offset as number[] | null;
        out[names.id(key)] = p;
    }
    return out;
}

async function run(tl: TimelineState, names: Names, op: Op, env: ImportEnv): Promise<unknown> {
    switch (op.op) {
        case "params": {
            const params = literalParams(
                names,
                op.params as Record<string, Record<string, unknown>>,
            );
            const compose = tracksWithPitchOffset(params);
            mergeImport(tl, [], [], params, op.mode as ParamsMerge, compose);
            return { compose };
        }
        case "select":
            tl.selected_track_id = names.id(op.track as string);
            tl.playhead_sec = op.playhead as number;
            return null;
        case "rpp": {
            const out = await importRpp(
                `${FIXTURES}/${MEDIA_DIR}/project.rpp`,
                op.asPitchSource as boolean,
                env,
            );
            if (!out.ok) throw new Error(out.error);
            const imported = out.value.timeline;
            normalize(imported);
            names.noteTimeline(imported);
            mergeImport(
                tl,
                imported.tracks,
                imported.clips,
                imported.params_by_root_track,
                "replace",
                [],
            );
            return { created: imported.clips.length, roots: pitchSourceRoots(tl) };
        }
        case "paste": {
            const target = reaperPasteTarget(tl);
            const text = (op.text as string).split("<fixtures>").join(FIXTURES);
            const out = await importReaperClipboard(
                new TextEncoder().encode(text),
                target,
                op.asPitchSource as boolean,
                env,
            );
            if (!out.ok) return { error: out.error };
            const imported = out.value.timeline;
            normalize(imported);
            names.noteTimeline(imported);
            const compose = tracksWithPitchOffset(imported.params_by_root_track);
            mergeImport(
                tl,
                imported.tracks,
                imported.clips,
                imported.params_by_root_track,
                "reaper_paste",
                compose,
            );
            return {
                target: [
                    target.selectedTrackIdx,
                    target.nextTrackOrder,
                    target.orderedTrackVolumes,
                ],
                compose,
                created: imported.clips.length,
                skipped: out.value.skipped_files,
                roots: pitchSourceRoots(tl),
            };
        }
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

describe("import merge", () => {
    it(
        "replays the kernel's merges with the same results and states",
        { timeout: 120_000 },
        async () => {
            const env: ImportEnv = {
                fs: await fixtureFs(),
                paths: new PathOps("posix"),
                loopNewClipsDefault: true,
            };
            const tl = await seed();
            const names = new Names();
            names.noteTimeline(tl);
            expect(fixture.trace).toHaveLength(fixture.script.length);
            for (const [step, op] of fixture.script.entries()) {
                const result = await run(tl, names, op, env);
                names.noteTimeline(tl);
                const expected = fixture.trace[step];
                const label = `step ${step} (${op.op})`;
                expect(names.renameJson(result) ?? null, label).toEqual(expected.result);
                const text = toJsonText(names.rename(stateValue(tl)), { asValue: true });
                const hash = blake3Hex(new TextEncoder().encode(text));
                expect(hash, label).toBe(expected.state_blake3);
            }
        },
    );
});
