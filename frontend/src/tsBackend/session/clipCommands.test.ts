/**
 * The stage-D2 clip commands through the TS backend: argument names as the registry sends
 * them, the undo step each leaves (or doesn't), publishing, the ripple and "lock param
 * lines" settings, and reply shapes. The operations themselves are pinned against the kernel
 * by `kernel/clipMoves.parity.test.ts`.
 */
import { describe, expect, it } from "vitest";

import v4 from "../../../../backend/hifishifter-kernel/tests/fixtures/projects/v4-midi-legacy.json?raw";
import { memoryFs } from "../kernel/memoryFs.ts";
import { createTsBackend } from "./backend.ts";
import type { SessionSettings } from "./session.ts";

type Clip = { id: string; start_sec: number; track_id: string; group_id?: string | null };
type Reply = Record<string, unknown> & {
    ok: boolean;
    clips: Clip[];
    disabled_group_ids?: string[];
    revision?: number;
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
    const start = (r: Reply, id: string) => r.clips.find((c) => c.id === id)!.start_sec;
    return { backend, call, depth, start };
}

describe("stage-D2 clip commands", () => {
    it("moves a clip as one undo step, with the edits under it when lines are locked", async () => {
        const { backend, call, depth, start } = await setup();
        const params = backend.session.timeline.params_by_root_track.track_bus;
        params.tension_edit = new Array(1400).fill(0);
        params.tension_edit[1210] = 0.5; // under clip_follow (6 s, 1 s long, root track_bus)
        const before = depth();
        const moved = await call("move_clip", {
            clipId: "clip_follow",
            startSec: 7,
            trackId: null,
        });
        expect(start(moved, "clip_follow")).toBe(7);
        expect(moved.project).toBeDefined();
        expect(depth()).toBe(before + 1);
        const curve = backend.session.timeline.params_by_root_track.track_bus.tension_edit;
        expect([curve[1210], curve[1410]]).toEqual([0, 0.5]);
        const undone = await call("history_step", { delta: -1 });
        expect(start(undone, "clip_follow")).toBe(6);
    });

    it("ripples later clips on the track when ripple is on", async () => {
        const { call, start } = await setup({ rippleMode: "track", lockParamLines: false });
        // track_ref: clip_ref [0, 4), clip_bend [4, 6); removing clip_ref closes up.
        const removed = await call("remove_clips", { clipIds: ["clip_ref"] });
        expect(start(removed, "clip_bend")).toBe(0);
        expect(start(removed, "clip_audio")).toBe(1); // another track: untouched
        const moved = await call("move_clips", {
            moves: [{ clipId: "clip_audio", startSec: 2, autoFadeInSec: 0.25 }],
        });
        expect(start(moved, "clip_follow")).toBe(7); // follows the 1 s shift of clip_audio
        const audio = moved.clips.find((c) => c.id === "clip_audio") as Clip & {
            auto_fade_in_sec: number;
        };
        expect(audio.auto_fade_in_sec).toBe(0.25);
    });

    it("reads and writes linked params", async () => {
        const { call, backend } = await setup();
        const missing = await call("get_clip_linked_params", { clipId: "missing" });
        expect(missing).toEqual({ ok: false, error: "clip_not_found" });
        await call("apply_clip_linked_params", {
            clipId: "clip_follow",
            linkedParams: { pitchEdit: [61.5, 62], extraCurves: { pan: [0.5] } },
        });
        type Linked = { pitchEdit: number[]; extraCurves: Record<string, number[]> };
        const reply: unknown = await call("get_clip_linked_params", { clipId: "clip_follow" });
        const got = reply as { ok: boolean; linkedParams: Linked };
        expect(got.ok).toBe(true);
        expect(got.linkedParams.pitchEdit.slice(0, 3)).toEqual([61.5, 62, 0]);
        expect(got.linkedParams.extraCurves.pan[0]).toBe(0.5);
        expect("framePeriodMs" in got.linkedParams).toBe(false);
        expect(
            backend.session.timeline.tracks.find((t) => t.id === "track_bus")!.compose_enabled,
        ).toBe(true);
    });

    it("closes gaps, and leaves no undo step when there is nothing to close", async () => {
        const { call, depth, start } = await setup();
        const before = depth();
        const closed = await call("close_track_gaps", { trackId: "track_vox", fromSec: 2 });
        expect(start(closed, "clip_follow")).toBe(4); // aligned to clip_audio's end
        expect(depth()).toBe(before + 1);
        const again = await call("close_track_gaps", { trackId: "track_vox", fromSec: 2 });
        expect(depth()).toBe(before + 1);
        expect(again.project).toBeDefined();
    });

    it("groups without publishing, and skips no-op group commands", async () => {
        const { call, depth, backend } = await setup();
        const version = backend.session.timelineVersion;
        const before = depth();
        await call("group_clips", { clipIds: ["clip_ref"] });
        expect(depth()).toBe(before);
        // As in the app: two clips in no group read as "already in one group" (the guard
        // collects `Option<group_id>`), so nothing happens.
        const refused = await call("group_clips", { clipIds: ["clip_ref", "clip_bend"] });
        expect(refused.clips.find((c) => c.id === "clip_ref")!.group_id).toBeUndefined();
        expect(depth()).toBe(before);
        backend.session.timeline.clips.find((c) => c.id === "clip_bend")!.group_id = "old";
        const grouped = await call("group_clips", { clipIds: ["clip_ref", "clip_bend"] });
        const group = grouped.clips.find((c) => c.id === "clip_ref")!.group_id!;
        expect(group).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/);
        expect(depth()).toBe(before + 1);
        const toggled = await call("toggle_group_disabled", { groupId: group });
        expect(toggled.disabled_group_ids).toEqual([group]);
        await call("ungroup_clips", { clipIds: ["clip_audio"] });
        expect(depth()).toBe(before + 2);
        const ungrouped = await call("ungroup_clips", { clipIds: ["clip_ref"] });
        expect(ungrouped.clips.every((c) => c.group_id === undefined)).toBe(true);
        expect("disabled_group_ids" in ungrouped).toBe(false);
        // Only the three checkpoints advanced the version: no publish.
        expect(backend.session.timelineVersion).toBe(version + 3);
    });
});
