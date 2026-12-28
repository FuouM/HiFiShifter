/** Port of `state/model/defaults.rs` and `TimelineState::default` (state/model/timeline.rs). */

import type { PitchAnalysisAlgo, TimelineState } from "../serde/kernelSchema.gen.ts";
import { defaultProjectScaleNotes } from "./scale.ts";

const TRACK_COLOR_PALETTE = [
    "#74787e", // gray (initial Main track color; start of the rotation)
    "#4a8fd1", // blue
    "#7b6bc4", // purple
    "#43a875", // green
    "#cf6f2e", // orange
    "#f087b5", // pink
    "#b845a5", // magenta
    "#f0d25e", // yellow
    "#d94f4a", // red
];

/** `track_palette_color`: the rotating default track color. */
export function trackPaletteColor(index: number): string {
    return TRACK_COLOR_PALETTE[index % TRACK_COLOR_PALETTE.length];
}

/** `default_frame_period_ms`: the analysis frame grid (`TimelineState::frame_period_ms`). */
export const DEFAULT_FRAME_PERIOD_MS = 5.0;

/** `TimelineState::default`: one "Main" track, 120 BPM, 32 s. */
export function defaultTimelineState(): TimelineState {
    const trackId = "track_main";
    return {
        tracks: [
            {
                id: trackId,
                name: "Main",
                parent_id: null,
                order: 0,
                muted: false,
                solo: false,
                volume: 1.0,
                compose_enabled: false,
                pitch_analysis_algo: "NsfHifiganOnnx",
                color: trackPaletteColor(0),
            },
        ],
        clips: [],
        selected_track_id: trackId,
        selected_clip_id: null,
        bpm: 120.0,
        bar_offset_sec: 0.0,
        pickup_beats: 0.0,
        playhead_sec: 0.0,
        project_sec: 32.0,
        params_by_root_track: {},
        project_scale_notes: defaultProjectScaleNotes(),
        tempo_map: null,
        next_track_order: 1,
        disabled_group_ids: new Set(),
    };
}

/** `PitchAnalysisAlgo::id`: the canonical id shared with the frontend and project files. */
export function pitchAnalysisAlgoId(algo: PitchAnalysisAlgo): string {
    switch (algo) {
        case "WorldDll":
            return "world_dll";
        case "NsfHifiganOnnx":
            return "nsf_hifigan_onnx";
        case "VocalShifterVslib":
            return "vslib";
        case "None":
            return "none";
        case "Unknown":
            return "unknown";
    }
}
