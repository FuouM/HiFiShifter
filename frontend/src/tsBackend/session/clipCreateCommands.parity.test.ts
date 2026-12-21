/**
 * Clip creation parity with the kernel (stage D2c-3): `tests/fixtures/ts-port/clip-create-trace.json`
 * holds `add_clip`, `import_audio_item` and `create_clips_bulk` runs as the app commands do them
 * (the channel decision first), on WAVs of `fixtures/ts-port/channel/` and two non-audio files
 * (pinned by `backend/hifishifter-kernel/tests/ts_port_clip_create.rs`). The TS session
 * replays them through its commands and must give the same results, summary and state hash.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/clip-create-trace.json?raw";
import { blake3Hex } from "../kernel/blake3.ts";
import { syncTakeFromFlat } from "../kernel/clip.ts";
import { groupClips } from "../kernel/clipMoves.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { FIXTURES, Names, seed, stateText } from "../kernel/testing/parityTrace.ts";
import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import {
    addClipCommand,
    createClipsBulkCommand,
    importAudioItemCommand,
} from "./clipCreateCommands.ts";
import { Session } from "./session.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    summary: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };
const DIR = `${FIXTURES}/ts-port/clips/files`;
/** The modification time the Rust test gives every media file. */
const MTIME_SEC = 1_700_000_000;

/** `<media>/name` in the script is a file of the files folder. */
const path = (v: unknown) =>
    typeof v === "string" && v.startsWith("<media>/") ? `${DIR}/${v.slice(8)}` : v;

/** Rust's `{:?}` of an `Option<f64>` / `Option<u16>`. */
const debugOpt = (v: number | null, float: boolean) =>
    v === null ? "None" : `Some(${float && Number.isInteger(v) ? `${v}.0` : v})`;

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

async function run(session: Session, names: Names, op: Op): Promise<unknown> {
    const id = (v: unknown) => (typeof v === "string" ? names.id(v) : v);
    switch (op.op) {
        case "files": {
            const files = op.files as Record<string, { wav?: string; text?: string }>;
            for (const [name, file] of Object.entries(files)) {
                const bytes =
                    file.wav === undefined
                        ? new TextEncoder().encode(file.text)
                        : await channelWav(file.wav);
                fs.writeFile(`${DIR}/${name}`, bytes, MTIME_SEC);
            }
            return null;
        }
        case "rm":
            fs.removeFile(path(op.file) as string);
            return null;
        case "pitch_range": {
            const clip = session.timeline.clips.find((c) => c.id === id(op.clip))!;
            clip.pitch_range = { min: op.min as number, max: op.max as number };
            syncTakeFromFlat(clip);
            return null;
        }
        case "flat_gain":
            session.timeline.clips.find((c) => c.id === id(op.clip))!.gain = op.gain as number;
            return null;
        case "group":
            groupClips(
                session.timeline,
                (op.clips as string[]).map((c) => names.id(c)),
            );
            return null;
        case "policy": {
            const s = session.settings;
            if (typeof op.channelMode === "string")
                s.channelImportPolicy = { ...s.channelImportPolicy, mode: op.channelMode };
            if (typeof op.loopNewClips === "boolean") s.loopNewClipsDefault = op.loopNewClips;
            if (typeof op.syncEditsAcrossTakes === "boolean")
                s.syncEditsAcrossTakes = op.syncEditsAcrossTakes;
            return null;
        }
        case "add": {
            const before = new Set(session.timeline.clips.map((c) => c.id));
            await addClipCommand(session, {
                trackId: id(op.trackId) ?? null,
                name: op.name ?? null,
                startSec: op.startSec ?? null,
                lengthSec: op.lengthSec ?? null,
                sourcePath: path(op.sourcePath) ?? null,
            });
            const clip = session.timeline.clips.find((c) => !before.has(c.id))!;
            return { clip: clip.id, channel_changed: clip.channel_mode !== 0 };
        }
        case "import": {
            const args: Record<string, unknown> = {
                audioPath: path(op.audioPath),
                startSec: op.startSec ?? null,
            };
            if ("trackId" in op) args.trackId = id(op.trackId);
            const reply = await importAudioItemCommand(session, args);
            if (!reply.ok) return { error: reply.missing_files![0].split(":")[0] };
            return { clip: session.timeline.clips.at(-1)!.id };
        }
        case "bulk": {
            const payload = structuredClone(op.payload) as {
                templates: Record<string, unknown>[];
            };
            for (const t of payload.templates) {
                for (const key of ["trackId", "sourceClipId"]) t[key] = id(t[key]) ?? null;
                t.sourcePath = path(t.sourcePath) ?? null;
            }
            const reply = await createClipsBulkCommand(session, { payload });
            return { created: reply.created_clip_ids };
        }
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

function summary(tl: TimelineState, names: Names): unknown {
    const n = names.name;
    return {
        clips: tl.clips.map(
            (c) =>
                `${n(c.id)} on ${n(c.track_id)} '${c.name}' at ${c.start_sec} len ${c.length_sec} ` +
                `src=${c.source_path?.split("/").at(-1) ?? ""} ` +
                `dur=${debugOpt(c.duration_sec, true)} ` +
                `ch=${debugOpt(c.source_channels, false)} mode=${c.channel_mode} ` +
                `takes=${c.takes.length}`,
        ),
        tracks: tl.tracks.length,
        selected: tl.selected_clip_id === null ? null : n(tl.selected_clip_id),
        playhead: tl.playhead_sec,
    };
}

describe("clip creation commands", () => {
    // Channel detection over the WAVs takes seconds; the default 5 s timeout flakes under load.
    it("replays the kernel's clip creation with media", async () => {
        const session = new Session({ fs });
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
    }, 60_000);
});
