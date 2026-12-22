/**
 * The stage-D commands through the TS backend: argument names as the registry sends them,
 * the undo step each leaves (or doesn't, on a failure or a no-op), and the reply shapes of
 * the Rust commands. The operations themselves are pinned against the kernel by
 * `kernel/editOps.parity.test.ts`.
 */
import { describe, expect, it } from "vitest";

import v4 from "../../../../backend/hifishifter-kernel/tests/fixtures/projects/v4-midi-legacy.json?raw";
import { memoryFs } from "../kernel/memoryFs.ts";
import { createTsBackend } from "./backend.ts";

type Clip = {
    id: string;
    active_take_id: string | null;
    takes: Array<{ id: string; name: string }>;
};
type Reply = Record<string, unknown> & {
    ok: boolean;
    tracks: Array<{ id: string; name: string; parent_id: string | null; volume: number }>;
    clips: Clip[];
    selected_track_id: string | null;
    missing_files?: string[];
    created_clip_ids?: string[];
    created_track_ids?: string[];
    revision?: number;
};

async function setup() {
    const fs = memoryFs({
        flavor: "posix",
        cwd: "/",
        files: { "/p/v4.json": new TextEncoder().encode(v4) },
    });
    let clock = 0;
    const backend = createTsBackend({ fs, nowMs: () => (clock += 10) });
    const call = (cmd: string, args?: Record<string, unknown>) =>
        backend.invoke(cmd, args) as Promise<Reply>;
    const opened = await call("open_project", { projectPath: "/p/v4.json" });
    expect(opened.ok).toBe(true);
    const depth = () => backend.session.historyDepths()[0];
    return { backend, call, depth };
}

describe("stage-D edit commands", () => {
    it("add, move, edit and remove tracks, each one undo step", async () => {
        const { call, depth } = await setup();
        const added = await call("add_track", { name: "Lead", parentTrackId: null });
        const lead = added.tracks.find((t) => t.name === "Lead")!;
        expect(added.selected_track_id).toBe(lead.id);
        const moved = await call("move_track", {
            trackId: lead.id,
            targetIndex: 0,
            parentTrackId: "track_bus",
        });
        expect(moved.tracks.find((t) => t.id === lead.id)!.parent_id).toBe("track_bus");
        const edited = await call("set_track_state", { trackId: lead.id, volume: 40, name: " L " });
        const track = edited.tracks.find((t) => t.id === lead.id)!;
        expect([track.volume, track.name]).toEqual([16, "L"]);
        const dup = await call("duplicate_track", { trackId: "track_bus" });
        expect(dup.created_track_ids?.length).toBe(4);
        await call("remove_track", { trackId: lead.id });
        expect(depth()).toBe(5);
        const undo = await call("history_step", { delta: -1 });
        expect(undo.tracks.some((t) => t.id === lead.id)).toBe(true);
    });

    it("add_track_tree replies with the timeline and the new ids", async () => {
        const { call } = await setup();
        const reply = (await call("add_track_tree", {
            nodes: [{ name: "Folder" }, { name: "A", parentIndex: 0 }],
            insertIndex: 0,
        })) as unknown as { timeline: Reply; createdTrackIds: string[] };
        expect(reply.createdTrackIds).toHaveLength(2);
        const [folder, a] = reply.createdTrackIds;
        expect(reply.timeline.tracks[0].id).toBe(folder);
        expect(reply.timeline.tracks.find((t) => t.id === a)!.parent_id).toBe(folder);
    });

    it("take commands validate before their checkpoint", async () => {
        const { call, depth } = await setup();
        const before = depth();
        const missing = await call("set_clip_active_take", {
            clipId: "clip_audio",
            takeId: "nope",
        });
        expect(missing.ok).toBe(false);
        expect(missing.missing_files).toEqual(["take not found: nope"]);
        expect("revision" in missing).toBe(false);
        const last = await call("remove_clip_take", { clipId: "clip_ref", takeId: "x" });
        expect(last.missing_files).toEqual(["cannot remove the last take"]);
        // Cycling single-take clips is a no-op: no step.
        await call("cycle_clip_takes", { clipIds: ["clip_ref"], direction: 1 });
        expect(depth()).toBe(before);

        const switched = await call("set_clip_active_take", {
            clipId: "clip_audio",
            takeId: "take_b",
        });
        expect(switched.clips.find((c) => c.id === "clip_audio")!.active_take_id).toBe("take_b");
        const dup = await call("duplicate_clip_take", { clipId: "clip_audio", takeId: "take_a" });
        const takes = dup.clips.find((c) => c.id === "clip_audio")!.takes;
        expect(takes.map((t) => t.name)).toEqual(["a.wav", "b.wav", "a.wav Copy"]);
        // `checkpoint: false` joins the previous step.
        await call("rename_clip_take", {
            clipId: "clip_audio",
            takeId: takes[2].id,
            name: "Comp",
            checkpoint: false,
        });
        expect(depth()).toBe(before + 2);
    });

    it("pack and explode report the clips they create", async () => {
        const { call } = await setup();
        const packed = await call("pack_clips_into_takes", { clipIds: ["clip_ref", "clip_audio"] });
        expect(packed.created_clip_ids).toHaveLength(1);
        const id = packed.created_clip_ids![0];
        expect(packed.clips.find((c) => c.id === id)!.takes).toHaveLength(3);
        const exploded = await call("explode_clip_takes", { clipId: id });
        expect(exploded.created_clip_ids).toHaveLength(3);
        const refused = await call("pack_clips_into_takes", { clipIds: ["clip_loop"] });
        expect(refused.missing_files).toEqual(["pack clips into takes failed"]);
    });

    it("MIDI pitch source is an undo step; preview is not", async () => {
        const { call, depth } = await setup();
        const before = depth();
        const stale = await call("set_midi_pitch_source", {
            clipId: "clip_bend",
            takeId: null,
            update: { enabled: true },
            expectedContentHash: "stale",
        });
        expect(stale.missing_files).toEqual(["midi_pitch_source_stale"]);
        expect("project" in stale).toBe(false);
        const ok = await call("set_midi_pitch_source", {
            clipId: "clip_bend",
            takeId: "take_bend",
            update: { enabled: true },
        });
        expect(ok.ok).toBe(true);
        expect(depth()).toBe(before + 1);
        const preview = await call("set_midi_preview", {
            clipId: "clip_bend",
            takeId: null,
            enabled: false,
            timbre: "saw",
        });
        expect(preview.ok).toBe(true);
        expect(depth()).toBe(before + 1);
        const notMidi = await call("set_midi_preview", { clipId: "clip_audio", enabled: true });
        expect(notMidi.missing_files).toEqual(["not_a_midi_take"]);
    });

    it("rejects missing required arguments as Tauri does", async () => {
        const { backend } = await setup();
        await expect(backend.invoke("remove_track", {})).rejects.toThrow("invalid args");
        await expect(backend.invoke("move_track", { trackId: "track_ref" })).rejects.toThrow(
            "invalid args",
        );
    });
});
