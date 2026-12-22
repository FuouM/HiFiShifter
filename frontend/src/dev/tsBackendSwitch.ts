/**
 * Dev switch for the TypeScript backend port (`src/tsBackend`): with `?tsbackend=1` in the
 * URL the app talks to the port instead of Tauri, so the port can be tried in a plain browser.
 * Files live in memory for the page's lifetime (`/config` for settings, `/docs` for
 * documents). Commands not ported yet (playback, rendering and analysis: stage F) fail with
 * "not ported yet", as the transport reports them.
 */

import { installTsBackend } from "../services/ipc/transport.tsBackend";
import { memoryFs } from "../tsBackend/kernel/memoryFs";
import { createTsBackend, type TsBackendHandle } from "../tsBackend/session/backend";

/** Whether `search` (a URL query) asks for the TS backend. */
export function wantsTsBackend(search: string): boolean {
    const value = new URLSearchParams(search).get("tsbackend");
    return value !== null && value !== "0" && value !== "false";
}

/** Installs a TS backend over an in-memory file system and returns it. */
export function installDevTsBackend(): TsBackendHandle {
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    const backend = createTsBackend({
        fs,
        configDir: "/config",
        documentsDir: "/docs",
        nowMs: () => Date.now(),
    });
    installTsBackend(backend);
    return backend;
}
