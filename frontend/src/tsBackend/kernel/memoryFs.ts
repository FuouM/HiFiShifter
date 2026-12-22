/** An in-memory `HostFs`, for tests and for documents that never touch a disk. */

import type { FileStat, HostFs, HostFsWrite, PathFlavor } from "./host.ts";
import { readWavHeader, readWavInfo } from "./wavHeader.ts";

export interface MemoryFsOptions {
    flavor: PathFlavor;
    cwd: string;
    /** Initial files: path -> bytes (modification time 0). */
    files?: Record<string, Uint8Array>;
}

export interface MemoryFs extends HostFs, HostFsWrite {
    writeFile(path: string, bytes: Uint8Array, mtimeSec?: number): void;
    /** Deletes a file (no-op when absent). */
    removeFile(path: string): void;
}

export function memoryFs(options: MemoryFsOptions): MemoryFs {
    const store = new Map<string, { bytes: Uint8Array; mtimeSec: number }>();
    // `a/./b` names `a/b`, as on a real file system (REAPER's `./media/x.wav` sources).
    const sepRe = options.flavor === "windows" ? /[\\/]/ : /\//;
    const dotRe = options.flavor === "windows" ? /[\\/]\.(?=[\\/]|$)/g : /\/\.(?=\/|$)/g;
    const key = (path: string) => path.replace(dotRe, "");
    const files = {
        get: (path: string) => store.get(key(path)),
        has: (path: string) => store.has(key(path)),
        set: (path: string, v: { bytes: Uint8Array; mtimeSec: number }) => store.set(key(path), v),
        delete: (path: string) => store.delete(key(path)),
        keys: () => store.keys(),
    };
    for (const [path, bytes] of Object.entries(options.files ?? {}))
        files.set(path, { bytes, mtimeSec: 0 });
    // Directories made empty by `createDirAll`.
    const madeDirs = new Set<string>();
    const dirs = () => {
        const out = new Set<string>(madeDirs);
        for (const d of madeDirs) {
            const parts = d.split(sepRe);
            for (let i = 1; i < parts.length; i++)
                out.add(parts.slice(0, i).join(d.includes("\\") ? "\\" : "/"));
        }
        for (const path of files.keys()) {
            const parts = path.split(sepRe);
            for (let i = 1; i < parts.length; i++)
                out.add(parts.slice(0, i).join(path.includes("\\") ? "\\" : "/"));
        }
        return out;
    };
    return {
        flavor: options.flavor,
        cwd: () => options.cwd,
        // A root (`/`, `C:\\`) exists once anything is stored under it.
        exists: async (path) =>
            files.has(path) ||
            dirs().has(key(path)) ||
            (/^(?:\/|[A-Za-z]:[\\/])$/.test(path) && (store.size > 0 || madeDirs.size > 0)),
        isFile: async (path) => files.has(path),
        stat: async (path): Promise<FileStat | null> => {
            const f = files.get(path);
            return f ? { size: f.bytes.length, mtimeSec: f.mtimeSec } : null;
        },
        readRange: async (path, offset, length) => {
            const f = files.get(path);
            return f ? f.bytes.slice(offset, offset + length) : null;
        },
        // `.wav` files go through hound; under another name the media probe still recognises
        // a RIFF/WAVE file by its content. Other media can't be probed in memory.
        audioHeader: async (path) => {
            const f = files.get(path);
            return f && (/\.wav$/i.test(path) || isRiffWave(f.bytes))
                ? readWavHeader(f.bytes)
                : null;
        },
        audioInfo: async (path, previewPoints) => {
            const f = files.get(path);
            return f && (/\.wav$/i.test(path) || isRiffWave(f.bytes))
                ? readWavInfo(f.bytes, previewPoints)
                : null;
        },
        writeFile: (path, bytes, mtimeSec = 0) => {
            files.set(path, { bytes, mtimeSec });
        },
        removeFile: (path) => {
            files.delete(path);
        },
        writeFileAtomic: async (path, bytes) => {
            files.set(path, { bytes: bytes.slice(), mtimeSec: 0 });
        },
        createDirAll: async (path) => {
            if (files.has(path)) throw new Error(`File exists: ${path}`);
            madeDirs.add(key(path).replace(/[\\/]+$/, ""));
        },
        deleteFile: async (path) => {
            if (!files.delete(path)) throw new Error(`No such file: ${path}`);
        },
        readDir: async (path) => {
            const dir = key(path).replace(/[\\/]+$/, "");
            const allDirs = dirs();
            if (!allDirs.has(dir)) return null;
            const out = new Map<string, { name: string; isDir: boolean; isFile: boolean }>();
            const prefix = dir + (options.flavor === "windows" ? "\\" : "/");
            const child = (p: string) => {
                if (!p.startsWith(prefix)) return null;
                const rest = p.slice(prefix.length);
                return rest.length === 0 ? null : rest.split(sepRe)[0];
            };
            for (const p of files.keys()) {
                const name = child(p);
                if (name === null) continue;
                const isFile = p.slice(prefix.length) === name;
                out.set(name, { name, isDir: !isFile, isFile });
            }
            for (const d of allDirs) {
                const name = child(d);
                if (name !== null && !out.has(name))
                    out.set(name, { name, isDir: true, isFile: false });
            }
            return [...out.values()].sort((a, b) =>
                a.name < b.name ? -1 : a.name > b.name ? 1 : 0,
            );
        },
    };
}

/** `RIFF....WAVE`: a WAV file whatever its name. */
function isRiffWave(bytes: Uint8Array): boolean {
    const tag = (at: number) => String.fromCharCode(...bytes.subarray(at, at + 4));
    return bytes.length >= 12 && tag(0) === "RIFF" && tag(8) === "WAVE";
}
