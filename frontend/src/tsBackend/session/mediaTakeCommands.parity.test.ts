/**
 * Media take parity with the kernel (stage D2c-4): `tests/fixtures/ts-port/media-takes-trace.json`
 * holds `add_clip_take_from_media`, `import_media_files_as_takes`, `import_audio_bytes`,
 * `replace_clip_source`, `check_source_files_changed` and `search_source_file_replacements`
 * runs as the app commands do them, on WAVs of `fixtures/ts-port/channel/` and small non-audio
 * files (pinned by `backend/hifishifter-kernel/tests/ts_port_media_takes.rs`). The TS session
 * replays them through its commands and must give the same results, summary and state hash.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/media-takes-trace.json?raw";
import { base64Encode } from "../kernel/base64.ts";
import { blake3Hex } from "../kernel/blake3.ts";
import { PathOps } from "../kernel/host.ts";
import { importFileExtension } from "../kernel/mediaTakes.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { FIXTURES, Names, seed, stateText } from "../kernel/testing/parityTrace.ts";
import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import {
    addClipTakeFromMedia,
    checkSourceFilesChanged,
    importAudioBytes,
    importMediaFilesAsTakes,
    replaceClipSource,
    searchSourceFileReplacementsCommand,
} from "./mediaTakeCommands.ts";
import { Session } from "./session.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    summary: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };
const DIR = `${FIXTURES}/ts-port/media/files`;
/** The modification time the Rust test gives every media file. */
const MTIME_SEC = 1_700_000_000;

/** `<media>` in the script is the files folder (padding around it kept). */
const path = (v: unknown) => (typeof v === "string" ? v.split("<media>").join(DIR) : v);
/** Paths of the files folder written back as `<media>/…`, the import session as `session`. */
const unmedia = (v: unknown): unknown =>
    JSON.parse(
        JSON.stringify(v)
            .split(DIR)
            .join("<media>")
            .replace(/\/unsaved\/[^/"]+\//g, "/unsaved/session/")
            .replace(/import_[0-9a-f]{32}/g, "import_*"),
    );

/** Rust's `{:?}` of an `Option<f64>` / `Option<u64>`. */
const debugOpt = (v: number | null, float: boolean) =>
    v === null ? "None" : `Some(${float && Number.isInteger(v) ? `${v}.0` : v})`;
const base = (p: string | null) => (p === null ? "" : (p.split("/").at(-1) ?? ""));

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

/** A clip as text (fingerprints are bigints). */
const clipText = (c: unknown) =>
    JSON.stringify(c, (_, v: unknown) => (typeof v === "bigint" ? v.toString() : v));

const fs = memoryFs({ flavor: "posix", cwd: "/" });
let pitchRoot: string | null = null;

async function run(session: Session, names: Names, op: Op): Promise<unknown> {
    const id = (v: unknown) => (typeof v === "string" ? names.id(v) : v);
    const tl = session.timeline;
    switch (op.op) {
        case "files": {
            const files = op.files as Record<
                string,
                { wav?: string; text?: string; mtime?: number }
            >;
            for (const [name, file] of Object.entries(files)) {
                const bytes =
                    file.wav === undefined
                        ? new TextEncoder().encode(file.text)
                        : await channelWav(file.wav);
                fs.writeFile(`${DIR}/${name}`, bytes, file.mtime ?? MTIME_SEC);
            }
            return null;
        }
        case "rm":
            fs.removeFile(path(op.file) as string);
            return null;
        case "env": {
            const s = session.settings;
            if (typeof op.channelMode === "string")
                s.channelImportPolicy = { ...s.channelImportPolicy, mode: op.channelMode };
            if (typeof op.loopNewClips === "boolean") s.loopNewClipsDefault = op.loopNewClips;
            if ("projectPath" in op) session.project.path = path(op.projectPath) as string | null;
            if ("localRoot" in op)
                (session.host as { localDataDir?: string }).localDataDir =
                    (path(op.localRoot) as string | null) ?? undefined;
            return null;
        }
        case "ext": {
            const ops = new PathOps("posix");
            return (op.names as string[]).map((n) => importFileExtension(ops, n));
        }
        case "take_media": {
            const args: Record<string, unknown> = {
                clipId: id(op.clip),
                sourcePath: path(op.sourcePath),
            };
            if ("name" in op) args.name = op.name;
            const reply = await addClipTakeFromMedia(session, args);
            if (!reply.ok) return unmedia({ error: reply.missing_files![0] });
            return { takes: tl.clips.find((c) => c.id === id(op.clip))!.takes.length };
        }
        case "import_takes": {
            pitchRoot = null;
            const args: Record<string, unknown> = {
                paths: (op.paths as string[]).map((p) => path(p)),
            };
            if ("trackId" in op) args.trackId = id(op.trackId);
            if ("startSec" in op) args.startSec = op.startSec;
            const reply = await importMediaFilesAsTakes(session, args);
            if (!reply.ok) {
                const [error, ...missing] = reply.missing_files!;
                return unmedia({ error, missing });
            }
            return unmedia({
                clip: tl.selected_clip_id,
                missing: reply.missing_files,
                pitch_root: pitchRoot,
            });
        }
        case "bytes": {
            const data =
                typeof op.wav === "string" ? base64Encode(await channelWav(op.wav)) : op.data;
            const args: Record<string, unknown> = {
                fileName: op.fileName,
                base64Data: data,
                startSec: op.startSec ?? null,
            };
            if ("trackId" in op) args.trackId = id(op.trackId);
            const before = new Set(tl.clips.map((c) => c.id));
            const reply = (await importAudioBytes(session, args)) as {
                ok: boolean;
                missing_files: string[] | null;
            };
            if (!reply.ok) return unmedia({ error: reply.missing_files![0] });
            const clip = tl.clips.find((c) => !before.has(c.id))!;
            // Named after the op (the removed clip is never noted), as on the Rust side.
            const result = {
                name: clip.name,
                track: clip.track_id,
                start: clip.start_sec,
                length: clip.length_sec,
                duration: clip.duration_sec,
                channels: clip.source_channels,
                mode: clip.channel_mode,
                file: clip.source_path,
            };
            tl.clips = tl.clips.filter((c) => c.id !== clip.id);
            if (tl.selected_clip_id === clip.id) tl.selected_clip_id = null;
            fs.removeFile(clip.source_path!);
            return unmedia(result);
        }
        case "replace": {
            const ids = (op.clips as string[]).map((c) => names.id(c));
            const before = new Map(tl.clips.map((c) => [c.id, clipText(c)]));
            await replaceClipSource(session, {
                clipIds: ids,
                newSourcePath: path(op.path),
                replaceSameSource: op.same ?? null,
            });
            const changed = session.timeline.clips.filter(
                (c) => before.get(c.id) !== clipText(c),
            ).length;
            return { changed };
        }
        case "check":
            return unmedia(await checkSourceFilesChanged(session));
        case "search":
            return unmedia(
                await searchSourceFileReplacementsCommand(session, {
                    folderPath: path(op.folder),
                    clipIds: (op.clips as string[]).map((c) => names.id(c)),
                    searchMode: op.mode,
                }),
            );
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
                `src=${base(c.source_path)} dur=${debugOpt(c.duration_sec, true)} ` +
                `ch=${debugOpt(c.source_channels, false)} mode=${c.channel_mode} ` +
                `loop=${c.loop_enabled} takes=[` +
                c.takes
                    .map(
                        (t) =>
                            `${t.name}:${base(t.source_path)}:${debugOpt(t.source_file_size, false)}:` +
                            `${debugOpt(t.source_file_mtime, false)}:${t.channel_mode}`,
                    )
                    .join(", ") +
                "]",
        ),
        tracks: tl.tracks.length,
        selected: tl.selected_clip_id === null ? null : n(tl.selected_clip_id),
        playhead: tl.playhead_sec,
        project_sec: tl.project_sec,
    };
}

describe("media take commands", () => {
    // Channel detection over the WAVs takes seconds; the default 5 s timeout flakes under load.
    it("replays the kernel's media takes, dropped bytes and source checks", async () => {
        const session = new Session({
            fs,
            tempDir: "/tmp",
            schedulePitchOrig: (root) => {
                pitchRoot = root;
            },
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
    }, 60_000);
});
