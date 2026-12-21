/** An in-memory `HostFs`, for tests and for documents that never touch a disk. */

import type { FileStat, HostFs, HostFsWrite, PathFlavor } from "./host.ts";

export interface MemoryFsOptions {
    flavor: PathFlavor;
    cwd: string;
    /** Initial files: path -> bytes (modification time 0). */
    files?: Record<string, Uint8Array>;
}

export interface MemoryFs extends HostFs, HostFsWrite {
    writeFile(path: string, bytes: Uint8Array, mtimeSec?: number): void;
}

export function memoryFs(options: MemoryFsOptions): MemoryFs {
    const files = new Map<string, { bytes: Uint8Array; mtimeSec: number }>();
    for (const [path, bytes] of Object.entries(options.files ?? {}))
        files.set(path, { bytes, mtimeSec: 0 });
    const dirs = () => {
        const out = new Set<string>();
        const sepRe = options.flavor === "windows" ? /[\\/]/ : /\//;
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
        exists: async (path) => files.has(path) || dirs().has(path),
        isFile: async (path) => files.has(path),
        stat: async (path): Promise<FileStat | null> => {
            const f = files.get(path);
            return f ? { size: f.bytes.length, mtimeSec: f.mtimeSec } : null;
        },
        readRange: async (path, offset, length) => {
            const f = files.get(path);
            return f ? f.bytes.slice(offset, offset + length) : null;
        },
        writeFile: (path, bytes, mtimeSec = 0) => {
            files.set(path, { bytes, mtimeSec });
        },
        writeFileAtomic: async (path, bytes) => {
            files.set(path, { bytes: bytes.slice(), mtimeSec: 0 });
        },
    };
}
