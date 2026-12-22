/**
 * MIDI file parsing parity with the kernel (stage E4b): `tests/fixtures/ts-port/midi-import.json`
 * holds `parse_midi_bytes` results for the synthetic files of `fixtures/ts-port/midi/inputs.json`
 * (pinned by `tests/ts_port_midi_import.rs`). Every case must give the same result or error.
 */
import { describe, expect, it } from "vitest";

import inputsText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/midi/inputs.json?raw";
import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/midi-import.json?raw";
import { encode } from "../serde/codec.ts";
import { toJsonText } from "../serde/ser.ts";
import { parseMidiBytes } from "./midiImport.ts";

interface Case {
    case: string;
    fallback_bpm: number | null;
    result: unknown;
}
const inputs = JSON.parse(inputsText) as Record<string, string>;
const fixture = JSON.parse(fixtureText) as Case[];

const hex = (s: string) => Uint8Array.from(s.match(/../g) ?? [], (b) => parseInt(b, 16));
/** A typed value as serde_json renders it (f32 as f32), read back as plain JSON. */
const asJson = (type: string, v: unknown): unknown =>
    JSON.parse(toJsonText(encode(type, v), { asValue: true }));

describe("MIDI file parsing", () => {
    it("parses the kernel's MIDI inputs into the same results", () => {
        expect(fixture.length).toBeGreaterThan(0);
        for (const c of fixture) {
            const out = parseMidiBytes(hex(inputs[c.case]), c.fallback_bpm);
            const actual = out.ok
                ? {
                      tracks: out.value.tracks,
                      track_notes: out.value.track_notes.map((notes) =>
                          notes.map((n) => asJson("MidiNoteEvent", n)),
                      ),
                      track_data: out.value.track_data.map((d) => asJson("MidiTakeData", d)),
                      initial_bpm: out.value.initial_bpm,
                      has_tempo: out.value.has_tempo,
                      tempo_events: out.value.tempo_events,
                      time_signature_events: out.value.time_signature_events,
                      key_signature_events: out.value.key_signature_events,
                      ticks_per_beat: out.value.ticks_per_beat,
                      is_smpte: out.value.is_smpte,
                  }
                : { error: out.error };
            expect(actual, `${c.case} (fallback ${c.fallback_bpm})`).toEqual(c.result);
        }
    });
});
