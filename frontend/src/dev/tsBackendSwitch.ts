/**
 * Dev switch for the TypeScript backend port (`src/tsBackend`): with `?tsbackend=1` in the
 * URL the app talks to the port instead of Tauri, so the port can be tried in a plain browser.
 * Files live in memory for the page's lifetime (`/config` for settings, `/docs` for
 * documents, `/data` for imported media, `/tmp` for baked audio). Glue and audio export render on
 * the DSP Worker, playback on another one. Pitch analysis and NSF-HiFiGAN need the model files
 * of the working copy (`scripts/setup/fetch-models.py`); a Worker of their own runs them. Commands
 * not ported yet (note segmentation, breath separation) fail with "not ported yet", as the
 * transport reports them.
 */

import { installTsBackend } from "../services/ipc/transport.tsBackend";
import { frontendLog } from "../services/frontendLog";
import { webAudioOutput } from "../tsBackend/audio/audioOutput";
import { Player } from "../tsBackend/audio/player";
import { DspClient } from "../tsBackend/dsp/dspClient";
import { createDspHost } from "../tsBackend/dsp/dspHost";
import type { ModelName } from "../tsBackend/dsp/models";
import { OnnxClient, type ModelFile } from "../tsBackend/dsp/onnxClient";
import { PitchAnalysis } from "../tsBackend/dsp/pitchAnalysis";
import { memoryFs } from "../tsBackend/kernel/memoryFs";
import { createTsBackend, type TsBackendHandle } from "../tsBackend/session/backend";

/** Whether `search` (a URL query) asks for the TS backend. */
export function wantsTsBackend(search: string): boolean {
    const value = new URLSearchParams(search).get("tsbackend");
    return value !== null && value !== "0" && value !== "false";
}

/** The model files that are there, by path; the dev server serves them. */
const MODEL_URLS = import.meta.glob<string>(
    [
        "../../../backend/src-tauri/resources/models/fcpe/fcpe.onnx",
        "../../../backend/src-tauri/resources/models/nsf_hifigan/{pc_nsf_hifigan.onnx,config.json}",
    ],
    { query: "?url", import: "default" },
);

async function localModel(name: ModelName): Promise<ModelFile | null> {
    const get = async (file: string) => {
        const path = `../../../backend/src-tauri/resources/models/${file}`;
        const response = await fetch(await MODEL_URLS[path]());
        if (!response.ok) throw new Error(`${file}: HTTP ${response.status}`);
        return response;
    };
    const [onnx, config] = {
        fcpe: ["fcpe/fcpe.onnx"],
        nsf_hifigan: ["nsf_hifigan/pc_nsf_hifigan.onnx", "nsf_hifigan/config.json"],
    }[name];
    if (Object.keys(MODEL_URLS).every((path) => !path.endsWith(onnx))) return null;
    return {
        identity: onnx,
        config: config === undefined ? "" : await (await get(config)).text(),
        read: async () => new Uint8Array(await (await get(onnx)).arrayBuffer()),
    };
}

/** Installs a TS backend over an in-memory file system and returns it. */
export function installDevTsBackend(): TsBackendHandle {
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    const models = new OnnxClient(localModel);
    const client = new DspClient(undefined, models);
    const player = new Player({
        fs,
        client: new DspClient(undefined, models),
        openOutput: webAudioOutput,
        log: (line) => frontendLog("warn", `playback: ${line}`),
    });
    const pitch = new PitchAnalysis({
        fs,
        client,
        models,
        log: (line) => frontendLog("warn", line),
        onLineChanged: () => player.timelineChanged(),
    });
    const backend = createTsBackend({
        fs,
        configDir: "/config",
        documentsDir: "/docs",
        localDataDir: "/data",
        tempDir: "/tmp",
        nowMs: () => Date.now(),
        player,
        onTimelinePublished: () => {
            player.timelineChanged();
            pitch.timelineChanged();
        },
        ...pitch.hooks(),
        ...createDspHost({
            fs,
            client,
            tempDir: "/tmp",
            onBakeFailed: (e) => frontendLog("warn", `glue render failed: ${e.message}`),
        }),
    });
    const { session } = backend;
    player.attach(session);
    pitch.attach(session).catch((e: Error) => frontendLog("warn", `no models: ${e.message}`));
    installTsBackend(backend);
    return backend;
}
