/**
 * What the export trace can't pin (`exportCommands.parity.test.ts`): progress events, cancelling,
 * and which clips the DSP host sends to the Worker.
 */
import { beforeEach, describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/export-trace.json?raw";
import { DspClient } from "../dsp/dspClient.ts";
import { createDspHost } from "../dsp/dspHost.ts";
import type { DspCall } from "../dsp/dspProtocol.ts";
import { memoryFs, type MemoryFs } from "../kernel/memoryFs.ts";
import { normalizeClipTakes } from "../kernel/timeline.ts";
import { decode } from "../serde/codec.ts";
import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import { parseJsonWire } from "../serde/wire.ts";
import { backendForSession } from "./backend.ts";
import { Session } from "./session.ts";

const TONE = "/a/tone.wav";
let fs: MemoryFs;
let session: Session;
let calls: DspCall[];
let terminated: number;
let events: unknown[];
/** Answers a call; by default with progress 0.5 and a four-byte file. */
let answer: (call: DspCall, send: (message: object) => void) => void;

const invoke = (command: string, args?: Record<string, unknown>) =>
    backendForSession(session).invoke(command, args) as Promise<Record<string, unknown>>;
const request = (extra: object = {}) => ({
    request: { mode: "project", range: { kind: "all" }, projectOutputDir: "/out", ...extra },
});
const separated = request({
    mode: "separated",
    separatedOutputDir: "/out",
    separatedTargets: ["bass", "lead"].map((trackId) => ({ kind: "root", trackId })),
});
const event = (active: boolean, mode: string, progress: number | null, at: string) => {
    const [current, total] = at.split("/").map(Number);
    return { active, mode, progress, current, total };
};
const until = async (done: () => boolean) => {
    while (!done()) await new Promise((r) => setTimeout(r));
};

beforeEach(() => {
    calls = [];
    events = [];
    terminated = 0;
    answer = ({ call }, send) => {
        send({ call, progress: 0.5 });
        send({ call, ok: true, file: new Uint8Array(4) });
    };
    fs = memoryFs({ flavor: "posix", cwd: "/", files: { [TONE]: new Uint8Array(8) } });
    const client = new DspClient(() => {
        const listeners: ((event: MessageEvent) => void)[] = [];
        return {
            postMessage: (message) => {
                calls.push(message as DspCall);
                answer(message as DspCall, (data) =>
                    listeners.forEach((l) => l({ data } as MessageEvent)),
                );
            },
            addEventListener: (_type, listener) => listeners.push(listener),
            terminate: () => terminated++,
        };
    });
    session = new Session({ fs, ...createDspHost({ fs, client, tempDir: "/tmp" }) });
    session.listen("export_audio_progress", (payload) => events.push(payload));
    const text = JSON.stringify(JSON.parse(fixtureText).timeline);
    session.timeline = decode(
        "TimelineState",
        parseJsonWire(text.replaceAll("<fixtures>/ts-port/channel/mono16.wav", TONE)),
    ) as TimelineState;
    normalizeClipTakes(session.timeline);
});

describe("export progress", () => {
    it("reports a project export", async () => {
        await invoke("export_audio_advanced", request());
        expect(events).toEqual([
            event(true, "project", 0, "0/1"),
            event(true, "project", 0.5, "1/1"),
            event(false, "project", 1, "1/1"),
        ]);
    });

    it("counts separated files, also one that is there already", async () => {
        fs.writeFile("/out/0_$& 100%.wav", new Uint8Array(1));
        const reply = await invoke("export_audio_advanced", separated);
        expect(reply).toMatchObject({ ok: false, cancelled: false, count: 2 });
        expect(events).toEqual([
            event(true, "separated", 0, "0/2"),
            event(true, "separated", 0.5, "1/2"),
            event(true, "separated", 0.75, "2/2"),
            event(true, "separated", 1, "2/2"),
            event(false, "separated", 1, "2/2"),
        ]);
    });
});

describe("cancelling", () => {
    it("stops the Worker, writes nothing and leaves the next export to a new one", async () => {
        const finish = answer;
        answer = () => {};
        const exporting = invoke("export_audio_advanced", separated);
        await until(() => calls.length === 1);
        expect(await invoke("cancel_export_audio")).toEqual({ ok: true, active: true });
        expect(await exporting).toMatchObject({
            ok: false,
            cancelled: true,
            count: 1,
            tracks: [{ track_id: "bass", cancelled: true, error: "export_cancelled" }],
        });
        expect(events.at(-1)).toEqual(event(false, "separated", null, "2/2"));
        expect(terminated).toBe(1);
        expect(await fs.exists("/out/0_$& 100%.wav")).toBe(false);
        expect(await invoke("cancel_export_audio")).toEqual({ ok: true, active: false });

        answer = finish;
        expect(await invoke("export_audio_advanced", request())).toMatchObject({ ok: true });
        // The new Worker holds nothing yet.
        expect(calls.at(-1)!.sources.map((s) => s.id)).toEqual([TONE]);
    });

    it("keeps the file an export was to replace", async () => {
        const old = new Uint8Array([1, 2, 3]);
        fs.writeFile("/out/Untitled.wav", old);
        answer = () => {};
        const overwriteExistingPaths = ["/out/Untitled.wav"];
        const exporting = invoke("export_audio_advanced", request({ overwriteExistingPaths }));
        await until(() => calls.length === 1);
        await invoke("cancel_export_audio");
        expect(await exporting).toMatchObject({ cancelled: true });
        expect(await fs.readRange("/out/Untitled.wav", 0, 9)).toEqual(old);
    });
});

describe("what is rendered", () => {
    const heard = () => {
        const { request } = calls.at(-1)!.work as { request: string };
        return (JSON.parse(request).timeline.clips as { id: string; muted: boolean }[])
            .filter((c) => !c.muted)
            .map((c) => c.id);
    };

    it("leaves out clips without their file, on muted tracks and outside the range", async () => {
        await invoke("export_audio_advanced", request());
        expect(heard()).toEqual(["a", "b", "c", "e"]);
        const range = { kind: "custom", startSec: 0.25, endSec: 0.35 };
        await invoke("export_audio_advanced", request({ range, projectFileName: "part" }));
        expect(heard()).toEqual(["b", "e"]);
        const [lead] = session.timeline.tracks;
        lead.solo = true;
        lead.muted = true;
        await invoke("export_audio_advanced", request({ projectFileName: "solo" }));
        expect(heard()).toEqual(["a", "b", "e"]);
        // The session's own clips stay as they are.
        expect(session.timeline.clips.some((c) => c.muted)).toBe(false);
    });

    it("fails, and says so, without a host that renders", async () => {
        session = new Session({ fs });
        const reply = await invoke("export_audio_advanced", request());
        expect(reply).toMatchObject({ ok: false, error: "audio export is not available" });
    });
});
