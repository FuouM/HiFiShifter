/**
 * Fake-stereo scan parity with the kernel (stage D2c-4c): `tests/fixtures/ts-port/
 * channel-scan-trace.json` holds `scan_and_convert_fake_stereo` runs and background passes of
 * `request_channel_scan` (the app's `channel_scan.rs`, copied into
 * `backend/hifishifter-kernel/tests/ts_port_channel_scan.rs`), on WAVs of
 * `fixtures/ts-port/channel/`. The TS session replays them through its commands and must give
 * the same payloads, progress events, summary and state hash.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/channel-scan-trace.json?raw";
import { blake3Hex } from "../kernel/blake3.ts";
import type { ChannelImportMode } from "../kernel/channelPolicy.ts";
import { addClipWithSource } from "../kernel/clipCreate.ts";
import { PathOps } from "../kernel/host.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { applyTakeToClip } from "../kernel/take.ts";
import { FIXTURES, Names, seed, stateText } from "../kernel/testing/parityTrace.ts";
import { decode } from "../serde/codec.ts";
import type { ChannelDecisionRecord, TimelineState } from "../serde/kernelSchema.gen.ts";
import type { Wire } from "../serde/wire.ts";
import { runChannelScanPass, scanAndConvertFakeStereo } from "./channelScanCommands.ts";
import { clipPolicy } from "./clipStateCommands.ts";
import { Session } from "./session.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    summary: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };
const DIR = `${FIXTURES}/ts-port/scan/files`;
/** The modification time the Rust test gives every media file. */
const MTIME_SEC = 1_700_000_000;

const path = (v: unknown) => (typeof v === "string" ? v.split("<media>").join(DIR) : null);
const unmedia = (v: unknown): unknown => JSON.parse(JSON.stringify(v).split(DIR).join("<media>"));

async function channelWav(name: string): Promise<Uint8Array> {
    const nodeFs = (await import(/* @vite-ignore */ "node:fs" as string)) as {
        readFileSync(path: string): Uint8Array;
    };
    const url = new URL(
        `../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/channel/${name}`,
        import.meta.url,
    );
    return new Uint8Array(nodeFs.readFileSync(url.pathname));
}

const fs = memoryFs({ flavor: "posix", cwd: "/" });
let checkpoints = 0;
let roots: string[] = [];
let events: unknown[] = [];

async function run(session: Session, names: Names, op: Op): Promise<unknown> {
    const id = (v: unknown) => (typeof v === "string" ? names.id(v) : null);
    const tl = session.timeline;
    switch (op.op) {
        case "files":
            for (const [name, wav] of Object.entries(op.files as Record<string, string>))
                fs.writeFile(`${DIR}/${name}`, await channelWav(wav), MTIME_SEC);
            return null;
        case "policy": {
            const s = session.settings;
            s.channelImportPolicy = {
                ...s.channelImportPolicy,
                ...(typeof op.mode === "string" ? { mode: op.mode as ChannelImportMode } : {}),
                ...(typeof op.monoTargetMode === "number"
                    ? { monoTargetMode: op.monoTargetMode }
                    : {}),
            };
            return null;
        }
        case "add": {
            const clip = await addClipWithSource(
                { fs, paths: new PathOps("posix") },
                tl,
                id(op.trackId),
                op.name as string,
                op.startSec as number,
                op.lengthSec as number,
                path(op.sourcePath),
                clipPolicy(session),
            );
            return { clip };
        }
        case "take": {
            const clipId = id(op.clip)!;
            const clip = tl.clips.find((c) => c.id === clipId)!;
            const take = structuredClone(clip.takes[0]);
            take.id = `${clipId}_take_${clip.takes.length + 1}`;
            take.name = op.name as string;
            take.source_path = path(op.sourcePath);
            take.source_channels = typeof op.channels === "number" ? op.channels : null;
            take.channel_decision = null;
            clip.takes.push(take);
            return null;
        }
        case "seal": {
            const clip = tl.clips.find((c) => c.id === id(op.clip))!;
            const take = clip.takes[op.take as number];
            take.channel_decision = decode(
                "ChannelDecisionRecord",
                op.record as Wire,
            ) as ChannelDecisionRecord;
            if (clip.active_take_id === take.id) applyTakeToClip(structuredClone(take), clip);
            return null;
        }
        case "flatten": {
            const clip = tl.clips.find((c) => c.id === id(op.clip))!;
            clip.takes = [];
            clip.active_take_id = null;
            return null;
        }
        case "scan": {
            checkpoints = 0;
            roots = [];
            const args: Record<string, unknown> = {};
            if ("dryRun" in op) args.dryRun = op.dryRun;
            if ("clipIds" in op) args.clipIds = (op.clipIds as string[]).map((c) => names.id(c));
            const payload = await scanAndConvertFakeStereo(session, args);
            return unmedia({
                payload,
                checkpointed: checkpoints > 0,
                roots: [...roots].sort(),
            });
        }
        case "background":
            events = [];
            await runChannelScanPass(session);
            return events;
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

function summary(tl: TimelineState, names: Names): unknown {
    const n = names.name;
    return {
        clips: tl.clips.map(
            (c) =>
                `${n(c.id)} mode=${c.channel_mode} takes=[` +
                c.takes
                    .map((t) => {
                        const d = t.channel_decision;
                        const rec =
                            d === null
                                ? ""
                                : `${d.origin}/${d.verdict}/${d.chosen_mode === null ? "None" : `Some(${d.chosen_mode})`}`;
                        return `${n(t.id)}:${t.channel_mode}:${rec}`;
                    })
                    .join(", ") +
                "]",
        ),
    };
}

describe("fake-stereo scan", () => {
    // Channel detection over the WAVs takes seconds; the default 5 s timeout flakes under load.
    it("replays the kernel's explicit and background channel scans", async () => {
        const session = new Session({
            fs,
            schedulePitchOrig: (root) => {
                roots.push(root);
            },
        });
        session.timeline = await seed();
        const checkpoint = session.checkpointTimeline.bind(session);
        session.checkpointTimeline = (op: string) => {
            checkpoints += 1;
            checkpoint(op);
        };
        session.listen("channel_scan_progress", (e) => events.push(e));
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
    }, 60_000);
});
