/**
 * Audio export parity with the app crate (stage F3).
 * `tests/fixtures/ts-port/export-trace.json` (pinned by
 * `backend/src-tauri/src/commands/synth/ts_port.rs`) runs the export commands over a small track
 * tree. The TS session replays the script with the real DSP module and must give the same
 * replies, file sizes included, and the same stored settings.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/export-trace.json?raw";
import { DspClient } from "../dsp/dspClient.ts";
import { createDspHost } from "../dsp/dspHost.ts";
import { DspModule } from "../dsp/dspModule.ts";
import { serveDsp, type DspPort } from "../dsp/dspProtocol.ts";
import { loadConfig, updateConfig } from "../kernel/appConfig.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { FIXTURES, Names } from "../kernel/testing/parityTrace.ts";
import { normalizeClipTakes } from "../kernel/timeline.ts";
import { decode } from "../serde/codec.ts";
import { toIpcValue } from "../serde/ipcValue.ts";
import type { ExportSettings, TimelineState } from "../serde/kernelSchema.gen.ts";
import { parseJsonWire, type Wire } from "../serde/wire.ts";
import { backendForSession } from "./backend.ts";
import { Session } from "./session.ts";
import { configEnv } from "./settingsCommands.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    settings: unknown;
}
const fixture = JSON.parse(fixtureText) as { timeline: unknown; script: Op[]; trace: Step[] };
const FILES = `${FIXTURES}/ts-port/export/files`;

/** `<fixtures>` and `<files>` in a script value as absolute paths. */
const absolute = <T>(value: T): T =>
    JSON.parse(
        JSON.stringify(value).replaceAll("<files>", FILES).replaceAll("<fixtures>", FIXTURES),
    ) as T;

const COMMANDS: Record<string, string> = {
    defaults: "get_export_audio_defaults",
    plan: "preview_export_audio_plan",
    export: "export_audio_advanced",
    quick: "quick_export_selected_clips",
};

describe("audio export", () => {
    it("replays the app's exports", async () => {
        const nodeFs = (await import(/* @vite-ignore */ "node:fs" as string)) as {
            readFileSync(path: string): Uint8Array<ArrayBuffer>;
        };
        const backend = new URL("../../../../backend/", import.meta.url).pathname;
        const wasm = await WebAssembly.compile(
            nodeFs.readFileSync(
                `${backend}hifishifter-dsp-wasm/prebuilt/hifishifter_dsp_wasm.wasm`,
            ),
        );
        const fs = memoryFs({ flavor: "posix", cwd: "/" });
        const tone = "ts-port/channel/mono16.wav";
        fs.writeFile(
            `${FIXTURES}/${tone}`,
            nodeFs.readFileSync(`${backend}hifishifter-kernel/tests/fixtures/${tone}`),
        );
        const client = new DspClient(() => {
            const { port1, port2 } = new MessageChannel();
            serveDsp(port2 as unknown as DspPort, () => DspModule.load(wasm));
            port1.start();
            port2.start();
            return port1 as unknown as DspPort;
        });
        const session = new Session({
            fs,
            configDir: `${FILES}/config`,
            ...createDspHost({ fs, client, tempDir: "/tmp" }),
        });
        const text = JSON.stringify(absolute(fixture.timeline));
        session.timeline = decode("TimelineState", parseJsonWire(text)) as TimelineState;
        normalizeClipTakes(session.timeline);
        const env = configEnv(session)!;
        const { invoke } = backendForSession(session);

        async function run(op: Op): Promise<unknown> {
            switch (op.op) {
                case "project":
                    session.project.name = op.name as string;
                    session.project.path = op.path as string | null;
                    return null;
                case "settings":
                    await updateConfig(env, (cfg) => {
                        cfg.export = decode(
                            "ExportSettings",
                            op.settings as Wire,
                        ) as ExportSettings;
                    });
                    return null;
                case "file":
                    fs.writeFile(op.path as string, new TextEncoder().encode("old"));
                    return null;
                case "defaults": {
                    const reply = (await invoke(COMMANDS.defaults, undefined)) as object;
                    return { ...reply, documentsDir: undefined };
                }
                case "save_synthesized":
                    return invoke(op.op, { outputPath: op.path });
                case "save_separated":
                    return invoke(op.op, { outputDir: op.dir });
                default:
                    return invoke(COMMANDS[op.op], { request: op.request });
            }
        }

        const names = new Names();
        let last = "";
        expect(fixture.trace).toHaveLength(fixture.script.length);
        for (const [step, op] of fixture.script.entries()) {
            const label = `step ${step} ${JSON.stringify(op)}`;
            const result = JSON.parse(JSON.stringify(await run(absolute(op)))) as unknown;
            const expected = fixture.trace[step];
            expect(names.renameJson(result), label).toEqual(expected.result);
            const stored = toIpcValue("ExportSettings", (await loadConfig(env)).export);
            const shown = JSON.stringify(stored) === last ? null : names.renameJson(stored);
            last = JSON.stringify(stored);
            expect(shown, label).toEqual(expected.settings);
        }
    });
});
