/**
 * What playback needs from a timeline: one stem per clip that can be heard. A stem is the clip's
 * finished audio from the offline mixer (source, pitch, stretch, channel mode, fades and
 * automation) without the clip gain and the track faders, which the block mixer applies. So a
 * fader, mute, solo or gain change renders nothing.
 */

import { clampGain, clampTakeGain } from "../kernel/gain.ts";
import { resolveRootTrackId } from "../kernel/timeline.ts";
import { trackOutputs } from "../kernel/trackOutput.ts";
import type { Clip, TimelineState, TrackParamsState } from "../serde/kernelSchema.gen.ts";

export interface PlannedClip {
    /** Equal keys have equal stems. */
    stem: string;
    clipId: string;
    trackId: string;
    startSec: number;
    startFrame: number;
    frames: number;
    /** Item, take and track gain; never 0. Negative inverts the phase. */
    gain: number;
}

export interface StemPlan {
    sampleRate: number;
    durationFrames: number;
    trackIds: string[];
    clips: PlannedClip[];
}

/** Clip fields that change nothing in the stem, or that the block mixer applies. */
const NOT_IN_KEY: ReadonlySet<string> = new Set([
    "id",
    "name",
    "color",
    "group_id",
    "track_id",
    "takes",
    "active_take_id",
    "muted",
    "gain",
    "clip_gain",
    "start_sec",
    "snap_offset_sec",
    "waveform_preview",
    "pitch_range",
    "source_path_relative",
]);
/** A little more of the curves than the clip covers: the renderers look around its edges. */
const CURVE_MARGIN_FRAMES = 200;

/** Texts can be long (a MIDI take); a key is their hash. */
function hashText(text: string): string {
    let [a, b] = [0x811c9dc5, 0x9e3779b9];
    for (let i = 0; i < text.length; i++) {
        const c = text.charCodeAt(i);
        a = Math.imul(a ^ c, 0x01000193);
        b = Math.imul(b ^ c ^ (b >>> 15), 0x85ebca6b);
    }
    return `${text.length}.${a >>> 0}.${b >>> 0}`;
}

const bits = new DataView(new ArrayBuffer(8));
/** Two FNV-1a hashes of the values' bits, enough to tell two versions of a curve apart. */
function hashCurve(values: readonly number[], from: number, to: number): string {
    let [a, b] = [0x811c9dc5, 0x9e3779b9];
    const add = (v: number) => {
        bits.setFloat64(0, v);
        for (const word of [bits.getUint32(0), bits.getUint32(4)]) {
            a = Math.imul(a ^ word, 0x01000193);
            b = Math.imul(b ^ (word >>> 7) ^ (word << 11), 0x85ebca6b);
        }
    };
    const end = Math.min(to, values.length);
    for (let i = Math.min(from, end); i < end; i++) add(values[i]);
    // Past its end a curve holds its last value.
    if (values.length < to) {
        add(values.length);
        add(values.at(-1) ?? NaN);
    }
    return `${a >>> 0}.${b >>> 0}`;
}

const isCurve = (v: unknown): v is number[] => Array.isArray(v) && typeof v[0] === "number";

/** The root's parameters if they can change how the clip sounds. */
function soundingParams(tl: TimelineState, clip: Clip, root: string): TrackParamsState | null {
    const params = tl.params_by_root_track[root];
    if (params === undefined) return null;
    const matter =
        params.pitch_edit_user_modified ||
        params.has_pitch_adjustment_active ||
        // The vocoder may sing a stretched clip, which takes its original pitch.
        (clip.playback_rate !== 1 &&
            tl.tracks.find((t) => t.id === root)?.compose_enabled === true) ||
        Object.values(params.extra_curves).some((c) => c.length > 0) ||
        Object.keys(params.extra_params).length > 0 ||
        params.extra_params_removed.size > 0;
    return matter ? params : null;
}

/** The part of the root's parameters that the clip's stem is made from. */
function paramsKey(tl: TimelineState, params: TrackParamsState, clip: Clip): unknown {
    const perSec = 1000 / Math.max(params.frame_period_ms, 0.1);
    const from = Math.max(Math.floor(clip.start_sec * perSec) - CURVE_MARGIN_FRAMES, 0);
    const to = Math.ceil((clip.start_sec + clip.length_sec) * perSec) + CURVE_MARGIN_FRAMES;
    const { param_block_edits: _edits, param_block_view: _view, ...rest } = params;
    const reduced = JSON.stringify(rest, (key, value: unknown) => {
        if (isCurve(value)) return hashCurve(value, from, to);
        if (value instanceof Set) return [...value].sort();
        // How the original pitch came about, not what it is.
        if (/_key$|^pitch_projection_|_since_ms$|^pitch_assembly_/.test(key)) return undefined;
        return value;
    });
    const scales = tl.tempo_map?.map((p) => p.scale && [p.position_sec, p.scale]);
    return [clip.start_sec, reduced, tl.project_scale_notes, scales];
}

function stemKey(
    tl: TimelineState,
    clip: Clip,
    params: TrackParamsState | null,
    engine: unknown,
): string {
    const fields = (of: object) => Object.entries(of).filter(([key]) => !NOT_IN_KEY.has(key));
    const take = clip.takes.find((t) => t.id === clip.active_take_id);
    const own = JSON.stringify([fields(clip), take && fields(take)], (_key, value: unknown) =>
        // Fingerprints.
        typeof value === "bigint" ? String(value) : value,
    );
    const curves = params && paramsKey(tl, params, clip);
    return hashText(JSON.stringify([own, curves, engine]));
}

/** Whether the clip has anything to play: media, or a MIDI take with its audition on. */
const sounds = (clip: Clip): boolean =>
    clip.source_path !== null || clip.midi_take?.preview.enabled === true;

/** `stretch` is in every key: a change of the project's stretch settings renders again. */
export function planStems(tl: TimelineState, sampleRate: number, stretch: string): StemPlan {
    const outputs = trackOutputs(tl.tracks);
    const tracks = new Map(tl.tracks.map((t) => [t.id, t]));
    const clips: PlannedClip[] = [];
    for (const clip of tl.clips) {
        const output = outputs.get(clip.track_id);
        if (clip.muted || !output?.audible || !sounds(clip)) continue;
        const gain = clampGain(clip.clip_gain) * clampTakeGain(clip.gain) * output.gain;
        const startSec = Math.max(clip.start_sec, 0);
        const frames = Math.round(clip.length_sec * sampleRate);
        if (gain === 0 || !(frames > 0)) continue;
        const root = resolveRootTrackId(tl, clip.track_id) ?? clip.track_id;
        const engine = [root, clip.track_id].map((id) => {
            const track = tracks.get(id);
            return [track?.pitch_analysis_algo, track?.compose_enabled];
        });
        clips.push({
            stem: stemKey(tl, clip, soundingParams(tl, clip, root), [sampleRate, stretch, engine]),
            clipId: clip.id,
            trackId: clip.track_id,
            startSec,
            startFrame: Math.round(startSec * sampleRate),
            frames,
            gain,
        });
    }
    return {
        sampleRate,
        durationFrames: Math.round(Math.max(tl.project_sec, 0) * sampleRate),
        trackIds: tl.tracks.map((t) => t.id),
        clips,
    };
}

/** The timeline to render one clip's stem from: a copy, since the session edits its own. */
export function stemScene(tl: TimelineState, clipId: string): { scene: TimelineState; clip: Clip } {
    const found = tl.clips.find((c) => c.id === clipId)!;
    const clip = structuredClone(found);
    for (const part of [clip, ...clip.takes]) part.gain = 1;
    clip.clip_gain = 1;
    const root = resolveRootTrackId(tl, clip.track_id) ?? clip.track_id;
    const params = soundingParams(tl, clip, root);
    const open = { muted: false, solo: false, volume: 1 };
    const scene: TimelineState = {
        ...tl,
        tracks: tl.tracks.map((t) => ({ ...t, ...open })),
        clips: [clip],
        params_by_root_track: params ? { [root]: structuredClone(params) } : {},
    };
    return { scene, clip };
}
