/**
 * Tempo Map seconds ↔ beats parity with the Rust kernel.
 *
 * `backend/hifishifter-kernel/tests/fixtures/tempo-map-parity.json` holds tempo maps, sample
 * times and the quarter notes the kernel's `TempoTickConverter` computes for them (pinned by
 * the kernel test `tempo_map_parity`). This test runs the same samples through the frontend's
 * `secToBeat` / `beatToSec`: if either side's integration changes, one of the two tests fails.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/tempo-map-parity.json?raw";
import { beatToSec, secToBeat, type TempoMap } from "../tempoMap.ts";

interface ParityFixture {
    ticksPerBeat: number;
    cases: Array<{
        name: string;
        fallbackBpm: number;
        points: Array<{ positionSec: number; bpm: number }>;
        samples: Array<{ sec: number; qn: number; ticks: number }>;
    }>;
}

const fixture = JSON.parse(fixtureText) as ParityFixture;

function mapOf(points: ParityFixture["cases"][number]["points"]): TempoMap {
    return {
        points: points.map((point, index) => ({
            id: `p${index}`,
            positionSec: point.positionSec,
            bpm: point.bpm,
            timeSignature: index === 0 ? { numerator: 4, denominator: 4 } : null,
            scale: null,
        })),
    };
}

describe("tempo map parity with the kernel", () => {
    it("reads a non-trivial fixture", () => {
        const samples = fixture.cases.flatMap((entry) => entry.samples);
        expect(fixture.cases.length).toBeGreaterThanOrEqual(5);
        expect(samples.length).toBeGreaterThanOrEqual(30);
        expect(samples.every((sample) => typeof sample.qn === "number")).toBe(true);
    });

    for (const entry of fixture.cases) {
        it(`secToBeat matches the kernel: ${entry.name}`, () => {
            const map = mapOf(entry.points);
            for (const sample of entry.samples) {
                expect(secToBeat(map, sample.sec, entry.fallbackBpm)).toBeCloseTo(sample.qn, 9);
            }
        });

        it(`beatToSec inverts the kernel's beats: ${entry.name}`, () => {
            const map = mapOf(entry.points);
            for (const sample of entry.samples) {
                expect(beatToSec(map, sample.qn, entry.fallbackBpm)).toBeCloseTo(
                    Math.max(0, sample.sec),
                    9,
                );
            }
        });

        it(`kernel ticks are the rounded beats: ${entry.name}`, () => {
            for (const sample of entry.samples) {
                expect(
                    Math.abs(sample.qn * fixture.ticksPerBeat - sample.ticks),
                ).toBeLessThanOrEqual(0.5);
            }
        });
    }
});
