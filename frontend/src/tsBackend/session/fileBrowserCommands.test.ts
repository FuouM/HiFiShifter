/**
 * The file browser commands (src-tauri `file_browser.rs`, `common.rs`, `platform/share.rs`).
 * The expectations follow the Rust code and `file_browser/tests.rs`; the folder scan itself has
 * a kernel fixture (`kernel/folderScan.parity.test.ts`).
 */
import { describe, expect, it } from "vitest";

import { memoryFs } from "../kernel/memoryFs.ts";
import { COMMAND_HANDLERS } from "./commands.ts";
import {
    createDirectory,
    deletePaths,
    listDirectory,
    openPathWithDefaultApp,
    readAudioPreview,
    renamePath,
    revealPaths,
    statPaths,
    validateEntryName,
    type HostFileOps,
} from "./fileBrowserCommands.ts";
import type { OsId } from "./platformCommands.ts";
import { Session } from "./session.ts";

/** A memory file system with the write operations the browser needs. */
function setup(os: OsId = "linux", extra: HostFileOps = {}) {
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    const calls: string[] = [];
    const removeTree = async (path: string) => {
        for (const p of [...(await allFiles())])
            if (p === path || p.startsWith(`${path}/`)) fs.removeFile(p);
    };
    const allFiles = async () => {
        const out: string[] = [];
        const walk = async (dir: string) => {
            for (const e of (await fs.readDir?.(dir)) ?? []) {
                const p = `${dir === "/" ? "" : dir}/${e.name}`;
                if (e.isDir) await walk(p);
                else out.push(p);
            }
        };
        await walk("/");
        return out;
    };
    const files: HostFileOps = {
        createDir: async (path) => fs.createDirAll?.(path),
        rename: async (from, to) => {
            const bytes = await fs.readRange(from, 0, 1 << 20);
            fs.writeFile(to, bytes!);
            fs.removeFile(from);
        },
        remove: async (path) => removeTree(path),
        trash: async (path) => {
            calls.push(`trash ${path}`);
            await removeTree(path);
        },
        appOwnedDirs: ["/app/cache"],
        ...extra,
    };
    const opened: string[] = [];
    const s = new Session({
        fs,
        configDir: "/app/config",
        files,
        platform: {
            os,
            openPath: async (p) => (opened.push(p), { ok: true }),
        },
    });
    return { fs, s, calls, opened };
}

const one = new Uint8Array([1]);

describe("file browser", () => {
    it("validates entry names as the app does", () => {
        expect(validateEntryName("  take 01.wav  ")).toEqual({ ok: true, name: "take 01.wav" });
        expect(validateEntryName("trailing ")).toEqual({ ok: true, name: "trailing" });
        expect(validateEntryName("   ")).toEqual({ ok: false, error: "empty_name" });
        for (const bad of [
            ".",
            "..",
            "a/b.wav",
            "a\\b.wav",
            "a:b.wav",
            "a*b.wav",
            "a?b.wav",
            "a|b.wav",
            "trailing.",
            "CON",
            "con.txt",
            "LPT9",
        ])
            // prettier-ignore
            expect(validateEntryName(bad), bad).toEqual({ ok: false, error: "invalid_name" });
    });

    it("lists directories first, by lowercase name, hidden only when asked", async () => {
        const { fs, s } = setup();
        for (const p of ["/d/b.WAV", "/d/A.txt", "/d/.hidden.wav", "/d/zeta/x", "/d/Beta/y"])
            fs.writeFile(p, one);
        const names = (entries: Array<{ name: string }>) => entries.map((e) => e.name);
        const listed = await listDirectory(s, "/d", false);
        expect(names(listed)).toEqual(["Beta", "zeta", "A.txt", "b.WAV"]);
        expect(listed[3]).toMatchObject({ isDir: false, size: 1, extension: "wav" });
        expect(listed[0]).toMatchObject({ isDir: true, size: null, extension: null });
        expect(names(await listDirectory(s, "/d", true))).toContain(".hidden.wav");
        await expect(listDirectory(s, "/d/A.txt", false)).rejects.toThrow(
            "Not a directory: /d/A.txt",
        );
        // The registry passes the options object through.
        const viaCommand = (await COMMAND_HANDLERS.list_directory(s, {
            dirPath: "/d",
            options: { includeHidden: true },
        })) as unknown[];
        expect(viaCommand).toHaveLength(5);
    });

    it("lists the drives at the Computer level", async () => {
        const { s } = setup("windows", { logicalDrives: async () => ["C:\\", "D:\\"] });
        expect(await listDirectory(s, "computer://", false)).toEqual([
            {
                name: "C:",
                path: "C:\\",
                isDir: true,
                size: null,
                extension: null,
                modifiedTime: null,
            },
            {
                name: "D:",
                path: "D:\\",
                isDir: true,
                size: null,
                extension: null,
                modifiedTime: null,
            },
        ]);
        expect(await listDirectory(setup().s, "computer://", false)).toEqual([]);
    });

    it("creates, renames and deletes, refusing clashes and app directories", async () => {
        const { fs, s, calls } = setup();
        fs.writeFile("/w/readme.txt", one);
        fs.writeFile("/w/song.wav", one);
        expect(await createDirectory(s, "/w", " New ")).toBe("/w/New");
        await expect(createDirectory(s, "/w", "New")).rejects.toThrow("name_exists");
        await expect(createDirectory(s, "computer://", "x")).rejects.toThrow("virtual_path");
        await expect(createDirectory(s, "/w/readme.txt", "x")).rejects.toThrow("Not a directory");
        fs.writeFile("/app/config/app.json", one);
        await expect(createDirectory(s, "/app/config", "x")).rejects.toThrow("protected_path");

        const renamed = await renamePath(s, "/w/readme.txt", "README.md");
        expect(renamed).toBe("/w/README.md");
        expect(await fs.exists("/w/readme.txt")).toBe(false);
        expect(await renamePath(s, "/w/song.wav", "song.wav ")).toBe("/w/song.wav");
        await expect(renamePath(s, "/w/song.wav", "README.md")).rejects.toThrow("name_exists");
        await expect(renamePath(s, "/w/gone", "x")).rejects.toThrow("not_found");
        await expect(renamePath(s, "computer://", "x")).rejects.toThrow("not_found");

        expect(await deletePaths(s, ["/w/README.md"], true)).toEqual({ ok: true, deleted: 1 });
        expect(
            await deletePaths(s, ["/w/song.wav", "/w/missing.wav", " ", "computer://"], false),
        ).toEqual({
            ok: false,
            deleted: 1,
            error: "not found: /w/missing.wav",
        });
        expect(calls).toEqual(["trash /w/song.wav"]);
        expect(await deletePaths(s, ["/app/config/app.json"], true)).toMatchObject({
            ok: false,
            error: "protected path: /app/config/app.json",
        });
    });

    it("stats paths without following links", async () => {
        const { fs, s } = setup();
        fs.writeFile("/x/a.wav", one);
        expect(await statPaths(s, [" /x/a.wav ", "/x", "/nope"])).toEqual([
            { path: "/x/a.wav", exists: true, isDir: false },
            { path: "/x", exists: true, isDir: true },
            { path: "/nope", exists: false, isDir: false },
        ]);
    });

    it("encodes the preview prefix as f32 little-endian", async () => {
        const { fs, s } = setup("linux", {
            decodeAudioPrefix: async () => ({
                sampleRate: 8000,
                channels: 2,
                samples: new Float32Array([1, -1, 0.5, 0.25, 9]),
            }),
        });
        fs.writeFile("/a.mp3", one);
        const reply = await readAudioPreview(s, "/a.mp3", 1);
        expect(reply).toEqual({ sampleRate: 8000, channels: 2, pcmBase64: "AACAPwAAgL8=" });
        await expect(readAudioPreview(s, "/b.mp3", null)).rejects.toThrow("Not a file: /b.mp3");
    });

    it("opens paths outside the app directories only", async () => {
        const { s, opened } = setup();
        expect(await openPathWithDefaultApp(s, "/app/cache/x")).toEqual({
            ok: false,
            error: "protected_path",
        });
        expect(await openPathWithDefaultApp(s, "  ")).toEqual({ ok: false, error: "empty path" });
        expect(await openPathWithDefaultApp(s, " /m/a.wav ")).toEqual({ ok: true });
        expect(opened).toEqual(["/m/a.wav"]);
    });

    it("reveals files, opens a folder, or announces the place on mobile", async () => {
        const revealed: string[][] = [];
        const desktop = setup("linux", { revealItems: async (f) => void revealed.push(f) });
        desktop.fs.writeFile("/o/a.wav", one);
        expect(await revealPaths(desktop.s, ["/o", "/o/a.wav", "/none"], "none")).toEqual({
            ok: true,
            count: 1,
        });
        expect(revealed).toEqual([["/o/a.wav"]]);
        expect(await revealPaths(desktop.s, ["/o"], "none")).toEqual({ ok: true, path: "/o" });
        expect(await revealPaths(desktop.s, [], "no paths given")).toEqual({
            ok: false,
            error: "no paths given",
        });
        const mobile = setup("android");
        mobile.fs.writeFile("/o/a.wav", one);
        expect(await revealPaths(mobile.s, ["/o/a.wav"], "none")).toEqual({
            ok: true,
            count: 1,
            path: "/o/a.wav",
            directory: "/o",
            announced: true,
        });
    });
});
