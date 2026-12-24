/**
 * The WASI calls of the DSP module (`backend/hifishifter-dsp-wasm`), for a browser or webview.
 * The module gets a clock, random bytes, its log output and one folder in memory (`MEDIA_DIR`),
 * from which its decoders read and to which its encoders write. It has no environment, no
 * arguments and no other folder.
 */

/** The folder of `WasiShim.files`, as the module sees it. */
export const MEDIA_DIR = "/media";

const ERRNO_SUCCESS = 0;
const ERRNO_BADF = 8;
const ERRNO_NOENT = 44;
const ERRNO_INVAL = 28;
const ERRNO_NOTSUP = 58;

/** The descriptor WASI gives the first preopened folder. */
const DIR_FD = 3;
const FILETYPE_DIRECTORY = 3;
const FILETYPE_REGULAR_FILE = 4;
const OFLAGS_CREAT = 1;
const OFLAGS_TRUNC = 8;
const ALL_RIGHTS = 0xffff_ffff_ffff_ffffn;

const CLOCK_REALTIME = 0;
/** `crypto.getRandomValues` refuses more at once. */
const RANDOM_CHUNK = 65536;

interface OpenFile {
    bytes: Uint8Array;
    /** How much of `bytes` is the file: the rest is room for more writes. */
    size: number;
    at: number;
    /** The name to store a written file under when it is closed. */
    writes: string | null;
}

/** `proc_exit`: the module stopped itself (a Rust panic or a C++ throw). It is unusable after. */
export class WasiExit extends Error {
    readonly code: number;
    constructor(code: number) {
        super(`the DSP module exited with code ${code}`);
        this.code = code;
        this.name = "WasiExit";
    }
}

export interface WasiShim {
    imports: WebAssembly.Imports;
    /**
     * The files in `MEDIA_DIR` by name. Add one before the call that reads it. A file that the
     * module writes is here once the module has closed it.
     */
    files: Map<string, Uint8Array>;
    /** Call once after instantiation: the memory to write to, then the module's initializers. */
    start(instance: WebAssembly.Instance): void;
}

/** `log` gets each complete line the module writes to stdout or stderr. */
export function createWasiShim(log: (line: string) => void = () => {}): WasiShim {
    let memory: WebAssembly.Memory | null = null;
    let pending = "";
    const decoder = new TextDecoder();
    // A new view per call: the buffer is replaced whenever the memory grows.
    const view = (): DataView => {
        if (memory === null) throw new Error("the DSP module is not started");
        return new DataView(memory.buffer);
    };
    const files = new Map<string, Uint8Array>();
    const open = new Map<number, OpenFile>();
    let nextFd = DIR_FD + 1;
    const nameAt = (ptr: number, len: number): string =>
        new TextDecoder().decode(new Uint8Array(view().buffer, ptr, len));
    const write = (file: OpenFile, part: Uint8Array): void => {
        const end = file.at + part.length;
        if (end > file.bytes.length) {
            const grown = new Uint8Array(Math.max(end, 2 * file.bytes.length, 1 << 16));
            grown.set(file.bytes.subarray(0, file.size));
            file.bytes = grown;
        }
        file.bytes.set(part, file.at);
        file.at = end;
        file.size = Math.max(file.size, end);
    };
    /** `filestat`: only the type and the size mean something here. */
    const writeStat = (out: number, type: number, size: number): number => {
        const v = view();
        new Uint8Array(v.buffer, out, 64).fill(0);
        v.setUint8(out + 16, type);
        v.setBigUint64(out + 24, 1n, true);
        v.setBigUint64(out + 32, BigInt(size), true);
        return ERRNO_SUCCESS;
    };
    const nowNs = (clock: number): bigint =>
        clock === CLOCK_REALTIME
            ? BigInt(Date.now()) * 1_000_000n
            : BigInt(Math.round(performance.now() * 1e6));

    const calls: Record<string, (...args: never[]) => number> = {
        clock_time_get(clock: number, _precision: bigint, out: number) {
            view().setBigUint64(out, nowNs(clock), true);
            return ERRNO_SUCCESS;
        },
        random_get(ptr: number, len: number) {
            const bytes = new Uint8Array(view().buffer, ptr, len);
            for (let at = 0; at < len; at += RANDOM_CHUNK)
                crypto.getRandomValues(bytes.subarray(at, at + RANDOM_CHUNK));
            return ERRNO_SUCCESS;
        },
        environ_sizes_get(count: number, size: number) {
            const v = view();
            v.setUint32(count, 0, true);
            v.setUint32(size, 0, true);
            return ERRNO_SUCCESS;
        },
        environ_get: () => ERRNO_SUCCESS,
        fd_write(fd: number, iovs: number, count: number, written: number) {
            const file = open.get(fd);
            if (fd !== 1 && fd !== 2 && (file === undefined || file.writes === null))
                return ERRNO_BADF;
            const v = view();
            let total = 0;
            for (let i = 0; i < count; i++) {
                const ptr = v.getUint32(iovs + 8 * i, true);
                const len = v.getUint32(iovs + 8 * i + 4, true);
                const part = new Uint8Array(v.buffer, ptr, len);
                if (file === undefined) pending += decoder.decode(part, { stream: true });
                else write(file, part);
                total += len;
            }
            v.setUint32(written, total, true);
            if (file !== undefined) return ERRNO_SUCCESS;
            const lines = pending.split("\n");
            pending = lines.pop() ?? "";
            for (const line of lines) log(line);
            return ERRNO_SUCCESS;
        },
        proc_exit(code: number): number {
            throw new WasiExit(code);
        },
        sched_yield: () => ERRNO_SUCCESS,
        poll_oneoff: () => ERRNO_NOTSUP,
        fd_prestat_get(fd: number, out: number) {
            if (fd !== DIR_FD) return ERRNO_BADF;
            const v = view();
            v.setUint32(out, 0, true);
            v.setUint32(out + 4, MEDIA_DIR.length, true);
            return ERRNO_SUCCESS;
        },
        fd_prestat_dir_name(fd: number, ptr: number, len: number) {
            if (fd !== DIR_FD) return ERRNO_BADF;
            const name = new TextEncoder().encode(MEDIA_DIR).subarray(0, len);
            new Uint8Array(view().buffer, ptr, len).set(name);
            return ERRNO_SUCCESS;
        },
        path_open(
            fd: number,
            _lookup: number,
            ptr: number,
            len: number,
            oflags: number,
            _rights: bigint,
            _inheriting: bigint,
            _flags: number,
            out: number,
        ) {
            if (fd !== DIR_FD) return ERRNO_BADF;
            const name = nameAt(ptr, len);
            // The encoders only write whole new files (`File::create`).
            const create = (oflags & (OFLAGS_CREAT | OFLAGS_TRUNC)) !== 0;
            const bytes = create ? new Uint8Array() : files.get(name);
            if (bytes === undefined) return ERRNO_NOENT;
            open.set(nextFd, { bytes, size: bytes.length, at: 0, writes: create ? name : null });
            view().setUint32(out, nextFd++, true);
            return ERRNO_SUCCESS;
        },
        path_filestat_get(fd: number, _lookup: number, ptr: number, len: number, out: number) {
            if (fd !== DIR_FD) return ERRNO_BADF;
            const bytes = files.get(nameAt(ptr, len));
            if (bytes === undefined) return ERRNO_NOENT;
            return writeStat(out, FILETYPE_REGULAR_FILE, bytes.length);
        },
        fd_close(fd: number) {
            const file = open.get(fd);
            if (file === undefined) return ERRNO_BADF;
            open.delete(fd);
            if (file.writes !== null) files.set(file.writes, file.bytes.slice(0, file.size));
            return ERRNO_SUCCESS;
        },
        fd_seek(fd: number, offset: bigint, whence: number, out: number) {
            const file = open.get(fd);
            if (file === undefined) return ERRNO_BADF;
            const base = [0, file.at, file.size][whence];
            if (base === undefined) return ERRNO_INVAL;
            const at = base + Number(offset);
            if (at < 0) return ERRNO_INVAL;
            file.at = at;
            view().setBigUint64(out, BigInt(at), true);
            return ERRNO_SUCCESS;
        },
        fd_read(fd: number, iovs: number, count: number, out: number) {
            const file = open.get(fd);
            if (file === undefined) return ERRNO_BADF;
            const v = view();
            let total = 0;
            for (let i = 0; i < count; i++) {
                const ptr = v.getUint32(iovs + 8 * i, true);
                const len = v.getUint32(iovs + 8 * i + 4, true);
                const part = file.bytes.subarray(file.at, Math.min(file.size, file.at + len));
                new Uint8Array(v.buffer, ptr, len).set(part);
                file.at += part.length;
                total += part.length;
                if (part.length < len) break;
            }
            v.setUint32(out, total, true);
            return ERRNO_SUCCESS;
        },
        fd_filestat_get(fd: number, out: number) {
            const file = open.get(fd);
            if (file !== undefined) return writeStat(out, FILETYPE_REGULAR_FILE, file.size);
            return fd === DIR_FD ? writeStat(out, FILETYPE_DIRECTORY, 0) : ERRNO_BADF;
        },
        fd_fdstat_get(fd: number, out: number) {
            if (fd !== DIR_FD && !open.has(fd)) return ERRNO_BADF;
            const v = view();
            new Uint8Array(v.buffer, out, 24).fill(0);
            v.setUint8(out, fd === DIR_FD ? FILETYPE_DIRECTORY : FILETYPE_REGULAR_FILE);
            v.setBigUint64(out + 8, ALL_RIGHTS, true);
            v.setBigUint64(out + 16, ALL_RIGHTS, true);
            return ERRNO_SUCCESS;
        },
        fd_readdir: () => ERRNO_NOTSUP,
        // Folders and renames: nothing in the module needs them.
        path_create_directory: () => ERRNO_NOENT,
        path_rename: () => ERRNO_NOENT,
        path_unlink_file: (fd: number, ptr: number, len: number) =>
            fd === DIR_FD && files.delete(nameAt(ptr, len)) ? ERRNO_SUCCESS : ERRNO_NOENT,
    };

    return {
        files,
        imports: { wasi_snapshot_preview1: calls as WebAssembly.ModuleImports },
        start(instance) {
            memory = instance.exports.memory as WebAssembly.Memory;
            // Present in a reactor module only.
            (instance.exports._initialize as (() => void) | undefined)?.();
        },
    };
}
