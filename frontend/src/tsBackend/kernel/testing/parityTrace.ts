/**
 * Shared by the kernel parity tests that replay a Rust trace (`tests/ts_port_*.rs`): the id
 * renaming, the state snapshot that is hashed, and the `v4-midi-legacy` seed. Mirrors the
 * helpers of the Rust tests.
 */

import v4 from "../../../../../backend/hifishifter-kernel/tests/fixtures/projects/v4-midi-legacy.json?raw";
import { encode, typeDefault } from "../../serde/codec.ts";
import type { TimelineState, TrackParamsState } from "../../serde/kernelSchema.gen.ts";
import { ser, toJsonText, type Ser, type SerMap } from "../../serde/ser.ts";
import { memoryFs } from "../memoryFs.ts";
import { f32 } from "../numeric.ts";
import { loadProjectFile } from "../project/format.ts";
import { finalizeTimelineForSession } from "../project/migrate.ts";

export const FIXTURES = "/hfs/fixtures";
export const DASHED_UUID =
    /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/;

/** Created ids get stable names in order of first appearance (see the Rust test). */
export class Names {
    private toName = new Map<string, string>();
    private toId = new Map<string, string>();
    private counts = new Map<string, number>();

    /** `prefix_<32 hex>` and `prefix_<dashed UUID>` ids, and bare dashed UUIDs. */
    private static prefixOf(id: string): string | null {
        if (DASHED_UUID.test(id)) return "group";
        const at = id.indexOf("_");
        if (at < 0) return null;
        const rest = id.slice(at + 1);
        return /^[0-9a-fA-F]{32}$/.test(rest) || DASHED_UUID.test(rest) ? id.slice(0, at) : null;
    }

    note(id: string): void {
        const prefix = Names.prefixOf(id);
        if (prefix === null || this.toName.has(id)) return;
        const n = (this.counts.get(prefix) ?? 0) + 1;
        this.counts.set(prefix, n);
        this.toName.set(id, `${prefix}#${n}`);
        this.toId.set(`${prefix}#${n}`, id);
    }

    noteTimeline(tl: TimelineState): void {
        for (const t of tl.tracks) this.note(t.id);
        for (const c of tl.clips) {
            this.note(c.id);
            for (const t of c.takes) this.note(t.id);
            if (c.group_id !== null) this.note(c.group_id);
        }
        for (const point of tl.tempo_map ?? []) this.note(point.id);
    }

    name = (id: string): string => {
        const known = this.toName.get(id);
        if (known !== undefined) return known;
        // Ids derived from a created id, such as `clip_<hex>_take_1`.
        const at = id.indexOf("_");
        for (const len of [32, 36]) {
            const head = at + 1 + len;
            if (at >= 0 && id.length > head && id[head] === "_") {
                const name = this.toName.get(id.slice(0, head));
                if (name !== undefined) return `${name}${id.slice(head)}`;
            }
        }
        return id;
    };
    id = (name: string): string => this.toId.get(name) ?? name;

    /** Renames created ids (strings and keys) and scrubs the fixture folder. */
    rename(s: Ser): Ser {
        if (typeof s === "string") {
            const normalized = s.replace(/\\/g, "/");
            return normalized.includes(FIXTURES)
                ? normalized.split(FIXTURES).join("<fixtures>")
                : this.name(s);
        }
        if (Array.isArray(s)) return s.map((x) => this.rename(x));
        if (s !== null && typeof s === "object" && "entries" in s)
            return ser.map(s.entries.map(([k, v]) => [this.name(k), this.rename(v)] as const));
        return s;
    }

    renameJson(v: unknown): unknown {
        if (typeof v === "string") {
            const normalized = v.replace(/\\/g, "/");
            return normalized.includes(FIXTURES)
                ? normalized.split(FIXTURES).join("<fixtures>")
                : this.name(v);
        }
        if (Array.isArray(v)) return v.map((x) => this.renameJson(x));
        if (v !== null && typeof v === "object")
            return Object.fromEntries(
                Object.entries(v).map(([k, x]) => [this.name(k), this.renameJson(x)]),
            );
        return v;
    }
}

/**
 * The hashed state text of `check_trace`: the renamed `stateValue`, with
 * `disabled_group_ids` (a Rust `HashSet`) in name order.
 */
export function stateText(names: Names, tl: TimelineState): string {
    const state = names.rename(stateValue(tl)) as SerMap;
    const sorted = state.entries.map(([k, v]) => {
        if (k !== "timeline") return [k, v] as const;
        const timeline = (v as SerMap).entries.map(([tk, tv]) =>
            tk === "disabled_group_ids"
                ? ([tk, [...(tv as string[])].sort()] as const)
                : ([tk, tv] as const),
        );
        return [k, ser.map(timeline)] as const;
    });
    return toJsonText(ser.map(sorted), { asValue: true });
}

/** `state_value`: persisted fields plus the projection serde skips. */
export function stateValue(tl: TimelineState): Ser {
    const optF64 = (v: number | null): Ser => (v === null ? null : ser.f64(v));
    return ser.map([
        ["timeline", encode("TimelineState", tl)],
        [
            "clip_projections",
            tl.clips.map((clip) =>
                ser.map([
                    ["id", clip.id],
                    ["source_path", clip.source_path],
                    ["duration_sec", optF64(clip.duration_sec)],
                    ["gain", ser.f32(clip.gain)],
                    ["muted", clip.muted],
                    ["source_start_sec", ser.f64(clip.source_start_sec)],
                    ["source_end_sec", ser.f64(clip.source_end_sec)],
                    ["playback_rate", ser.f32(clip.playback_rate)],
                    ["reversed", clip.reversed],
                    ["channel_mode", ser.int(clip.channel_mode)],
                    ["loop_enabled", clip.loop_enabled],
                    [
                        "midi_take",
                        clip.midi_take === null ? null : encode("MidiTakeData", clip.midi_take),
                    ],
                ]),
            ),
        ],
    ]);
}

export async function seed(): Promise<TimelineState> {
    const path = `${FIXTURES}/projects/v4-midi-legacy.json`;
    const pf = loadProjectFile(new TextEncoder().encode(v4));
    const fs = memoryFs({ flavor: "posix", cwd: "/" });
    const { timeline } = await finalizeTimelineForSession(fs, pf.timeline, path, pf.version, {
        loopNewClipsDefault: true,
    });
    return timeline;
}

/** The test-only `draw` op of the Rust test: values written into a root's curve. */
export function draw(
    tl: TimelineState,
    root: string,
    key: string,
    first: number,
    values: number[],
) {
    const entry = (tl.params_by_root_track[root] ??= typeDefault(
        "TrackParamsState",
    ) as TrackParamsState);
    let curve: number[];
    let pad = 0;
    if (key === "pitch_edit") {
        entry.pitch_edit_user_modified = true;
        curve = entry.pitch_edit;
    } else if (key === "tension_edit") {
        curve = entry.tension_edit;
    } else {
        const param = key.slice("extra:".length);
        pad = param === "volume" || param === "breath_gain" ? 1 : param === "dyn" ? -1 : 0;
        curve = entry.extra_curves[param] ??= [];
    }
    while (curve.length < first + values.length) curve.push(pad);
    values.forEach((v, i) => (curve[first + i] = f32(v)));
}

/** `runs`: frames whose value differs from `pad`, as `first..last` runs. */
export function runs(values: readonly number[], pad: number): string {
    const out: string[] = [];
    let start: number | null = null;
    values.forEach((v, i) => {
        const hit = v !== pad;
        if (start === null && hit) start = i;
        else if (start !== null && !hit) {
            out.push(`${start}..${i - 1}`);
            start = null;
        }
    });
    if (start !== null) out.push(`${start}..${values.length - 1}`);
    return out.join(",");
}
