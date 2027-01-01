/**
 * Port of `midi_export/region.rs`: "move the export region to the start" (region bounds and the
 * rebased Tempo Map).
 */

import type {
    TempoPointData,
    TempoScaleData,
    TimelineState,
} from "../../serde/kernelSchema.gen.ts";
import { clamp } from "../numeric.ts";
import type { MidiExportTrackEntry } from "../pitchMidiExport.ts";

/** `TimelineState::effective_time_signature_at`: the signature carried up to `index`. */
export function effectiveTimeSignatureAt(
    points: readonly TempoPointData[],
    index: number,
): [number, number] {
    let carry: [number, number] = [4, 4];
    for (const [i, point] of points.entries()) {
        if (point.numerator !== null && point.denominator !== null)
            carry = [clamp(point.numerator, 1, 32), point.denominator];
        if (i >= index) break;
    }
    return carry;
}

/** `export_region_window`: the union `[start, end]` of all entries, in seconds. */
export function exportRegionWindow(
    tracks: readonly MidiExportTrackEntry[],
): [number, number] | null {
    let start = Infinity;
    let end = -Infinity;
    for (const entry of tracks) {
        if (!Number.isFinite(entry.startSec) || !Number.isFinite(entry.endSec)) continue;
        start = Math.min(start, Math.max(entry.startSec, 0));
        end = Math.max(end, entry.endSec);
    }
    return Number.isFinite(start) && Number.isFinite(end) && end > start ? [start, end] : null;
}

const effective = (scale: TempoScaleData | null): scale is TempoScaleData =>
    scale !== null && (scale.key !== null || (scale.notes !== null && scale.notes.length > 0));

/**
 * `region_tempo_map`: the Tempo Map cut to `[startSec, endSec)` and shifted to 0; point 0 takes
 * what is in effect at the region start. `null` without a map.
 */
export function regionTempoMap(
    tl: TimelineState,
    startSec: number,
    endSec: number,
    fallbackBpm: number,
    fallbackBeatsPerBar: number,
): TempoPointData[] | null {
    const map = tl.tempo_map;
    if (map === null || map.length === 0) return null;
    const beforeStart = (point: TempoPointData) => point.position_sec <= startSec + 1e-9;
    const anchor = map.map(beforeStart).lastIndexOf(true);
    const [numerator, denominator] =
        anchor >= 0
            ? effectiveTimeSignatureAt(map, anchor)
            : [clamp(fallbackBeatsPerBar, 1, 32), 4];
    const rawBpm = anchor >= 0 ? map[anchor].bpm : fallbackBpm;
    const scale = map
        .slice(0, anchor + 1)
        .map((point) => point.scale)
        .filter(effective)
        .at(-1);
    const points: TempoPointData[] = [
        {
            id: "region_tp_0",
            position_sec: 0,
            bpm: clamp(Number.isFinite(rawBpm) ? rawBpm : fallbackBpm, 10, 960),
            numerator,
            denominator,
            scale: scale ?? null,
        },
    ];
    for (const point of map) {
        if (beforeStart(point)) continue;
        if (point.position_sec >= endSec - 1e-9) break;
        points.push({
            ...point,
            id: `region_tp_${points.length}`,
            position_sec: Math.max(point.position_sec - startSec, 0),
        });
    }
    return points;
}
