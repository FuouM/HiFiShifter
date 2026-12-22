/**
 * Port of `editor/edit_ops.rs`: the edit operations the standalone app and the plugin share,
 * and `MidiPreviewPatch::apply` (`midi_take.rs`). Each function is the pure state change; the
 * session adds checkpoint, publish and events.
 */

import type {
    MidiPreviewSettings,
    MidiPreviewTimbre,
    MidiTakeData,
    PitchAnalysisAlgo,
    PitchSourceOptions,
    Track,
} from "../serde/kernelSchema.gen.ts";
import { midiRefreshHash } from "./midiTake.ts";
import { clamp, f32 } from "./numeric.ts";

// ── track mix state ──────────────────────────────────────────────────────────────────────

/** `TrackMixPatch`: the mixer fields of a track both sides edit; `null` = unchanged. */
export interface TrackMixPatch {
    muted?: boolean | null;
    solo?: boolean | null;
    /** Stored as given: range policy is the caller's (the app clamps). */
    volume?: number | null;
    compose_enabled?: boolean | null;
    pitch_analysis_algo?: PitchAnalysisAlgo | null;
}

/** `TrackMixPatch::apply`. */
export function applyTrackMixPatch(patch: TrackMixPatch, track: Track): void {
    if (patch.muted != null) track.muted = patch.muted;
    if (patch.solo != null) track.solo = patch.solo;
    if (patch.volume != null) track.volume = f32(patch.volume);
    if (patch.compose_enabled != null) track.compose_enabled = patch.compose_enabled;
    if (patch.pitch_analysis_algo != null) track.pitch_analysis_algo = patch.pitch_analysis_algo;
}

/** `TrackMixPatch::from_track`: the patch that makes a track's mix state equal `source`'s. */
export function trackMixPatchFrom(source: Track): TrackMixPatch {
    return {
        muted: source.muted,
        solo: source.solo,
        volume: source.volume,
        compose_enabled: source.compose_enabled,
        pitch_analysis_algo: source.pitch_analysis_algo,
    };
}

/** `PitchAnalysisAlgo::from_id`. */
export function pitchAnalysisAlgoFromId(id: string): PitchAnalysisAlgo {
    switch (id) {
        case "world_dll":
        case "world":
            return "WorldDll";
        case "nsf_hifigan_onnx":
        case "nsf_hifigan":
        case "onnx":
            return "NsfHifiganOnnx";
        case "vslib":
        case "vocalshifter_vslib":
            return "VocalShifterVslib";
        case "none":
            return "None";
        default:
            return "Unknown";
    }
}

// ── MIDI pitch source ────────────────────────────────────────────────────────────────────

/** `PitchSourceUpdate` (wire names of the Rust struct, camelCase). */
export interface PitchSourceUpdate {
    enabled?: boolean | null;
    options?: PitchSourceOptions | null;
    keepIndices?: number[] | null;
    expectedContentHash?: string | null;
}

/** `check_pitch_source_update`: the content-hash CAS, then the note indices. */
export function checkPitchSourceUpdate(
    data: MidiTakeData,
    update: PitchSourceUpdate,
): string | null {
    const expected = update.expectedContentHash;
    if (expected != null && expected.length > 0 && data.content_hash !== expected)
        return "midi_pitch_source_stale";
    if (update.keepIndices != null && update.keepIndices.some((i) => i >= data.notes.length))
        return "midi_pitch_source_invalid_index";
    return null;
}

/**
 * `apply_pitch_source_update`: checks first (nothing written on an error), then mutes,
 * switch, rules and the content hash. Returns the error code or null.
 */
export function applyPitchSourceUpdate(
    data: MidiTakeData,
    update: PitchSourceUpdate,
): string | null {
    const error = checkPitchSourceUpdate(data, update);
    if (error !== null) return error;
    if (update.keepIndices != null) {
        const wanted = new Set(update.keepIndices);
        data.notes.forEach((note, index) => {
            note.muted = !wanted.has(index);
        });
    }
    if (update.enabled != null) data.pitch_source.enabled = update.enabled;
    if (update.options != null) data.pitch_source.options = structuredClone(update.options);
    midiRefreshHash(data);
    return null;
}

// ── MIDI preview ─────────────────────────────────────────────────────────────────────────

/** `MidiPreviewPatch`. */
export interface MidiPreviewPatch {
    enabled: boolean | null;
    gain_db: number | null;
    timbre: MidiPreviewTimbre | null;
    polyphony: number | null;
    channels: number | null;
}

/**
 * `preview_patch_from_wire`: unknown timbre names and non-finite gains are ignored; polyphony
 * is clamped to 1..=64.
 */
export function previewPatchFromWire(
    enabled: boolean,
    gainDb: number | null,
    timbre: string | null,
    polyphony: number | null,
    channels: number | null,
): MidiPreviewPatch {
    const timbres: Record<string, MidiPreviewTimbre> = {
        triangle: "Triangle",
        saw: "Saw",
        soft_sine: "SoftSine",
    };
    const gain = gainDb === null ? null : f32(gainDb);
    return {
        enabled,
        gain_db: gain !== null && Number.isFinite(gain) ? gain : null,
        timbre: timbre !== null && Object.hasOwn(timbres, timbre) ? timbres[timbre] : null,
        polyphony: polyphony === null ? null : clamp(polyphony, 1, 64),
        channels,
    };
}

/** `MidiPreviewPatch::apply`. */
export function applyPreviewPatch(patch: MidiPreviewPatch, settings: MidiPreviewSettings): void {
    if (patch.enabled !== null) settings.enabled = patch.enabled;
    if (patch.gain_db !== null && Number.isFinite(patch.gain_db))
        settings.gain_db = clamp(patch.gain_db, -60, 12);
    if (patch.timbre !== null) settings.timbre = patch.timbre;
    if (patch.polyphony !== null) settings.polyphony = clamp(patch.polyphony, 1, 64);
    if (patch.channels !== null) settings.channels = patch.channels;
}

// ── intended differences ─────────────────────────────────────────────────────────────────

/**
 * `INTENDED_DIFFERENCES`: where the app and the plugin deliberately differ around these
 * operations. The TS backend is the app, so it takes the `app` column of every row.
 */
export const INTENDED_DIFFERENCES = [
    {
        command: "set_track_state",
        app: "clamps volume with gain::clamp_gain; also accepts color and name",
    },
    { command: "set_track_state", app: "an unknown track id is a silent no-op" },
    { command: "set_midi_pitch_source", app: "edits the take in the session timeline" },
    { command: "set_midi_preview", app: "resyncs the clip's flat projection from its takes" },
] as const;
