/**
 * The MIDI-as-clip helpers against the kernel (stage E7d): `tests/fixtures/ts-port/
 * midi-clip-import.json` holds tempo maps built from hand-made parse results and note groups
 * (pinned by `tests/ts_port_midi_clip_import.rs`). The TS port must give the same.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/midi-clip-import.json?raw";
import { toIpcValue } from "../serde/ipcValue.ts";
import type { MidiNoteEvent } from "../serde/kernelSchema.gen.ts";
import {
    buildTempoMapPointsFromMidi,
    splitNotesIntoNonOverlappingGroups,
} from "./midiClipImport.ts";
import type { MidiParseResult } from "./midiImport.ts";

interface TempoCase {
    input: {
        case: string;
        tpb?: number;
        smpte?: boolean;
        tempo?: [number, number][];
        ts?: [number, number, number][];
        key?: [number, number][];
        flags: [boolean, boolean, boolean];
        fallback: [number, number, number];
    };
    points: unknown;
}
const fixture = JSON.parse(fixtureText) as {
    tempo: TempoCase[];
    groups: { case: string; notes: MidiNoteEvent[]; groups: MidiNoteEvent[][] }[];
};

function parseResult(input: TempoCase["input"]): MidiParseResult {
    return {
        tracks: [],
        track_notes: [],
        track_data: [],
        initial_bpm: 120,
        has_tempo: true,
        tempo_events: input.tempo ?? [],
        time_signature_events: input.ts ?? [],
        key_signature_events: (input.key ?? []).map(([tick, sf]) => [tick, sf, false]),
        ticks_per_beat: input.tpb ?? 480,
        is_smpte: input.smpte ?? false,
    };
}

describe("MIDI clip import helpers", () => {
    it.each(fixture.tempo.map((c) => [c.input.case, c] as const))(
        "builds the tempo map of %s as the kernel does",
        (_, c) => {
            const [tempo, meter, key] = c.input.flags;
            const [bpm, beats, den] = c.input.fallback;
            const points = buildTempoMapPointsFromMidi(
                parseResult(c.input),
                tempo,
                meter,
                key,
                bpm,
                beats,
                den,
            );
            const wire =
                points === null ? null : points.map((p) => toIpcValue("TempoPointData", p));
            expect(wire).toEqual(c.points);
        },
    );

    it.each(fixture.groups.map((c) => [c.case, c] as const))(
        "splits %s into the kernel's groups",
        (_, c) => {
            expect(splitNotesIntoNonOverlappingGroups(c.notes)).toEqual(c.groups);
        },
    );
});
