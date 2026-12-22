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
    const dirs = () => {
        const out = new Set<string>();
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
        exists: async (path) => files.has(path) || dirs().has(key(path)),
        isFile: async (path) => files.has(path),
        stat: async (path): Promise<FileStat | null> => {
            const f = files.get(path);
            return f ? { size: f.bytes.length, mtimeSec: f.mtimeSec } : null;
        },
        readRange: async (path, offset, length) => {
            const f = files.get(path);
            return f ? f.bytes.slice(offset, offset + length) : null;
        },
        // Headers of `.wav` files only (hound's path); other media can't be probed in memory.
        audioHeader: async (path) => {
            const f = files.get(path);
            return f && /\.wav$/i.test(path) ? readWavHeader(f.bytes) : null;
        },
        audioInfo: async (path, previewPoints) => {
            const f = files.get(path);
            return f && /\.wav$/i.test(path) ? readWavInfo(f.bytes, previewPoints) : null;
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
    };
}
