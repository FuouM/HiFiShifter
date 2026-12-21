/**
 * Port of `tempo_integration.rs`: seconds to ticks and quarter notes over a piecewise-constant
 * tempo map. Construction integrates the segments once; each query binary-searches.
 */

import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import { clamp, fmax, totalCmp } from "./numeric.ts";

export const BPM_MIN = 10.0;
export const BPM_MAX = 960.0;
/** Ticks per quarter note of the project MIDI export and the REAPER QN conversion. */
export const PROJECT_TICKS_PER_BEAT = 480;

export class TempoTickConverter {
    /** (sec, bpm), ascending, the first at 0. */
    private readonly points: [number, number][];
    private readonly cumulativeTicks: number[];
    private readonly ticksPerBeat: number;

    /** `from_points`: clamped and sorted; `fallbackBpm` covers the span before the first. */
    constructor(points: Iterable<[number, number]>, fallbackBpm: number, ticksPerBeat: number) {
        const pts: [number, number][] = [];
        for (const [sec, bpm] of points) pts.push([fmax(sec, 0), clamp(bpm, BPM_MIN, BPM_MAX)]);
        // Rust's sort_by is stable, as Array.prototype.sort.
        pts.sort((a, b) => totalCmp(a[0], b[0]));
        if (pts.length === 0 || pts[0][0] > 1e-9)
            pts.unshift([0, clamp(fallbackBpm, BPM_MIN, BPM_MAX)]);
        this.ticksPerBeat = ticksPerBeat;
        this.cumulativeTicks = [0];
        let cumulative = 0;
        for (let i = 1; i < pts.length; i++) {
            cumulative +=
                fmax(pts[i][0] - pts[i - 1][0], 0) * (pts[i - 1][1] / 60.0) * ticksPerBeat;
            this.cumulativeTicks.push(cumulative);
        }
        this.points = pts;
    }

    /** `TempoTickConverter::new`: the timeline's tempo map at `PROJECT_TICKS_PER_BEAT`. */
    static forTimeline(tl: TimelineState, fallbackBpm: number): TempoTickConverter {
        const points: [number, number][] = (tl.tempo_map ?? []).map((p) => [p.position_sec, p.bpm]);
        return new TempoTickConverter(points, fallbackBpm, PROJECT_TICKS_PER_BEAT);
    }

    /** (ticks at the segment start, its start sec, its BPM) for `sec`. */
    private segment(sec: number): [number, number, number] {
        let lo = 0;
        let hi = this.points.length;
        while (lo < hi) {
            const mid = (lo + hi) >>> 1;
            if (this.points[mid][0] < sec) lo = mid + 1;
            else hi = mid;
        }
        if (lo === 0) return [0, 0, this.points[0][1]];
        const [pointSec, bpm] = this.points[lo - 1];
        return [this.cumulativeTicks[lo - 1], pointSec, bpm];
    }

    /** `sec_to_ticks`, rounded to the nearest tick (half away from zero). */
    secToTicks(sec: number): number {
        const s = fmax(sec, 0);
        const [base, last, bpm] = this.segment(s);
        const v = base + fmax(s - last, 0) * (bpm / 60.0) * this.ticksPerBeat;
        // `.round() as u64`: half away from zero, saturating (NaN -> 0).
        return Number.isNaN(v) ? 0 : fmax(Math.sign(v) * Math.round(Math.abs(v)), 0);
    }

    /** `sec_to_qn`: unrounded quarter notes. */
    secToQn(sec: number): number {
        const s = fmax(sec, 0);
        const [base, last, bpm] = this.segment(s);
        return base / this.ticksPerBeat + fmax(s - last, 0) * (bpm / 60.0);
    }
}
