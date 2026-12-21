/**
 * VocalShifter clipboard paste parity with the app crate (stage E5d):
 * `tests/fixtures/ts-port/vocalshifter-clb-trace.json` holds `.clb` parameter-line pastes
 * (every parameter, selection windows, algorithm gates, errors) and `.clb.vshp` project
 * pastes on the `v4-midi-legacy` seed (pinned by
 * `backend/src-tauri/src/commands/vocalshifter_clipboard/ts_port.rs`). The TS session replays
 * them on the same inputs and must give the same results, history depth and label, summary
 * and state hash.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/vocalshifter-clb-trace.json?raw";
import { decode, encode } from "../../../serde/codec.ts";
import type { PitchAnalysisAlgo, TimelineState } from "../../../serde/kernelSchema.gen.ts";
import { DEFAULT_CHANNEL_IMPORT_POLICY } from "../../channelPolicy.ts";
import { Session } from "../../../session/session.ts";
import { pasteClbFile, pasteVspProject } from "../../../session/vocalshifterPasteCommands.ts";
import { blake3Hex } from "../../blake3.ts";
import { memoryFs, type MemoryFs } from "../../memoryFs.ts";
import { clipHasPitchSource } from "../merge.ts";
import { ParamSelectionWindow, type SelectionFrameRange } from "../../paramSelection.ts";
import { FIXTURES, Names, seed, stateText } from "../../testing/parityTrace.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    summary: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };
const DIR = `${FIXTURES}/ts-port/vocalshifter`;

async function fixtureFs(): Promise<MemoryFs> {
    const nodeFs = (await import(/* @vite-ignore */ "node:fs" as string)) as {
        readdirSync(path: string, options: { recursive: true }): string[];
        statSync(path: string): { isFile(): boolean };
        readFileSync(path: string): Uint8Array;
    };
    const root = new URL(
        "../../../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/vocalshifter/",
        import.meta.url,
    ).pathname;
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    for (const rel of nodeFs.readdirSync(root, { recursive: true })) {
        if (!nodeFs.statSync(root + rel).isFile()) continue;
        fs.writeFile(`${DIR}/${rel}`, new Uint8Array(nodeFs.readFileSync(root + rel)));
    }
    return fs;
}

function windowOf(v: unknown): ParamSelectionWindow {
    if (v === null) return new ParamSelectionWindow(null, null, null);
    const w = v as { ranges?: SelectionFrameRange[]; start?: number; max?: number | null };
    if (w.ranges !== undefined) return new ParamSelectionWindow(w.ranges, null, null);
    return new ParamSelectionWindow(null, w.start ?? null, w.max ?? null);
}

async function run(session: Session, op: Op): Promise<unknown> {
    const tl = session.timeline;
    let result: unknown;
    switch (op.op) {
        case "select":
            tl.selected_track_id = op.track as string | null;
            tl.playhead_sec = op.playhead as number;
            result = null;
            break;
        case "algo":
            tl.tracks.find((t) => t.id === op.track)!.pitch_analysis_algo = decode(
                "PitchAnalysisAlgo",
                op.algo as string,
            ) as PitchAnalysisAlgo;
            result = null;
            break;
        case "drop_pitch_sources":
            tl.clips = tl.clips.filter((c) => !clipHasPitchSource(c));
            result = null;
            break;
        case "clb":
            result = await pasteClbFile(
                session,
                `${DIR}/clb/${op.file as string}`,
                windowOf(op.window),
                op.param as string | null,
            );
            break;
        case "vsp": {
            const out = await pasteVspProject(session, `${DIR}/${op.file as string}`);
            result =
                "tracks" in out
                    ? {
                          ok: out.ok,
                          created_clip_ids: out.created_clip_ids,
                          created_track_ids: out.created_track_ids,
                          skipped_files: out.skipped_files ?? null,
                      }
                    : out;
            break;
        }
        default:
            throw new Error(`unknown op ${op.op}`);
    }
    const records = session.history.records;
    return { result, history: records.length, label: records.at(-1)?.label ?? null };
}

function summary(tl: TimelineState, names: Names): unknown {
    const n = names.name;
    return {
        tracks: tl.tracks.map(
            (t) =>
                `${n(t.id)} '${t.name}' parent=${t.parent_id === null ? "" : n(t.parent_id)} ` +
                `order=${t.order} compose=${t.compose_enabled} ` +
                `algo=${JSON.stringify(encode("PitchAnalysisAlgo", t.pitch_analysis_algo))}`,
        ),
        clips: tl.clips.length,
        roots: Object.keys(tl.params_by_root_track).map(n).sort(),
        selected: tl.selected_track_id === null ? null : n(tl.selected_track_id),
    };
}

describe("VocalShifter clipboard paste", () => {
    it(
        "replays the app's .clb and project pastes with the same results and states",
        { timeout: 120_000 },
        async () => {
            let clock = 0;
            // The app crate's trace runs with the channel policy off.
            const session = new Session(
                { fs: await fixtureFs(), nowMs: () => (clock += 10) },
                { channelImportPolicy: { ...DEFAULT_CHANNEL_IMPORT_POLICY, mode: "off" } },
            );
            session.timeline = await seed();
            const names = new Names();
            names.noteTimeline(session.timeline);
            expect(fixture.trace).toHaveLength(fixture.script.length);
            let last: unknown = null;
            for (const [step, op] of fixture.script.entries()) {
                const result = await run(session, op);
                names.noteTimeline(session.timeline);
                const expected = fixture.trace[step];
                const label = `step ${step} (${op.op} ${JSON.stringify(op.param ?? op.file ?? "")})`;
                expect(names.renameJson(result), label).toEqual(expected.result);
                const now = summary(session.timeline, names);
                const shown = JSON.stringify(now) === JSON.stringify(last) ? null : now;
                last = now;
                expect(shown, label).toEqual(expected.summary);
                const text = stateText(names, session.timeline);
                expect(blake3Hex(new TextEncoder().encode(text)), label).toBe(
                    expected.state_blake3,
                );
            }
        },
    );
});
