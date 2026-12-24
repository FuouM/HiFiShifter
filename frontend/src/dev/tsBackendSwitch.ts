/**
 * Dev switch for the TypeScript backend port (`src/tsBackend`): with `?tsbackend=1` in the
 * URL the app talks to the port instead of Tauri, so the port can be tried in a plain browser.
 * Files live in memory for the page's lifetime (`/config` for settings, `/docs` for
 * documents, `/data` for imported media, `/tmp` for baked audio). Glue and audio export render on
 * the DSP Worker, playback on another one. Commands not ported yet (analysis: stage F) fail with "not ported
 * yet", as the transport reports them.
 */

import { installTsBackend } from "../services/ipc/transport.tsBackend";
import { frontendLog } from "../services/frontendLog";
import { webAudioOutput } from "../tsBackend/audio/audioOutput";
import { Player } from "../tsBackend/audio/player";
import { DspClient } from "../tsBackend/dsp/dspClient";
import { createDspHost } from "../tsBackend/dsp/dspHost";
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
    const player = new Player({
        fs,
        client: new DspClient(),
        openOutput: webAudioOutput,
        log: (line) => frontendLog("warn", `playback: ${line}`),
    });
    const backend = createTsBackend({
        fs,
        configDir: "/config",
        documentsDir: "/docs",
        localDataDir: "/data",
        tempDir: "/tmp",
        nowMs: () => Date.now(),
        player,
        onTimelinePublished: () => player.timelineChanged(),
        ...createDspHost({
            fs,
            client: new DspClient(),
            tempDir: "/tmp",
            onBakeFailed: (e) => frontendLog("warn", `glue render failed: ${e.message}`),
        }),
    });
    const { session } = backend;
    player.attach(session);
    installTsBackend(backend);
    return backend;
}
