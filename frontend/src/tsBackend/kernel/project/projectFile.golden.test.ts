/**
 * Project-file parity with the kernel: what each on-disk version opens to, and what one save
 * and reopen gives.
 *
 * `backend/hifishifter-kernel/tests/fixtures/projects/<name>.json` are project files of
 * versions 3 to 8; `<name>.opened.json` and `<name>.resaved.json` are the kernel's results,
 * pinned by `tests/project_file_golden.rs`. This test opens and saves the same files with the
 * TS port and compares the text byte for byte (same snapshot shape, same number formatting).
 */
import { describe, expect, it } from "vitest";

import v3 from "../../../../../backend/hifishifter-kernel/tests/fixtures/projects/v3-flat.json?raw";
import v3Opened from "../../../../../backend/hifishifter-kernel/tests/fixtures/projects/v3-flat.opened.json?raw";
import v3Resaved from "../../../../../backend/hifishifter-kernel/tests/fixtures/projects/v3-flat.resaved.json?raw";
import v4 from "../../../../../backend/hifishifter-kernel/tests/fixtures/projects/v4-midi-legacy.json?raw";
import v4Opened from "../../../../../backend/hifishifter-kernel/tests/fixtures/projects/v4-midi-legacy.opened.json?raw";
import v4Resaved from "../../../../../backend/hifishifter-kernel/tests/fixtures/projects/v4-midi-legacy.resaved.json?raw";
import v5 from "../../../../../backend/hifishifter-kernel/tests/fixtures/projects/v5-takes.json?raw";
import v5Opened from "../../../../../backend/hifishifter-kernel/tests/fixtures/projects/v5-takes.opened.json?raw";
import v5Resaved from "../../../../../backend/hifishifter-kernel/tests/fixtures/projects/v5-takes.resaved.json?raw";
import v7 from "../../../../../backend/hifishifter-kernel/tests/fixtures/projects/v7-takes.json?raw";
import v7Opened from "../../../../../backend/hifishifter-kernel/tests/fixtures/projects/v7-takes.opened.json?raw";
import v7Resaved from "../../../../../backend/hifishifter-kernel/tests/fixtures/projects/v7-takes.resaved.json?raw";
import v8 from "../../../../../backend/hifishifter-kernel/tests/fixtures/projects/v8-current.json?raw";
import v8Opened from "../../../../../backend/hifishifter-kernel/tests/fixtures/projects/v8-current.opened.json?raw";
import v8Resaved from "../../../../../backend/hifishifter-kernel/tests/fixtures/projects/v8-current.resaved.json?raw";
import tsSavedText from "../../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/ts-saved-projects.json?raw";
import { encode, jsonToSer } from "../../serde/codec.ts";
import type { ProjectFile } from "../../serde/kernelSchema.gen.ts";
import { ser, toJsonText, toMsgpack, type Ser, type SerFloat } from "../../serde/ser.ts";
import { parseJsonWire } from "../../serde/wire.ts";
import { memoryFs } from "../memoryFs.ts";
import {
    CURRENT_PROJECT_FILE_VERSION,
    loadProjectFile,
    serializeProjectFileForPath,
} from "./format.ts";
import { finalizeTimelineForSession } from "./migrate.ts";
import { prepareTimelineForProjectSave } from "./save.ts";

const FIXTURES: Array<[string, string, string, string]> = [
    ["v3-flat", v3, v3Opened, v3Resaved],
    ["v4-midi-legacy", v4, v4Opened, v4Resaved],
    ["v5-takes", v5, v5Opened, v5Resaved],
    ["v7-takes", v7, v7Opened, v7Resaved],
    ["v8-current", v8, v8Opened, v8Resaved],
];

/** Where the fixtures "live" for the TS side; no media exists there, as in the kernel test. */
const DIR = "/hfs/fixtures/projects";
const fs = memoryFs({ flavor: "posix", cwd: "/" });
/** The kernel test pins "loop new clips" on, so pre-v4 snapshots don't depend on test order. */
const OPTIONS = { loopNewClipsDefault: true };

const projectPath = (name: string, ext: string) => `${DIR}/${name}.${ext}`;

/** `open` in project_file_golden.rs: load, then finalize with the file's version. */
async function open(
    bytes: Uint8Array,
    path: string,
): Promise<{ pf: ProjectFile; missing: string[] }> {
    const pf = loadProjectFile(bytes);
    const { timeline, missingFiles } = await finalizeTimelineForSession(
        fs,
        pf.timeline,
        path,
        pf.version,
        OPTIONS,
    );
    pf.timeline = timeline;
    return { pf, missing: missingFiles };
}

/** `snapshot`: persisted fields plus the active-take projection serde skips. */
function snapshot(pf: ProjectFile, missing: string[]): string {
    const optF64 = (v: number | null): Ser => (v === null ? null : ser.f64(v));
    const optInt = (v: number | bigint | null): Ser => (v === null ? null : ser.int(v));
    const projections = pf.timeline.clips.map((clip) =>
        ser.map([
            ["id", clip.id],
            ["source_path", clip.source_path],
            ["source_path_relative", clip.source_path_relative],
            ["duration_sec", optF64(clip.duration_sec)],
            ["duration_frames", optInt(clip.duration_frames)],
            ["source_sample_rate", optInt(clip.source_sample_rate)],
            ["source_file_fingerprint", optInt(clip.source_file_fingerprint)],
            ["gain", ser.f32(clip.gain)],
            ["muted", clip.muted],
            ["source_start_sec", ser.f64(clip.source_start_sec)],
            ["source_end_sec", ser.f64(clip.source_end_sec)],
            ["playback_rate", ser.f32(clip.playback_rate)],
            ["reversed", clip.reversed],
            ["channel_mode", ser.int(clip.channel_mode)],
            ["source_channels", optInt(clip.source_channels)],
            ["loop_enabled", clip.loop_enabled],
        ]),
    );
    const value = ser.map([
        ["project", encode("ProjectFile", pf)],
        ["clip_projections", projections],
        ["missing_files", [...missing]],
    ]);
    return `${toJsonText(compactRuns(scrub(value)), { pretty: true, asValue: true })}\n`;
}

/** `scrub_fixture_dir`: resolved paths embed the fixture folder; replace it. */
function scrub(s: Ser): Ser {
    if (typeof s === "string")
        return s.replace(/\\/g, "/").includes(DIR)
            ? s.replace(/\\/g, "/").split(DIR).join("<fixtures>")
            : s;
    if (Array.isArray(s)) return s.map(scrub);
    if (s !== null && typeof s === "object" && "entries" in s)
        return ser.map(s.entries.map(([k, v]) => [k, scrub(v)] as const));
    return s;
}

/** `compact_runs`: number arrays over 64 long become `{"runs": [[count, value], ...]}`. */
function compactRuns(s: Ser): Ser {
    if (Array.isArray(s)) {
        if (s.length <= 64 || !s.every((v) => typeof v === "object" && v !== null && "f" in v))
            return s.map(compactRuns);
        const runs: Array<{ count: number; value: SerFloat }> = [];
        for (const value of s as SerFloat[]) {
            const last = runs[runs.length - 1];
            if (last !== undefined && Object.is(last.value.v, value.v)) last.count++;
            else runs.push({ count: 1, value });
        }
        return ser.map([["runs", runs.map((r) => [ser.int(r.count), r.value])]]);
    }
    if (s !== null && typeof s === "object" && "entries" in s)
        return ser.map(s.entries.map(([k, v]) => [k, compactRuns(v)] as const));
    return s;
}

/** `save_and_reopen`: save preparation, current version stamp, serialize, open again. */
async function saveAndReopen(
    pf: ProjectFile,
    ext: string,
): Promise<{ pf: ProjectFile; missing: string[] }> {
    const path = projectPath(pf.name, ext);
    const saved = structuredClone(pf);
    saved.version = CURRENT_PROJECT_FILE_VERSION;
    saved.timeline = await prepareTimelineForProjectSave(fs, structuredClone(pf.timeline), path);
    return open(serializeProjectFileForPath(fs, saved, path), path);
}

const jsonBytes = (text: string) =>
    new TextEncoder().encode(toJsonText(jsonToSer(parseJsonWire(text))));
/** `rmp_serde::to_vec_named(&serde_json::Value)`: the fixture as MessagePack. */
const msgpackBytes = (text: string) => toMsgpack(jsonToSer(parseJsonWire(text)));

describe("project files open and save as in the kernel", () => {
    for (const [name, input, opened, resaved] of FIXTURES) {
        describe(name, () => {
            it("opens to the kernel's session (JSON and MessagePack alike)", async () => {
                const fromJson = await open(jsonBytes(input), projectPath(name, "json"));
                const fromMsgpack = await open(msgpackBytes(input), projectPath(name, "hfs"));
                expect(snapshot(fromJson.pf, fromJson.missing)).toBe(opened);
                expect(snapshot(fromMsgpack.pf, fromMsgpack.missing)).toBe(opened);
            });

            it("reopens after one save as the kernel's resaved session", async () => {
                const { pf } = await open(jsonBytes(input), projectPath(name, "hfs"));
                const fromHfs = await saveAndReopen(pf, "hfs");
                const fromJson = await saveAndReopen(pf, "json");
                expect(snapshot(fromHfs.pf, fromHfs.missing)).toBe(resaved);
                expect(snapshot(fromJson.pf, fromJson.missing)).toBe(resaved);
            });

            it("is a fixed point after the first save", async () => {
                const { pf } = await open(jsonBytes(input), projectPath(name, "hfs"));
                const once = await saveAndReopen(pf, "hfs");
                const twice = await saveAndReopen(once.pf, "hfs");
                expect(snapshot(twice.pf, twice.missing)).toBe(snapshot(once.pf, once.missing));
            });
        });
    }

    /**
     * The bytes this port writes, pinned so the kernel test
     * `projects_saved_by_the_ts_port_reopen_to_the_resaved_golden` can open them. Regenerate
     * with `HFS_UPDATE_TS_PORT_FIXTURES=1 npx vitest run projectFile.golden`.
     */
    it("writes the MessagePack bytes the kernel test reads back", async () => {
        const saved: Record<string, string> = {};
        for (const [name, input] of FIXTURES) {
            const { pf } = await open(jsonBytes(input), projectPath(name, "hfs"));
            const path = projectPath(name, "hfs");
            const out = structuredClone(pf);
            out.version = CURRENT_PROJECT_FILE_VERSION;
            out.timeline = await prepareTimelineForProjectSave(
                fs,
                structuredClone(pf.timeline),
                path,
            );
            saved[name] = btoa(
                Array.from(serializeProjectFileForPath(fs, out, path), (b) =>
                    String.fromCharCode(b),
                ).join(""),
            );
        }
        const text = `${JSON.stringify(saved, null, 2)}\n`;
        const env = (globalThis as { process?: { env: Record<string, string | undefined> } })
            .process?.env;
        if (env?.HFS_UPDATE_TS_PORT_FIXTURES === "1") {
            const nodeFs = (await import(/* @vite-ignore */ "node:fs" as string)) as {
                writeFileSync(path: string, data: string): void;
            };
            nodeFs.writeFileSync(new URL(TS_SAVED_URL, import.meta.url).pathname, text);
            return;
        }
        expect(text).toBe(tsSavedText);
    });
});

const TS_SAVED_URL =
    "../../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/ts-saved-projects.json";
