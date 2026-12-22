/**
 * The stage-D3 MIDI take, project-settings and tempo-map commands through the TS backend:
 * argument names as the registry sends them, reply shapes, and the undo step each leaves (or
 * doesn't). The MIDI operations themselves are pinned against the kernel by
 * `kernel/midiEdit.parity.test.ts`.
 */
import { describe, expect, it } from "vitest";

import v4 from "../../../../backend/hifishifter-kernel/tests/fixtures/projects/v4-midi-legacy.json?raw";
import { memoryFs } from "../kernel/memoryFs.ts";
import { createTsBackend } from "./backend.ts";

type Reply = Record<string, unknown> & { ok: boolean };
type Snapshot = { contentHash: string; takeId: string; data: { notes: unknown[] } };
type Payload = Reply & {
    clips: Array<{ id: string; name: string; track_id: string }>;
    created_clip_ids?: string[] | null;
    created_track_ids?: string[] | null;
    scope_clip_ids?: string[] | null;
    missing_files?: string[] | null;
    tempo_map?: Array<{ bpm: number; scale: unknown }> | null;
    bpm: number;
};
type Meta = {
    base_scale: string;
    use_custom_scale: boolean;
    beats_per_bar: number;
    time_signature_denominator: number;
    grid_size: string;
    dirty: boolean;
    stretch_algorithm_override: unknown;
};

async function setup() {
    const fs = memoryFs({
        flavor: "posix",
        cwd: "/",
        files: { "/p/v4.json": new TextEncoder().encode(v4) },
    });
    let clock = 0;
    const backend = createTsBackend({ fs, nowMs: () => (clock += 10) });
    const call = <T = Reply>(cmd: string, args?: Record<string, unknown>) =>
        backend.invoke(cmd, args) as Promise<T>;
    expect((await call("open_project", { projectPath: "/p/v4.json" })).ok).toBe(true);
    const depth = () => backend.session.historyDepths()[0];
    const lastOp = () => {
        const h = backend.session.historyStateJson() as unknown as {
            entries: Array<{ op?: string; label?: string }>;
        };
        return h.entries[h.entries.length - 1];
    };
    return { backend, call, depth, lastOp };
}

const note = (start: number, end: number, pitch: number) => ({
    start_sec: start,
    end_sec: end,
    note: pitch,
    velocity: 100,
    channel: 0,
});

describe("stage-D3 MIDI take commands", () => {
    it("get_midi_take returns the snapshot or the error", async () => {
        const { call } = await setup();
        const r = await call<Reply & { snapshot: Snapshot }>("get_midi_take", {
            clipId: "clip_ref",
            takeId: null,
        });
        expect(r.ok).toBe(true);
        expect(r.snapshot.contentHash).toMatch(/^[0-9a-f]{64}$/);
        expect(await call("get_midi_take", { clipId: "clip_audio" })).toEqual({
            ok: false,
            error: "not_a_midi_take",
        });
    });

    it("edit_midi_take commits one step, and a conflict leaves none", async () => {
        const { call, depth } = await setup();
        const { snapshot } = await call<{ snapshot: Snapshot }>("get_midi_take", {
            clipId: "clip_ref",
        });
        const before = depth();
        const stale = await call<Reply & { snapshot: Snapshot }>("edit_midi_take", {
            clipId: "clip_ref",
            takeId: null,
            patch: { expectedHash: "stale", ops: [{ type: "set_name", name: "x" }] },
        });
        expect(stale).toMatchObject({ ok: false, error: "midi_take_conflict" });
        expect(stale.snapshot.contentHash).toBe(snapshot.contentHash);
        expect(depth()).toBe(before);

        const bad = await call<Reply & { snapshot: Snapshot }>("edit_midi_take", {
            clipId: "clip_ref",
            patch: { ops: [{ type: "no_such_op" }] },
        });
        expect(bad.ok).toBe(false);
        expect(String(bad.error)).toMatch(/^invalid_patch: /);
        expect(bad.snapshot.contentHash).toBe(snapshot.contentHash);

        const r = await call<
            Reply & { contentHash: string; snapshot: Snapshot; payload: Payload; data: unknown }
        >("edit_midi_take", {
            clipId: "clip_ref",
            takeId: null,
            patch: {
                expectedHash: snapshot.contentHash,
                step: "velocity",
                ops: [{ type: "insert_notes", notes: [note(2.5, 3, 70)] }],
            },
        });
        expect(r.ok).toBe(true);
        expect(depth()).toBe(before + 1);
        expect(r.contentHash).toBe(r.snapshot.contentHash);
        expect(r.contentHash).not.toBe(snapshot.contentHash);
        expect(r.expressionRoundTrip).toBe("full");
        expect(r.snapshot.data.notes).toHaveLength(3);
        expect(r.payload.scope_clip_ids).toEqual(["clip_ref"]);
        expect(r.payload.project).toBeDefined();
    });

    it("create_midi_clip returns the clip, its take and a scoped payload", async () => {
        const { call, depth } = await setup();
        const before = depth();
        const r = await call<
            Reply & { clipId: string; takeId: string; snapshot: Snapshot; payload: Payload }
        >("create_midi_clip", {
            trackId: "track_ref",
            startSec: 12,
            lengthSec: 2,
            name: "Lead",
            pitchSource: null,
            init: { notes: [note(0, 1, 60)] },
        });
        expect(r.ok).toBe(true);
        expect(depth()).toBe(before + 1);
        expect(r.payload.created_clip_ids).toEqual([r.clipId]);
        expect(r.snapshot.takeId).toBe(r.takeId);
        expect(r.payload.clips.map((c) => c.id)).toEqual([r.clipId]);
        const bad = await call("create_midi_clip", {
            startSec: -1,
            lengthSec: 1,
            name: "x",
        });
        expect(bad).toEqual({ ok: false, error: "invalid_start_sec" });
    });

    it("attach and bake check first, then leave one step", async () => {
        const { call, depth } = await setup();
        const before = depth();
        const self = await call<Payload>("attach_midi_pitch_source", {
            clipId: "clip_ref",
            sourceClipId: "clip_ref",
            takeId: null,
            options: null,
        });
        expect(self.ok).toBe(false);
        expect(self.missing_files).toEqual(["midi_pitch_reference_self"]);
        expect(depth()).toBe(before);
        const attached = await call<Payload>("attach_midi_pitch_source", {
            clipId: "clip_audio",
            sourceClipId: "clip_bend",
            options: { channels: 65535, flatten: "lowest" },
        });
        expect(attached.ok).toBe(true);
        expect(depth()).toBe(before + 1);

        const baked = await call<Payload>("bake_midi_pitch_source", {
            request: { sourceClipId: "clip_ref", target: "new_track_below" },
        });
        expect(baked.ok).toBe(true);
        expect(depth()).toBe(before + 2);
        expect(baked.created_clip_ids).toHaveLength(1);
        expect(baked.created_track_ids).toHaveLength(1);
        const missing = await call<Payload>("bake_midi_pitch_source", {
            request: { sourceClipId: "clip_bend", takeId: "take_pure" },
        });
        expect(missing.missing_files).toEqual(["midi_pitch_source_missing"]);
        expect(depth()).toBe(before + 2);
    });
});

describe("stage-D3 project settings and tempo map", () => {
    it("scale changes mark the project dirty and edit the first tempo point as one step", async () => {
        const { call, depth, backend } = await setup();
        const before = depth();
        const base = backend.session.project.baseScale;
        expect(await call("set_project_base_scale", { baseScale: base })).toEqual({
            ok: true,
            base_scale: base,
        });
        const r = await call<{ ok: boolean; project: Meta }>("set_project_base_scale", {
            baseScale: "E",
        });
        expect(r.project.dirty).toBe(true);
        expect(r.project.base_scale).not.toBe(base);
        expect(depth()).toBe(before + 1);
        expect(backend.session.timeline.tempo_map![0].scale?.key).toBe(r.project.base_scale);
        const custom = await call<{ project: Meta }>("set_project_custom_scale", {
            customScale: { id: " ", name: "", notes: [12, 2, 4, 2] },
        });
        expect(custom.project.use_custom_scale).toBe(true);
        expect(backend.session.timeline.project_scale_notes).toEqual([0, 2, 4]);
    });

    it("timeline settings normalize and write the first tempo point as one step", async () => {
        const { call, depth, backend } = await setup();
        const cleared = await call<Payload>("set_timeline_tempo_map", { tempoMap: null });
        expect(cleared.ok).toBe(true);
        expect(backend.session.timeline.tempo_map).toBeNull();
        const created = await call<Payload>("set_timeline_tempo_map", {
            tempoMap: [
                { id: "tp_a", positionSec: 0, bpm: 100, numerator: 3, denominator: 4, scale: null },
            ],
        });
        expect(created.ok).toBe(true);
        expect(created.bpm).toBe(100);
        expect(created.tempo_map?.[0].scale).not.toBeNull();
        const afterMap = depth();
        const same = await call<Payload>("set_timeline_tempo_map", {
            tempoMap: backend.session.timeline.tempo_map!.map((p) => ({
                id: p.id,
                positionSec: p.position_sec,
                bpm: p.bpm,
                numerator: p.numerator,
                denominator: p.denominator,
                scale: p.scale,
            })),
        });
        expect(same.ok).toBe(true);
        expect(depth()).toBe(afterMap);

        const r = await call<{ project: Meta }>("set_project_timeline_settings", {
            beatsPerBar: 99,
            timeSignatureDenominator: 3,
            gridSize: "1/7",
        });
        expect(r.project).toMatchObject({
            beats_per_bar: 32,
            time_signature_denominator: 4,
            grid_size: "1/4",
        });
        expect(depth()).toBe(afterMap + 1);
        expect(backend.session.timeline.tempo_map![0].numerator).toBe(32);

        const stretch = await call<{ project: Meta }>("set_project_stretch_settings", {
            stretchAlgorithmOverride: "soundtouch",
            hifiganMelStretchOverride: null,
        });
        expect(stretch.project.stretch_algorithm_override).toBe("soundtouch");
    });
});
