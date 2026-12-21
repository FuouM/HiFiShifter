/**
 * The parameter commands' paths the kernel trace leaves out (`kernel/paramFrames.parity.test.ts`
 * covers the rest): a pitch read with compose on and a dyn read, which ask the host to schedule
 * analysis (stage F), the engine-availability hook, the frame-count cap, the PFB2 encoding
 * and the command arguments.
 */
import { describe, expect, it } from "vitest";

import { targetParamFrames } from "../kernel/linkedParams.ts";
import { encodeParamFramesBinary } from "../kernel/paramFrames.ts";
import { stretchLinkedParamsInRootRange } from "../kernel/paramTransforms.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { seed } from "../kernel/testing/parityTrace.ts";
import { DEFAULT_FRAME_PERIOD_MS } from "../kernel/defaults.ts";
import type { SessionHost } from "./session.ts";
import { createTsBackend } from "./backend.ts";

async function setup(host: Partial<SessionHost> = {}) {
    const backend = createTsBackend({ fs: memoryFs({ flavor: "posix", cwd: "/" }), ...host });
    backend.session.timeline = await seed();
    const invoke = (cmd: string, args: Record<string, unknown>) =>
        backend.invoke(cmd, args) as Promise<Record<string, unknown>>;
    return { backend, tl: () => backend.session.timeline, invoke };
}

const read = (trackId: string, param: string, extra: Record<string, unknown> = {}) => ({
    trackId,
    param,
    startFrame: 0,
    frameCount: 4,
    ...extra,
});

describe("parameter commands", () => {
    it("reads pitch with compose on: schedules the original line and reports its state", async () => {
        const scheduled: string[] = [];
        const engines: string[] = [];
        const { tl, invoke } = await setup({
            schedulePitchOrig: (root) => {
                scheduled.push(root);
                // Analysis lands while scheduling: the read must see it.
                tl().params_by_root_track[root].pitch_orig = [60, 61, 0, 0];
                tl().params_by_root_track[root].pitch_edit_user_modified = true;
                return true;
            },
            pitchBackendAvailable: (engine) => (engines.push(engine), engine === "world"),
        });
        tl().tracks.find((t) => t.id === "track_bus")!.compose_enabled = true;
        tl().params_by_root_track.track_bus.pitch_edit = [0, 64, 0, 0];
        tl().params_by_root_track.track_bus.pitch_edit_user_modified = false;
        const out = await invoke("get_param_frames", read("track_vox", "pitch"));
        expect(scheduled).toEqual(["track_bus"]);
        expect(out.root_track_id).toBe("track_bus");
        expect(out.analysis_pending).toBe(true);
        expect(out.pitch_edit_user_modified).toBe(true);
        expect(out.orig).toEqual([60, 61, 0, 0]);
        expect(out.edit).toEqual([60, 64, 0, 0]);
        expect(out.edited).toEqual([false, true, false, false]);
        expect(out.orig_state).toBe("absent");
        expect(out.reference_kind).toBe("source_curve");
        expect(typeof out.geometry_signature).toBe("string");
        // track_bus has no algorithm of its own: "unknown" runs NSF-HiFiGAN.
        expect(engines).toEqual(["nsf_hifigan"]);
        expect(out.pitch_edit_backend_available).toBe(false);

        // With the content key set and the layout current, the line is ready.
        const entry = tl().params_by_root_track.track_bus;
        entry.pitch_orig_key = "k";
        entry.pitch_layout_key = out.geometry_signature as string;
        const again = await invoke("get_param_frames", read("track_bus", "pitch"));
        expect(again.orig_state).toBe("ready");
        entry.pitch_layout_key = "old";
        expect((await invoke("get_param_frames", read("track_bus", "pitch"))).orig_state).toBe(
            "stale",
        );
    });

    it("reads pitch on vslib and no-algorithm tracks without asking for an engine", async () => {
        const { tl, invoke } = await setup({
            pitchBackendAvailable: () => {
                throw new Error("not asked");
            },
        });
        expect(
            (await invoke("get_param_frames", read("track_ref", "pitch")))
                .pitch_edit_backend_available,
        ).toBe(true);
        tl().tracks.find((t) => t.id === "track_ref")!.pitch_analysis_algo = "None";
        expect(
            (await invoke("get_param_frames", read("track_ref", "pitch")))
                .pitch_edit_backend_available,
        ).toBe(true);
        tl().tracks.find((t) => t.id === "track_ref")!.pitch_analysis_algo = "WorldDll";
        await expect(invoke("get_param_frames", read("track_ref", "pitch"))).rejects.toThrow();
    });

    it("reads dyn against the baseline, with the unset bitmap and the source key", async () => {
        const scheduled: string[] = [];
        const { tl, invoke } = await setup({
            scheduleDynOrig: (root) => (scheduled.push(root), false),
        });
        const entry = tl().params_by_root_track.track_bus;
        entry.dyn_orig = [0.5, -1, NaN, 0.25];
        entry.dyn_orig_source_key = "src";
        entry.extra_curves.dyn = [-1, 0.75, Infinity, 0];
        const out = await invoke(
            "get_param_frames",
            read("track_vox", "dyn", { withSentinel: true }),
        );
        expect(scheduled).toEqual(["track_bus"]);
        expect(out.analysis_pending).toBe(false);
        expect(out.orig).toEqual([0.5, 0, 0, 0.25]);
        expect(out.edit).toEqual([0.5, 0.75, 0, 0]);
        expect(out.edited).toEqual([false, true, false, true]);
        expect(out.edit_sentinel).toEqual([true, false, true, false]);
        expect(out.dyn_orig_key).toBe("src");
        expect(out.reference_kind).toBe("source_curve");
        // The source key belongs to dyn reads only.
        expect(await invoke("get_param_frames", read("track_vox", "volume"))).not.toHaveProperty(
            "dyn_orig_key",
        );
        const plain = await invoke("get_param_frames", read("track_vox", "dyn"));
        expect(plain).not.toHaveProperty("edit_sentinel");
        // Without the hook nothing is pending.
        const bare = await setup();
        const none = await bare.invoke("get_param_frames", read("track_vox", "dyn"));
        expect(none.analysis_pending).toBe(false);
        expect(none).not.toHaveProperty("dyn_orig_key");
    });

    it("caps the frame count past the project and says so", async () => {
        const { tl, invoke } = await setup();
        const cap = targetParamFrames(tl(), DEFAULT_FRAME_PERIOD_MS) + 2 ** 20;
        const out = await invoke(
            "get_param_frames",
            read("track_ref", "volume", { frameCount: cap + 5 }),
        );
        expect(out.truncated).toBe(true);
        expect((out.edit as number[]).length).toBe(cap);
        const exact = await invoke(
            "get_param_frames",
            read("track_ref", "volume", { frameCount: cap, binary: true }),
        );
        expect(exact).not.toHaveProperty("truncated");
        expect(exact.edit).toEqual([]);
        expect(exact).not.toHaveProperty("edited");
    });

    it("encodes PFB2: a 16-byte header (magic, count, two zero words), orig, edit, edited bytes", () => {
        const bytes = Uint8Array.from(
            atob(encodeParamFramesBinary([1, 0.5], [2, -1], [true, false])),
            (c) => c.charCodeAt(0),
        );
        const view = new DataView(bytes.buffer);
        expect(new TextDecoder().decode(bytes.subarray(0, 4))).toBe("PFB2");
        expect([
            view.getUint32(4, true),
            view.getUint32(8, true),
            view.getUint32(12, true),
        ]).toEqual([2, 0, 0]);
        expect([view.getFloat32(16, true), view.getFloat32(20, true)]).toEqual([1, 0.5]);
        expect([view.getFloat32(24, true), view.getFloat32(28, true)]).toEqual([2, -1]);
        expect([...bytes.subarray(32)]).toEqual([1, 0]);
    });

    it("writes through the command: f32 values, the present bitmap, history and publish", async () => {
        const published: number[] = [];
        const scheduled: string[] = [];
        const { backend, tl, invoke } = await setup({
            onTimelinePublished: () => published.push(1),
            scheduleDynOrig: (root) => (scheduled.push(root), true),
        });
        const depth = () => backend.session.historyStateJson().records.length;
        const before = depth();
        expect(
            await invoke("set_param_frames", {
                trackId: "track_ref",
                param: "volume",
                startFrame: 1,
                values: [0.1, 0.2],
                present: [true],
            }),
        ).toEqual({ ok: true });
        expect(tl().params_by_root_track.track_ref.extra_curves.volume).toEqual([
            1,
            Math.fround(0.1),
            1,
        ]);
        expect(depth()).toBe(before + 1);
        expect(published).toHaveLength(1);
        expect(backend.session.project.dirty).toBe(true);
        await invoke("set_param_frames", {
            trackId: "track_ref",
            param: "dyn",
            startFrame: 0,
            values: [0.5],
            checkpoint: false,
        });
        expect(depth()).toBe(before + 1);
        expect(scheduled).toEqual(["track_ref"]);
        await expect(
            invoke("set_param_frames", { trackId: "track_ref", param: "volume", startFrame: 0 }),
        ).rejects.toThrow();

        expect(
            await invoke("restore_param_frames", {
                trackId: "track_ref",
                param: "volume",
                startFrame: 0,
                frameCount: 3,
            }),
        ).toEqual({ ok: true });
        expect(tl().params_by_root_track.track_ref.extra_curves.volume).toEqual([1, 1, 1]);
        expect(depth()).toBe(before + 2);

        expect(
            await invoke("set_static_param", {
                trackId: "track_ref",
                param: "formant",
                value: 0.75,
            }),
        ).toEqual({ ok: true });
        expect(
            await invoke("get_static_param", { trackId: "track_ref", param: "formant" }),
        ).toEqual({
            ok: true,
            root_track_id: "track_ref",
            param: "formant",
            value: 0.75,
        });
        expect(depth()).toBe(before + 3);
    });

    it("reads an unrecognised algorithm with NSF-HiFiGAN's tables", async () => {
        const { tl, invoke } = await setup();
        tl().tracks.find((t) => t.id === "track_ref")!.pitch_analysis_algo = "Unknown";
        const out = await invoke("get_param_frames", read("track_ref", "breath_gain"));
        expect(out.edit).toEqual([1, 1, 1, 1]);
        tl().tracks.find((t) => t.id === "track_ref")!.pitch_analysis_algo = "WorldDll";
        expect((await invoke("get_param_frames", read("track_ref", "breath_gain"))).edit).toEqual([
            0, 0, 0, 0,
        ]);
    });

    it("answers a blank track id as no root", async () => {
        const { invoke } = await setup();
        const out = await invoke("get_param_frames", read(" ", "volume", { startFrame: 7 }));
        expect(out).toMatchObject({ ok: false, root_track_id: "", start_frame: 7, orig: [] });
        expect(
            await invoke("set_param_frames", {
                trackId: "",
                param: "volume",
                startFrame: 0,
                values: [1],
            }),
        ).toEqual({ ok: false });
        expect(
            await invoke("restore_param_frames", {
                trackId: "",
                param: "volume",
                startFrame: 0,
                frameCount: 1,
            }),
        ).toEqual({ ok: false });
        expect(await invoke("get_static_param", { trackId: "", param: "formant" })).toEqual({
            ok: false,
            root_track_id: "",
            param: "formant",
            value: 0,
        });
    });
    it("converts volume and dyn only once the baseline is ready", async () => {
        let pending = true;
        const scheduled: string[] = [];
        const published: number[] = [];
        const { backend, tl, invoke } = await setup({
            scheduleDynOrig: (root) => (scheduled.push(root), pending),
            onTimelinePublished: () => published.push(1),
        });
        const args = {
            trackId: "track_vox",
            from: "volume",
            ranges: [{ startFrame: 0, frameCount: 2 }],
        };
        const depth = () => backend.session.historyStateJson().records.length;
        const before = depth();
        expect(await invoke("convert_mix_param", args)).toEqual({
            ok: false,
            reason: "analysis_pending",
        });
        expect(depth()).toBe(before);
        pending = false;
        const entry = tl().params_by_root_track.track_bus;
        entry.dyn_orig = [0.5, 0.5];
        entry.extra_curves.volume = [0.5, 1];
        expect(await invoke("convert_mix_param", args)).toEqual({
            ok: true,
            convertedFrames: 2,
            skippedFrames: 0,
        });
        expect(entry.extra_curves.volume.slice(0, 2)).toEqual([1, 1]);
        expect(entry.extra_curves.dyn.slice(0, 2)).toEqual([0.25, 0.5]);
        // Before the work, after the writes: two schedules per conversion.
        expect(scheduled).toEqual(["track_bus", "track_bus", "track_bus"]);
        expect(published).toHaveLength(1);
        expect(depth()).toBe(before + 1);
        await expect(
            invoke("convert_mix_param", { ...args, ranges: [{ startFrame: -1, frameCount: 1 }] }),
        ).rejects.toThrow();
        // Without the scheduler a root with no params is refused before any undo step.
        const noHook = await setup();
        const noHookDepth = noHook.backend.session.historyStateJson().records.length;
        expect(await noHook.invoke("convert_mix_param", { ...args, trackId: "ghost" })).toEqual({
            ok: false,
            reason: "params_missing",
        });
        expect(noHook.backend.session.historyStateJson().records).toHaveLength(noHookDepth);
    });

    it("stretches the linked curves through the command", async () => {
        const { backend, tl, invoke } = await setup();
        tl().params_by_root_track.track_ref.tension_edit.splice(0, 4, 10, 20, 30, 40);
        const mapping = { oldStartSec: 0, oldLengthSec: 0.02, newStartSec: 0, newLengthSec: 0.01 };
        const depth = () => backend.session.historyStateJson().records.length;
        const before = depth();
        expect(
            await invoke("stretch_track_linked_params", {
                trackId: "track_ref",
                mappings: [mapping],
            }),
        ).toEqual({ ok: true });
        expect(depth()).toBe(before);
        expect(tl().params_by_root_track.track_ref.tension_edit.slice(0, 4)).toEqual([
            10, 40, 0, 0,
        ]);
        await invoke("stretch_track_linked_params", {
            trackId: "track_ref",
            mappings: [],
            checkpoint: true,
        });
        expect(depth()).toBe(before + 1);
        await expect(
            invoke("stretch_track_linked_params", { trackId: "track_ref", mappings: [{}] }),
        ).rejects.toThrow();
        // A non-finite length (which JSON cannot carry) skips its mapping.
        const before2 = JSON.stringify(tl().params_by_root_track.track_ref);
        stretchLinkedParamsInRootRange(tl(), "track_ref", [
            { ...mapping, newLengthSec: Infinity },
            { ...mapping, oldLengthSec: NaN },
        ]);
        expect(JSON.stringify(tl().params_by_root_track.track_ref)).toBe(before2);
    });
});
