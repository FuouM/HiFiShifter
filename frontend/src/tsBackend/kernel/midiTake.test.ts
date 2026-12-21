/**
 * MIDI content hashes match the kernel (`MidiTakeData::refresh_hash`), and the BLAKE3 port
 * matches the reference test vectors.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/serde-samples.json?raw";
import { decode } from "../serde/codec.ts";
import type { MidiTakeData } from "../serde/kernelSchema.gen.ts";
import { parseJsonWire } from "../serde/wire.ts";
import { blake3Hex } from "./blake3.ts";
import { midiNormalize, midiRefreshHash } from "./midiTake.ts";

const fixture = JSON.parse(fixtureText) as {
    midiHashes: Array<{ input: string; contentHash: string }>;
};

describe("BLAKE3", () => {
    const text = (s: string) => new TextEncoder().encode(s);

    it("hashes the empty input", () => {
        expect(blake3Hex(new Uint8Array())).toBe(
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262",
        );
    });

    it("hashes a short input", () => {
        expect(blake3Hex(text("abc"))).toBe(
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85",
        );
    });

    it("hashes the official test vector inputs across chunk boundaries", () => {
        // Official vectors use bytes i % 251.
        const input = (n: number) => Uint8Array.from({ length: n }, (_, i) => i % 251);
        expect(blake3Hex(input(1024))).toBe(
            "42214739f095a406f3fc83deb889744ac00df831c10daa55189b5d121c855af7",
        );
        expect(blake3Hex(input(1025))).toBe(
            "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444",
        );
        expect(blake3Hex(input(2048))).toBe(
            "e776b6028c7cd22a4d0ba182a8bf62205d2ef576467e838ed6f2529b85fba24a",
        );
        expect(blake3Hex(input(4097))).toBe(
            "9b4052b38f1c5fc8b1f9ff7ac7b27cd242487b3d890d15c96a1c25b8aa0fb995",
        );
    });
});

describe("MIDI content hash parity with the kernel", () => {
    it("covers several takes", () => {
        expect(fixture.midiHashes.length).toBeGreaterThanOrEqual(3);
    });

    fixture.midiHashes.forEach((entry, idx) => {
        it(`hash ${idx}`, () => {
            const data = decode("MidiTakeData", parseJsonWire(entry.input)) as MidiTakeData;
            midiNormalize(data);
            midiRefreshHash(data);
            expect(data.content_hash).toBe(entry.contentHash);
        });
    });
});
