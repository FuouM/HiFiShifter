/**
 * VocalShifter clipboard import parity with the kernel (stage E4d):
 * `tests/fixtures/ts-port/vocalshifter-clipboard.json` holds a script of `import_vsp_clipboard`
 * runs on the synthetic projects of `tests/fixtures/ts-port/vocalshifter/` (pinned by
 * `tests/ts_port_vocalshifter_clipboard.rs`). The projects and their media are read into a memory
 * file system under the virtual fixture folder; every step must give the same skipped files,
 * beats per bar and state hash as the kernel.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/vocalshifter-clipboard.json?raw";
import type { TimelineState } from "../../../serde/kernelSchema.gen.ts";
import { toJsonText } from "../../../serde/ser.ts";
import { blake3Hex } from "../../blake3.ts";
import { PathOps } from "../../host.ts";
import { memoryFs, type MemoryFs } from "../../memoryFs.ts";
import { FIXTURES, Names, seed, stateValue } from "../../testing/parityTrace.ts";
import { DEFAULT_VSP_ENCODING } from "./format.ts";
import { importVspClipboard } from "./clipboard.ts";
import type { VspImportEnv } from "./import.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };
const DIR = "ts-port/vocalshifter";

async function fixtureFs(): Promise<MemoryFs> {
    const nodeFs = (await import(/* @vite-ignore */ "node:fs" as string)) as {
        readdirSync(path: string, options: { recursive: true }): string[];
        statSync(path: string): { isFile(): boolean };
        readFileSync(path: string): Uint8Array;
    };
    const root = new URL(
        `../../../../../../backend/hifishifter-kernel/tests/fixtures/${DIR}/`,
        import.meta.url,
    ).pathname;
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    for (const rel of nodeFs.readdirSync(root, { recursive: true })) {
        if (!nodeFs.statSync(root + rel).isFile()) continue;
        fs.writeFile(`${FIXTURES}/${DIR}/${rel}`, new Uint8Array(nodeFs.readFileSync(root + rel)));
    }
    return fs;
}

async function run(tl: { value: TimelineState }, op: Op, env: VspImportEnv): Promise<unknown> {
    switch (op.op) {
        case "clipboard": {
            const path = `${FIXTURES}/${op.file as string}`;
            const stat = await env.fs.stat(path);
            const bytes = (await env.fs.readRange(path, 0, stat!.size))!;
            const out = await importVspClipboard(
                bytes,
                env.paths.parent(path)!,
                op.playhead_sec as number,
                op.selected_track_idx as number,
                op.ordered as string[],
                op.next_track_order as number,
                env,
            );
            if (!out.ok) return { error: out.error };
            tl.value = out.value.timeline;
            return {
                skipped_files: out.value.skipped_files,
                beats_per_bar: out.value.beats_per_bar,
            };
        }
        case "loop":
            env.loopNewClipsDefault = op.value as boolean;
            return null;
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

describe("VocalShifter clipboard import", () => {
    it(
        "replays the kernel's clipboard imports with the same results and states",
        { timeout: 120_000 },
        async () => {
            const env: VspImportEnv = {
                fs: await fixtureFs(),
                paths: new PathOps("posix"),
                loopNewClipsDefault: true,
                encoding: DEFAULT_VSP_ENCODING,
            };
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
                    nodeFs.writeFileSync(
                        `${dump}/vocalshifter-clipboard.json.${step}.ts.json`,
                        text,
                    );
                }
                expect(blake3Hex(new TextEncoder().encode(text)), label).toBe(
                    expected.state_blake3,
                );
            }
        },
    );
});
