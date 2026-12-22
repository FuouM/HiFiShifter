/**
 * The WASI calls of the DSP module (`backend/hifishifter-dsp-wasm`), for a browser or webview.
 * The module gets a clock, random bytes and its log output. It has no environment, no
 * arguments and no files: every file call fails, which the kernel treats as "not there".
 */

const ERRNO_SUCCESS = 0;
const ERRNO_BADF = 8;
const ERRNO_NOENT = 44;
const ERRNO_NOTSUP = 58;

const CLOCK_REALTIME = 0;
/** `crypto.getRandomValues` refuses more at once. */
const RANDOM_CHUNK = 65536;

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
            if (fd !== 1 && fd !== 2) return ERRNO_BADF;
            const v = view();
            let total = 0;
            for (let i = 0; i < count; i++) {
                const ptr = v.getUint32(iovs + 8 * i, true);
                const len = v.getUint32(iovs + 8 * i + 4, true);
                pending += decoder.decode(new Uint8Array(v.buffer, ptr, len), { stream: true });
                total += len;
            }
            const lines = pending.split("\n");
            pending = lines.pop() ?? "";
            for (const line of lines) log(line);
            v.setUint32(written, total, true);
            return ERRNO_SUCCESS;
        },
        proc_exit(code: number): number {
            throw new WasiExit(code);
        },
        sched_yield: () => ERRNO_SUCCESS,
        poll_oneoff: () => ERRNO_NOTSUP,
        // No preopened folder, so no path can be opened and no descriptor is ever valid.
        fd_prestat_get: () => ERRNO_BADF,
        fd_prestat_dir_name: () => ERRNO_BADF,
        fd_close: () => ERRNO_BADF,
        fd_seek: () => ERRNO_BADF,
        fd_read: () => ERRNO_BADF,
        fd_readdir: () => ERRNO_BADF,
        fd_fdstat_get: () => ERRNO_BADF,
        fd_filestat_get: () => ERRNO_BADF,
        path_open: () => ERRNO_NOENT,
        path_filestat_get: () => ERRNO_NOENT,
        path_create_directory: () => ERRNO_NOENT,
        path_rename: () => ERRNO_NOENT,
        path_unlink_file: () => ERRNO_NOENT,
    };

    return {
        imports: { wasi_snapshot_preview1: calls as WebAssembly.ModuleImports },
        start(instance) {
            memory = instance.exports.memory as WebAssembly.Memory;
            // Present in a reactor module only.
            (instance.exports._initialize as (() => void) | undefined)?.();
        },
    };
}
