/**
 * Project fragment parity with the app crate (stage E5b):
 * `tests/fixtures/ts-port/project-fragment-trace.json` holds a script of clip, track and project
 * copies and their pastes on the `v4-midi-legacy` project (pinned by
 * `backend/src-tauri/src/project_fragment/ts_port.rs`). The copied fragment is kept as
 * MessagePack bytes between steps, so every paste decodes what the last copy encoded; the copy of
 * the seed's MIDI clips pins the bytes too. Every step must give the same result, summary and state hash.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/project-fragment-trace.json?raw";
import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import { blake3Hex } from "./blake3.ts";
import { fmax } from "./numeric.ts";
import {
    buildClipFragment,
    buildProjectFragment,
    buildTrackFragment,
    decodeFragment,
    encodeFragment,
    mergeProjectFragment,
    type ProjectFragment,
} from "./projectFragment.ts";
import { draw, Names, seed, stateText } from "./testing/parityTrace.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    summary: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };

/** `curve_hash`: `len:blake3` of the curve's little-endian f32 bytes. */
function curveHash(curve: readonly number[]): string {
    const bytes = new Uint8Array(curve.length * 4);
    const view = new DataView(bytes.buffer);
    curve.forEach((v, i) => view.setFloat32(i * 4, v, true));
    return `${curve.length}:${blake3Hex(bytes)}`;
}

function fragmentValue(f: ProjectFragment, bytes: Uint8Array, hash: boolean): unknown {
    const tl = f.timeline;
    return {
        kind: f.kind,
        version: f.version,
        source: f.source_project_name,
        tracks: tl.tracks.map((t) => t.id),
        clips: tl.clips.map((c) => c.id),
        linked: Object.keys(f.linked_params_by_clip)
            .sort()
            .map((clip) => {
                const linked = f.linked_params_by_clip[clip];
                return {
                    clip,
                    frame_period_ms: linked.frame_period_ms,
                    pitch_edit: curveHash(linked.pitch_edit),
                    tension_edit: curveHash(linked.tension_edit),
                    extra: Object.keys(linked.extra_curves)
                        .sort()
                        .map((k) => [k, curveHash(linked.extra_curves[k])]),
                };
            }),
        params: tl.tracks.map((t) => t.id).filter((id) => id in tl.params_by_root_track),
        project_sec: tl.project_sec,
        next_track_order: tl.next_track_order,
        bytes: hash ? blake3Hex(bytes) : null,
    };
}

function run(tl: TimelineState, slot: { bytes: Uint8Array }, op: Op): unknown {
    const hash = op.hash === true;
    const copied = (
        r: { ok: true; value: ProjectFragment } | { ok: false; error: string },
    ): unknown => {
        if (!r.ok) return { error: r.error };
        slot.bytes = encodeFragment(r.value);
        return fragmentValue(r.value, slot.bytes, hash);
    };
    const decoded = (): ProjectFragment => {
        const r = decodeFragment(slot.bytes);
        if (!r.ok) throw new Error(r.error);
        return r.value;
    };
    switch (op.op) {
        case "draw":
            draw(
                tl,
                op.root as string,
                op.key as string,
                op.first as number,
                op.values as number[],
            );
            return null;
        case "group": {
            const group = op.group as string;
            for (const id of op.clips as string[]) {
                const clip = tl.clips.find((c) => c.id === id);
                if (clip) clip.group_id = group;
            }
            if (op.disabled === true) tl.disabled_group_ids.add(group);
            return null;
        }
        case "select":
            tl.selected_track_id = op.track as string;
            tl.playhead_sec = op.playhead as number;
            return null;
        case "copy_clips":
            return copied(buildClipFragment(tl, op.clips as string[], "Source"));
        case "copy_tracks":
            return copied(buildTrackFragment(tl, op.tracks as string[], "Source"));
        case "copy_project":
            return copied({ ok: true, value: buildProjectFragment(structuredClone(tl), "Whole") });
        case "paste": {
            const anchor = op.anchor;
            const merge = mergeProjectFragment(tl, decoded(), {
                anchorSec:
                    anchor === null
                        ? null
                        : typeof anchor === "string"
                          ? fmax(tl.playhead_sec, 0)
                          : (anchor as number),
                trackPlacement:
                    op.placement === "append_at_end" ? "append_at_end" : "selected_tracks_relative",
            });
            return { ...merge };
        }
        case "decode_version": {
            const fragment = decoded();
            fragment.version = op.version as number;
            const r = decodeFragment(encodeFragment(fragment));
            return r.ok ? { ok: true, version: r.value.version } : { error: r.error };
        }
        case "decode_bytes": {
            const hex = op.hex as string;
            const bytes = new Uint8Array(hex.length / 2);
            for (let i = 0; i < bytes.length; i++)
                bytes[i] = parseInt(hex.slice(2 * i, 2 * i + 2), 16);
            return { ok: decodeFragment(bytes).ok };
        }
        default:
            throw new Error(`unknown op ${op.op}`);
    }
}

function summary(tl: TimelineState, names: Names): unknown {
    const n = names.name;
    return {
        tracks: tl.tracks.map(
            (t) =>
                `${n(t.id)} '${t.name}' parent=${t.parent_id === null ? "" : n(t.parent_id)} ` +
                `order=${t.order} compose=${t.compose_enabled}`,
        ),
        clips: tl.clips.map(
            (c) =>
                `${n(c.id)} '${c.name}' track=${n(c.track_id)} start=${c.start_sec} ` +
                `length=${c.length_sec} group=${c.group_id === null ? "" : n(c.group_id)}`,
        ),
        roots: Object.keys(tl.params_by_root_track).map(n).sort(),
        selected: tl.selected_track_id === null ? null : n(tl.selected_track_id),
        playhead: tl.playhead_sec,
        project_sec: tl.project_sec,
        next_track_order: tl.next_track_order,
        disabled_groups: tl.disabled_group_ids.size,
    };
}

describe("project fragments", () => {
    it(
        "replay the app's copies and pastes with the same results and states",
        { timeout: 60_000 },
        async () => {
            const tl = await seed();
            const slot = { bytes: new Uint8Array() };
            const names = new Names();
            names.noteTimeline(tl);
            expect(fixture.trace).toHaveLength(fixture.script.length);
            let last: unknown = null;
            fixture.script.forEach((op, step) => {
                const result = run(tl, slot, op);
                names.noteTimeline(tl);
                const expected = fixture.trace[step];
                const label = `step ${step} (${op.op})`;
                expect(names.renameJson(result) ?? null, label).toEqual(expected.result);
                const now = summary(tl, names);
                const shown = JSON.stringify(now) === JSON.stringify(last) ? null : now;
                last = now;
                expect(shown, label).toEqual(expected.summary);
                const text = stateText(names, tl);
                expect(blake3Hex(new TextEncoder().encode(text)), label).toBe(
                    expected.state_blake3,
                );
            });
        },
    );
});
