/** `compute_track_output_gains`: what the faders, mutes and solos of a track tree leave. */

import type { Track } from "../serde/kernelSchema.gen.ts";
import { clampGain } from "./gain.ts";
import { trackLineage } from "./exportPlan.ts";

export interface TrackOutput {
    /** The fader of the track times those of its parents. */
    gain: number;
    /** False when muted or outside a solo; a solo track is heard even when muted. */
    audible: boolean;
}

export function trackOutputs(tracks: readonly Track[]): Map<string, TrackOutput> {
    const anySolo = tracks.some((t) => t.solo);
    return new Map(
        tracks.map((track) => {
            const line = trackLineage(tracks, track);
            const audible = anySolo ? line.some((t) => t.solo) : !line.some((t) => t.muted);
            return [track.id, { gain: line.reduce((g, t) => g * clampGain(t.volume), 1), audible }];
        }),
    );
}
