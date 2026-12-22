/**
 * The stage-D2b clip commands through the TS backend: argument names as the registry sends
 * them, the undo step each leaves (or doesn't), ripple on resize, the bulk command's
 * `checkpoint: false` rule and scoped reply, split selection and created ids. The operations
 * themselves are pinned against the kernel by `kernel/clipState.parity.test.ts`.
 */
import { describe, expect, it } from "vitest";

import v4 from "../../../../backend/hifishifter-kernel/tests/fixtures/projects/v4-midi-legacy.json?raw";
import { memoryFs } from "../kernel/memoryFs.ts";
import { createTsBackend } from "./backend.ts";
import type { SessionSettings } from "./session.ts";

type Clip = {
    id: string;
    name: string;
    start_sec: number;
    length_sec: number;
    track_id: string;
    muted: boolean;
};
type Reply = Record<string, unknown> & {
    ok: boolean;
    clips: Clip[];
    created_clip_ids?: string[];
    selected_clip_id?: string | null;
    scope_clip_ids?: string[];
    missing_files?: string[];
    project?: unknown;
};

async function setup(settings: Partial<SessionSettings> = {}) {
    const fs = memoryFs({
        flavor: "posix",
        cwd: "/",
        files: { "/p/v4.json": new TextEncoder().encode(v4) },
    });
    let clock = 0;
    const backend = createTsBackend({ fs, nowMs: () => (clock += 10) }, settings);
    const call = (cmd: string, args?: Record<string, unknown>) =>
        backend.invoke(cmd, args) as Promise<Reply>;
    expect((await call("open_project", { projectPath: "/p/v4.json" })).ok).toBe(true);
    const depth = () => backend.session.historyDepths()[0];
    const clip = (r: Reply, id: string) => r.clips.find((c) => c.id === id)!;
    return { backend, call, depth, clip };
}

describe("stage-D2b clip commands", () => {
    it("set_clip_state patches a clip and ripples later clips by its new right edge", async () => {
        const { call, depth, clip } = await setup({ rippleMode: "track" });
        const before = depth();
        // track_vox: clip_audio [1, 4), clip_follow [6, 7).
        const r = await call("set_clip_state", {
            clipId: "clip_audio",
            name: "renamed",
            lengthSec: 4,
            muted: true,
            checkpoint: null,
        });
        expect(depth()).toBe(before + 1);
        expect(r.project).toBeDefined();
        expect(clip(r, "clip_audio")).toMatchObject({
            name: "renamed",
            length_sec: 4,
            muted: true,
        });
        expect(clip(r, "clip_follow").start_sec).toBe(7);
        expect(clip(r, "clip_ref").start_sec).toBe(0); // another track
        await call("set_clip_state", { clipId: "clip_audio", muted: false, checkpoint: false });
        expect(depth()).toBe(before + 1);
        const undone = await call("history_step", { delta: -1 });
        expect(clip(undone, "clip_audio")).toMatchObject({ name: "vox.wav", length_sec: 3 });
    });

    it("set_clips_state_bulk refuses checkpoint:false outside an undo group", async () => {
        const { call, depth } = await setup();
        const before = depth();
        const refused = await call("set_clips_state_bulk", {
            updates: [{ clipId: "clip_audio", muted: true }],
            checkpoint: false,
            previewGestureId: null,
        });
        expect(refused.ok).toBe(false);
        expect(refused.missing_files).toEqual(["checkpoint:false without an open step"]);
        expect(depth()).toBe(before);

        const r = await call("set_clips_state_bulk", {
            updates: [
                { clipId: "clip_audio", muted: true },
                { clipId: "clip_follow", fadeInSec: 0.25 },
            ],
            checkpoint: null,
        });
        expect(depth()).toBe(before + 1);
        expect(r.scope_clip_ids).toEqual(["clip_audio", "clip_follow"]);
        expect(r.clips.map((c) => c.id)).toEqual(["clip_follow", "clip_audio"]);
        expect(r.project).toBeDefined();

        await call("begin_undo_group", { label: "slip" });
        const merged = await call("set_clips_state_bulk", {
            updates: [{ clipId: "clip_audio", muted: false }],
            checkpoint: false,
        });
        expect(merged.ok).toBe(true);
    });

    it("split_clip selects the right part and leaves no step at an edge", async () => {
        const { call, depth, backend } = await setup();
        const before = depth();
        const edge = await call("split_clip", { clipId: "clip_follow", splitSec: 6 });
        expect(edge.created_clip_ids ?? null).toBeNull();
        expect(depth()).toBe(before);
        const r = await call("split_clip", { clipId: "clip_follow", splitSec: 6.5 });
        expect(depth()).toBe(before + 1);
        expect(r.created_clip_ids).toHaveLength(1);
        expect(r.selected_clip_id).toBe(r.created_clip_ids![0]);
        expect(backend.session.timeline.clips).toHaveLength(7);
    });

    it("split_clips_at splits the eligible clips in order", async () => {
        const { call, depth } = await setup();
        const before = depth();
        const none = await call("split_clips_at", { clipIds: ["clip_follow"], splitSec: 20 });
        expect(none.ok).toBe(true);
        expect(depth()).toBe(before);
        const r = await call("split_clips_at", {
            clipIds: ["clip_loop", "clip_follow", "missing"],
            splitSec: 6.5,
        });
        expect(depth()).toBe(before + 1);
        expect(r.created_clip_ids).toHaveLength(2);
        expect(r.selected_clip_id).toBe(r.created_clip_ids![0]);
        const loopRight = r.clips.find((c) => c.id === r.created_clip_ids![0])!;
        expect(loopRight.track_id).toBe("track_vox2");
    });

    it("duplicate_clips_bulk copies onto the chosen tracks as one step", async () => {
        const { call, depth } = await setup();
        const before = depth();
        const r = await call("duplicate_clips_bulk", {
            payload: {
                sourceClipIds: ["clip_follow", "clip_ref"],
                deltaSec: 10,
                trackMode: { kind: "new_tracks" },
                selectCreatedClips: true,
            },
        });
        expect(depth()).toBe(before + 1);
        expect(r.created_clip_ids).toHaveLength(2);
        const copies = r.created_clip_ids!.map((id) => r.clips.find((c) => c.id === id)!);
        expect(copies.map((c) => [c.name, c.start_sec])).toEqual([
            ["follow Copy", 16],
            ["melody.mid Copy", 10],
        ]);
        expect(new Set(copies.map((c) => c.track_id)).size).toBe(2);
        expect(r.selected_clip_id).toBe(copies[0].id);
        await expect(call("duplicate_clips_bulk", { payload: { deltaSec: 1 } })).rejects.toThrow();
    });
});
