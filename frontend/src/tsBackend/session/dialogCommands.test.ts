/**
 * The dialog and project-library commands (src-tauri `dialogs.rs`, `platform/dialog.rs`,
 * `project.rs`), which have no kernel fixture: the expectations follow the Rust code.
 */
import { describe, expect, it } from "vitest";

import { memoryFs } from "../kernel/memoryFs.ts";
import { COMMAND_HANDLERS } from "./commands.ts";
import {
    listProjects,
    openAudioDialogForSource,
    openAudioDialogMulti,
    pickDirectory,
    pickFilesBytes,
    pickProjectSavePath,
    saveOutputToLocation,
    saveProjectAs,
    type DialogRequest,
    type HostDialogs,
} from "./dialogCommands.ts";
import type { OsId } from "./platformCommands.ts";
import { Session } from "./session.ts";

function session(dialogs: HostDialogs, os: OsId = "linux") {
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    return { fs, s: new Session({ fs, dialogs, platform: { os } }) };
}

describe("file dialogs", () => {
    it("answers a cancel without a host picker", async () => {
        const { s } = session({});
        for (const name of ["open_audio_dialog", "open_midi_dialog", "pick_output_path"])
            expect(await COMMAND_HANDLERS[name](s, {})).toEqual({ ok: true, canceled: true });
        expect(await openAudioDialogMulti(s)).toEqual({ ok: true, canceled: true });
    });

    it("presets the folder, name and title for a missing source", async () => {
        const seen: DialogRequest[] = [];
        const { fs, s } = session({
            pickFile: async (req) => (seen.push(req), "/new/a.wav"),
        });
        fs.writeFile("/media/other.wav", new Uint8Array(1));
        expect(await openAudioDialogForSource(s, " /media/a.wav ", " Replace a ")).toEqual({
            ok: true,
            canceled: false,
            path: "/new/a.wav",
        });
        expect(seen[0]).toMatchObject({
            directory: "/media",
            fileName: "a.wav",
            title: "Replace a",
            importTarget: "media",
        });
        expect(seen[0].filters[0].extensions).toContain("rmvb");
        await openAudioDialogForSource(s, "/gone/b.wav", "  ");
        expect(seen[1].directory).toBeUndefined();
        expect(seen[1].title).toBeUndefined();
    });

    it("drops an empty mobile pick to a cancel", async () => {
        const pickFiles = async () => [];
        expect(await openAudioDialogMulti(session({ pickFiles }, "android").s)).toEqual({
            ok: true,
            canceled: true,
        });
        expect(await openAudioDialogMulti(session({ pickFiles }).s)).toEqual({
            ok: true,
            canceled: false,
            paths: [],
        });
    });

    it("picks the workspace root on mobile and a folder on desktop", async () => {
        expect(await pickDirectory(session({ mediaRoot: "/ws" }, "ios").s)).toEqual({
            ok: true,
            canceled: false,
            path: "/ws",
        });
        expect(await pickDirectory(session({}, "android").s)).toMatchObject({
            ok: false,
            error: "workspace root unavailable on this surface",
        });
        const seen: DialogRequest[] = [];
        const desktop = session({
            pickFolder: async (r) => (seen.push(r), "/dir"),
            mediaRoot: "/ws",
        });
        expect(await pickDirectory(desktop.s)).toMatchObject({ path: "/dir" });
    });

    it("reads picked files as base64 under the size cap and deletes the copies", async () => {
        const { fs, s } = session({ pickNativeFiles: async () => ["/cache/x.mid"] });
        fs.writeFile("/cache/x.mid", new Uint8Array([1, 2, 3]));
        expect(await pickFilesBytes(s, ["mid"], false, 2)).toEqual({
            ok: false,
            canceled: false,
            error: "the selected file is too large (3 bytes, limit 2)",
        });
        expect(await pickFilesBytes(s, ["mid"], false, null)).toEqual({
            ok: true,
            canceled: false,
            files: [{ name: "x.mid", base64: "AQID" }],
        });
        expect(await fs.exists("/cache/x.mid")).toBe(false);
        const failing = session({
            pickNativeFiles: () => Promise.reject(new Error("no picker")),
        });
        expect(await pickFilesBytes(failing.s, [], true, null)).toEqual({
            ok: false,
            canceled: false,
            error: "no picker",
        });
        expect(await pickFilesBytes(session({}).s, [], true, null)).toEqual({
            ok: true,
            canceled: true,
            files: [],
        });
    });

    it("hands outputs to a location on mobile and skips on desktop", async () => {
        const saveToLocation = async (_: string, name: string) => `doc:${name}`;
        const mobile = session({ saveToLocation }, "android");
        expect(await saveOutputToLocation(mobile.s, "/out/a.wav")).toEqual({
            ok: false,
            error: "the file no longer exists",
        });
        mobile.fs.writeFile("/out/a.wav", new Uint8Array(1));
        expect(await saveOutputToLocation(mobile.s, " /out/a.wav ")).toEqual({
            ok: true,
            canceled: false,
            name: "doc:a.wav",
        });
        const desktop = session({ saveToLocation });
        desktop.fs.writeFile("/out/a.wav", new Uint8Array(1));
        expect(await saveOutputToLocation(desktop.s, "/out/a.wav")).toEqual({
            ok: true,
            canceled: false,
            skipped: true,
        });
    });
});

describe("project dialogs", () => {
    it("offers every format, or only the preset one, named after the project", async () => {
        const seen: DialogRequest[] = [];
        const { s } = session({ saveFile: async (r) => (seen.push(r), null) });
        s.project.name = "Song";
        expect(await pickProjectSavePath(s, null, null)).toEqual({ ok: true, canceled: true });
        expect(seen[0].filters.map((f) => f.name)).toEqual([
            "HiFiShifter Project",
            "JSON Project",
            "Archive Zip",
        ]);
        expect(seen[0].fileName).toBe("Song.hshp");
        await pickProjectSavePath(s, "JSON", "Other.hshp");
        expect(seen[1]).toEqual({
            filters: [{ name: "JSON Project", extensions: ["json"] }],
            fileName: "Other.json",
        });
        expect(await pickProjectSavePath(s, "wav", null)).toEqual({
            ok: false,
            error: "unsupported_project_format",
        });
    });

    it("saves as the picked path, keeping a preset format", async () => {
        const { fs, s } = session({ saveFile: async () => "/p/song.json" });
        const reply = await saveProjectAs(s, null, "notes");
        expect(reply).toMatchObject({ ok: true, path: "/p/song.json" });
        expect(s.project.notesMarkdown).toBe("notes");
        expect(await fs.exists("/p/song.json")).toBe(true);
        expect(await saveProjectAs(s, "hshp", null)).toEqual({
            ok: false,
            error: "format_extension_mismatch",
        });
    });

    it("saves an unnamed project into the mobile library without clobbering", async () => {
        const { fs, s } = session({ projectsDir: "/lib" }, "android");
        s.project.name = 'a/b:"c"';
        fs.writeFile("/lib/a_b__c_.hshp", new Uint8Array(1));
        const reply = (await COMMAND_HANDLERS.save_project(s, {})) as Record<string, unknown>;
        expect(reply).toMatchObject({ ok: true, path: "/lib/a_b__c_ (2).hshp" });
    });

    it("keeps the needsPath answer when the host has no save box", async () => {
        const { s } = session({});
        expect(await COMMAND_HANDLERS.save_project(s, { notesMarkdown: "n" })).toEqual({
            ok: false,
            canceled: true,
            needsPath: true,
        });
        expect(s.project.notesMarkdown).toBe("n");
    });

    it("lists the library's projects newest first", async () => {
        const { fs, s } = session({ projectsDir: "/lib" });
        fs.writeFile("/lib/old.hshp", new Uint8Array(3), 100);
        fs.writeFile("/lib/new.HSHP", new Uint8Array(5), 200);
        fs.writeFile("/lib/notes.json", new Uint8Array(1), 300);
        s.project.path = "/lib/old.hshp";
        expect(await listProjects(s)).toEqual({
            ok: true,
            dir: "/lib",
            projects: [
                {
                    path: "/lib/new.HSHP",
                    name: "new",
                    modifiedAtMs: 200_000,
                    sizeBytes: 5,
                    isCurrent: false,
                },
                {
                    path: "/lib/old.hshp",
                    name: "old",
                    modifiedAtMs: 100_000,
                    sizeBytes: 3,
                    isCurrent: true,
                },
            ],
        });
        expect(await listProjects(session({}).s)).toMatchObject({ ok: false, projects: [] });
    });
});
