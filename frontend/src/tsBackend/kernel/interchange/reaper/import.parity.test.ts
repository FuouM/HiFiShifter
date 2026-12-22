/**
 * REAPER import parity with the kernel (stage E2): `tests/fixtures/ts-port/reaper-import.json`
 * holds a script of `.rpp` and clipboard imports (pinned by `tests/ts_port_reaper_import.rs`).
 * The project and its tiny WAVs are read from `tests/fixtures/ts-port/reaper/` into a memory
 * file system under the virtual fixture folder; every step must give the same skipped files,
 * tempo map and state hash as the kernel.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/reaper-import.json?raw";
import type { TimelineState } from "../../../serde/kernelSchema.gen.ts";
import { toIpcValue } from "../../../serde/ipcValue.ts";
import { toJsonText } from "../../../serde/ser.ts";
import { blake3Hex } from "../../blake3.ts";
import { PathOps } from "../../host.ts";
import { memoryFs, type MemoryFs } from "../../memoryFs.ts";
import { DASHED_UUID, FIXTURES, Names, runs, seed, stateValue } from "../../testing/parityTrace.ts";
import type { Result } from "../../takes.ts";
import {
    importReaperClipboard,
    importRpp,
    type ImportEnv,
    type ReaperImportResult,
} from "./import.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };
const MEDIA_DIR = "ts-port/reaper";
const UUID = DASHED_UUID;

/** The fixture folder's `ts-port/reaper` files, under the virtual fixture folder. */
async function fixtureFs(): Promise<MemoryFs> {
    const nodeFs = (await import(/* @vite-ignore */ "node:fs" as string)) as {
        readdirSync(path: string, options: { recursive: true }): string[];
        statSync(path: string): { isFile(): boolean };
        readFileSync(path: string): Uint8Array;
    };
    const root = new URL(
        `../../../../../../backend/hifishifter-kernel/tests/fixtures/${MEDIA_DIR}/`,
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
        name.startsWith("MIDI ") && UUID.test(name.slice(5)) ? "MIDI #auto" : name;
    for (const clip of tl.clips) {
        clip.name = fix(clip.name);
        for (const take of clip.takes) take.name = fix(take.name);
    }
}

/** `pending_pitch_offset` per root (serde skips it): length, non-zero runs, blake3 of f32 LE. */
function pitchOffsets(tl: TimelineState): Record<string, unknown> {
    const out: Record<string, unknown> = {};
    for (const [root, params] of Object.entries(tl.params_by_root_track)) {
        const values = params.pending_pitch_offset;
        if (values === null || values === undefined) continue;
        const bytes = new Uint8Array(values.length * 4);
        const view = new DataView(bytes.buffer);
        values.forEach((v, i) => view.setFloat32(i * 4, v, true));
        out[root] = { len: values.length, runs: runs(values, 0), blake3: blake3Hex(bytes) };
    }
    return out;
}

function record(out: Result<ReaperImportResult>, tl: { value: TimelineState }): unknown {
    if (!out.ok) return { error: out.error };
    tl.value = out.value.timeline;
    normalize(tl.value);
    return {
        skipped_files: out.value.skipped_files,
        beats_per_bar: out.value.beats_per_bar,
        tempo_map:
            out.value.tempo_map === null
                ? null
                : out.value.tempo_map.map((p) => toIpcValue("TempoPointData", p, true)),
        pitch_offsets: pitchOffsets(tl.value),
    };
}

async function run(tl: { value: TimelineState }, op: Op, env: ImportEnv): Promise<unknown> {
    const asPitchSource = op.asPitchSource as boolean;
    switch (op.op) {
        case "rpp":
            return record(
                await importRpp(`${FIXTURES}/${op.file as string}`, asPitchSource, env),
                tl,
            );
        case "clipboard": {
            const text = (op.text as string).split("<fixtures>").join(FIXTURES);
            const out = await importReaperClipboard(
                new TextEncoder().encode(text),
                {
                    playheadSec: op.playhead as number,
                    selectedTrackIdx: op.selectedTrackIdx as number,
                    orderedTrackIds: op.trackIds as string[],
                    orderedTrackVolumes: op.volumes as number[],
                    projectBpm: op.projectBpm as number,
                    nextTrackOrder: op.nextTrackOrder as number,
                },
                asPitchSource,
                env,
            );
            return record(out, tl);
        }
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

describe("REAPER import", () => {
    it(
        "replays the kernel's imports with the same results and states",
        { timeout: 120_000 },
        async () => {
            const fs = await fixtureFs();
            const env: ImportEnv = { fs, paths: new PathOps("posix"), loopNewClipsDefault: true };
            const tl = { value: await seed() };
            const names = new Names();
            names.noteTimeline(tl.value);
            expect(fixture.trace).toHaveLength(fixture.script.length);
            for (const [step, op] of fixture.script.entries()) {
                const result = await run(tl, op, env);
                names.noteTimeline(tl.value);
                const expected = fixture.trace[step];
                const label = `step ${step} (${op.op})`;
                expect(names.renameJson(result) ?? null, label).toEqual(expected.result);
                const text = toJsonText(names.rename(stateValue(tl.value)), { asValue: true });
                const dump = (globalThis as { process?: { env: Record<string, string> } }).process
                    ?.env.HFS_TS_PORT_DUMP;
                if (dump) {
                    const nodeFs = (await import(/* @vite-ignore */ "node:fs" as string)) as {
                        writeFileSync(path: string, data: string): void;
                    };
                    nodeFs.writeFileSync(`${dump}/reaper-import.json.${step}.json`, text);
                }
                const hash = blake3Hex(new TextEncoder().encode(text));
                expect(hash, label).toBe(expected.state_blake3);
            }
        },
    );
});
