/**
 * MIDI take export and clipboard parity with the kernel (stage E7a):
 * `tests/fixtures/ts-port/midi-export.json` holds `build_midi_take_bytes`, `selection_to_smf`
 * and `parse_smf_to_take` results (pinned by `tests/ts_port_midi_export.rs`). Every case must
 * give the same bytes, take or error.
 */
import { describe, expect, it } from "vitest";

import inputsText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/midi/inputs.json?raw";
import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/midi-export.json?raw";
import { decode, encode } from "../serde/codec.ts";
import type { MidiTakeData } from "../serde/kernelSchema.gen.ts";
import { toJsonText } from "../serde/ser.ts";
import { parseJsonWire } from "../serde/wire.ts";
import { blake3Hex } from "./blake3.ts";
import {
    buildMidiTakeBytes,
    parseSmfToTake,
    selectionToSmf,
    tempoUsPerBeat,
} from "./midiExport.ts";

interface Build {
    case: string;
    input: unknown;
    special: string;
    fallback_bpm: number;
    bytes: { hex: string } | { len: number; blake3: string };
}
interface Selection {
    case: string;
    indices: number[];
    fallback_bpm: number;
    result: unknown;
}
interface Parse {
    case: string;
    fallback_bpm: number;
    result: unknown;
}
const fixture = JSON.parse(fixtureText) as {
    build: Build[];
    selections: Selection[];
    parses: Parse[];
};
const inputs = JSON.parse(inputsText) as Record<string, string>;

const hex = (b: Uint8Array) => Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");
const unhex = (s: string) => Uint8Array.from(s.match(/../g) ?? [], (b) => parseInt(b, 16));
const asJson = (type: string, v: unknown): unknown =>
    JSON.parse(toJsonText(encode(type, v), { asValue: true }));

function applySpecial(data: MidiTakeData, special: string): void {
    switch (special) {
        case "":
            return;
        case "inf_fallback":
            return;
        case "nan_bpm":
            data.source_bpm = NaN;
            return;
        case "inf_bpm":
            data.source_bpm = Infinity;
            return;
        case "nan_tempo_time":
            data.tempo_map[0].time_sec = NaN;
            return;
        case "inf_tempo_bpm":
            data.tempo_map[1].bpm = Infinity;
            return;
        case "inf_expression":
            data.expression[0].time_sec = Infinity;
            return;
        case "nan_note":
            data.notes[0].note = NaN;
            return;
        case "nan_start":
            data.notes[0].start_sec = NaN;
            return;
        case "big_payloads": {
            const fill = (n: number, v: number) => Array.from({ length: n }, () => v);
            const k = 64 * 1024;
            data.expression.push(
                { time_sec: 1.0, kind: { variant: "SysEx", data: fill(k + 1, 1) } },
                { time_sec: 1.5, kind: { variant: "SysEx", data: fill(k, 3) } },
                { time_sec: 2.0, kind: { variant: "Meta", kind: 0x06, data: fill(k, 2) } },
                { time_sec: 3.0, kind: { variant: "Meta", kind: 0x01, data: fill(k + 1, 4) } },
            );
            return;
        }
        default:
            throw new Error(`unknown special ${special}`);
    }
}

function take(c: Build): MidiTakeData {
    const data = decode("MidiTakeData", parseJsonWire(JSON.stringify(c.input))) as MidiTakeData;
    applySpecial(data, c.special);
    return data;
}

const takeResult = (r: { ok: true; value: MidiTakeData } | { ok: false; error: string }) =>
    r.ok
        ? { content_hash: r.value.content_hash, take: asJson("MidiTakeData", r.value) }
        : { error: r.error };

describe("MIDI take export", () => {
    it("encodes the kernel's takes into the same bytes", () => {
        expect(fixture.build.length).toBeGreaterThan(0);
        for (const c of fixture.build) {
            const fallback = c.special === "inf_fallback" ? Infinity : c.fallback_bpm;
            const bytes = buildMidiTakeBytes(take(c), fallback);
            const actual =
                bytes.length > 4096
                    ? { len: bytes.length, blake3: blake3Hex(bytes) }
                    : { hex: hex(bytes) };
            expect(actual, c.case).toEqual(c.bytes);
        }
    });

    it("copies the same selections", () => {
        const byCase = new Map(fixture.build.map((c) => [c.case, c]));
        for (const s of fixture.selections) {
            const data =
                s.case === "zero_bpm"
                    ? take({
                          case: "zero_bpm",
                          input: {
                              notes: [
                                  {
                                      start_sec: 1,
                                      end_sec: 2,
                                      note: 60,
                                      velocity: 100,
                                      channel: 0,
                                      muted: false,
                                      release_velocity: 0,
                                  },
                              ],
                          },
                          special: "",
                          fallback_bpm: 0,
                          bytes: { hex: "" },
                      })
                    : take(byCase.get(s.case)!);
            const out = selectionToSmf(data, s.indices, s.fallback_bpm);
            const actual = out.ok ? { hex: hex(out.value) } : { error: out.error };
            expect(actual, `${s.case} ${JSON.stringify(s.indices)} ${s.fallback_bpm}`).toEqual(
                s.result,
            );
        }
    });

    it("pastes the same takes", () => {
        const built = new Map(
            fixture.build.flatMap((c) =>
                "hex" in c.bytes ? [[c.case, c.bytes.hex] as const] : [],
            ),
        );
        for (const p of fixture.parses) {
            const [kind, name] = p.case.split(":");
            const bytes = unhex(kind === "built" ? built.get(name)! : inputs[name]);
            expect(takeResult(parseSmfToTake(bytes, p.fallback_bpm)), p.case).toEqual(p.result);
        }
    });

    it("clamps tempo to the u24 range", () => {
        expect(tempoUsPerBeat(120)).toBe(500_000);
        expect(tempoUsPerBeat(NaN)).toBe(500_000);
        expect(tempoUsPerBeat(1)).toBe(6_000_000);
        expect(tempoUsPerBeat(1e9)).toBe(62_500);
    });
});
