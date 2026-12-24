/**
 * Metronome parity with the kernel (stage F4): `tests/fixtures/ts-port/metronome.json`, pinned by
 * `hifishifter-kernel/tests/ts_port_metronome.rs`.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/metronome.json?raw";
import { decode } from "../serde/codec.ts";
import type { TempoPointData } from "../serde/kernelSchema.gen.ts";
import type { Wire } from "../serde/wire.ts";
import {
    clickSchedule,
    gridStepBeats,
    mixMetronome,
    tempoSegments,
    type MetronomeSound,
} from "./metronome.ts";

interface Fixture {
    schedules: {
        bpm: number;
        tempoMap: Wire[] | null;
        beatsPerBar: number;
        grid: string;
        swing: number;
        sec: number;
        step: number;
        clicks: [number, boolean][];
    }[];
    sounds: { sound: MetronomeSound; accent: boolean; left: number[] }[];
}
const fixture = JSON.parse(fixtureText) as Fixture;

describe("metronome", () => {
    it("clicks where the kernel clicks", () => {
        for (const c of fixture.schedules) {
            const map =
                c.tempoMap?.map((p) => decode("TempoPointData", p) as TempoPointData) ?? null;
            const step = c.grid === "bar" ? 0 : (gridStepBeats(c.grid) ?? 1);
            expect(step, c.grid).toBe(c.step);
            const segments = tempoSegments(c.bpm, map, c.beatsPerBar, c.sec);
            const clicks = clickSchedule(segments, step, 44_100, c.sec, c.swing);
            expect(clicks.map((k) => [k.frame, k.accent])).toEqual(c.clicks);
        }
    });

    it.each(fixture.sounds)("sounds as the kernel: $sound, accent $accent", (c) => {
        const clicks = [
            { frame: 100, accent: true },
            { frame: 900, accent: false },
        ];
        const voice = { clicks, sound: c.sound, gain: 0.7, accent: c.accent };
        // In blocks: a tail goes on in the next one.
        const left: number[] = [];
        for (let from = 0; from < 4096; from += 1024) {
            const block = new Float32Array(1024);
            mixMetronome([block], voice, from, 0, 44_100);
            left.push(...block);
        }
        c.left.forEach((v, i) => expect(Math.abs(v - left[7 * i])).toBeLessThan(1e-3));

        const late = new Float32Array(1024);
        mixMetronome([late], voice, 0, 101, 44_100);
        expect(late.slice(0, 900).every((v) => v === 0)).toBe(true);
    });
});
