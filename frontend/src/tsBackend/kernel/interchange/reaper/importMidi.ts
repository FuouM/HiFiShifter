/**
 * Port of `interchange/reaper/import/midi.rs`: REAPER MIDI items (tick conversion, notes,
 * expression events) become MIDI clips.
 */

import type {
    Clip,
    MidiExpressionEvent,
    MidiExpressionKind,
    MidiNoteEvent,
} from "../../../serde/kernelSchema.gen.ts";
import { midiRefreshHash, midiTakeFromLegacyNotes } from "../../midiTake.ts";
import { f32, fmax, fmin, partialCmp, totalCmp } from "../../numeric.ts";
import { newClipId } from "../common.ts";
import type { ReaperItem, ReaperMidiEvent, ReaperMidiSourceData, ReaperTake } from "./model.ts";
import { clampF, clampImportLength, clampImportPosition, convertVolume } from "./importShared.ts";
import { baseClip, itemTrimGain, takeLinearGain, takeVolumeEnvelopeActive } from "./importItems.ts";

export function midiTicksToSeconds(ticks: number, ticksPerQn: number, bpm: number): number {
    if (ticksPerQn === 0 || bpm <= 0.0) return 0.0;
    return (ticks / ticksPerQn) * (60.0 / bpm);
}

export function resolveMidiBpm(src: ReaperMidiSourceData, projectBpm: number): number {
    if (src.igntempo !== null && src.igntempo.ignore_project) return fmax(src.igntempo.tempo, 1.0);
    return fmax(projectBpm, 1.0);
}

/** Note on/off pairs to notes (a repeated note-on closes the open one); sorted by start. */
export function reaperMidiEventsToNotes(
    events: readonly ReaperMidiEvent[],
    ticksPerQn: number,
    bpm: number,
): MidiNoteEvent[] {
    const notes: MidiNoteEvent[] = [];
    const active = new Map<number, [number, number]>();
    let cumulative = 0;
    const close = (key: number, note: number, channel: number) => {
        const open = active.get(key);
        if (open === undefined) return;
        active.delete(key);
        notes.push({
            start_sec: midiTicksToSeconds(open[0], ticksPerQn, bpm),
            end_sec: midiTicksToSeconds(cumulative, ticksPerQn, bpm),
            note,
            velocity: open[1],
            channel,
            muted: false,
            release_velocity: 0,
        });
    };
    for (const event of events) {
        cumulative += event.tick_offset;
        const channel = event.status & 0x0f;
        const msgType = event.status & 0xf0;
        if (msgType === 0x90) {
            const key = (channel << 7) | event.data1;
            close(key, event.data1, channel);
            if (event.data2 !== 0) active.set(key, [cumulative, event.data2]);
        } else if (msgType === 0x80) {
            close((channel << 7) | event.data1, event.data1, channel);
        }
    }
    for (const [key, [startTick, velocity]] of active)
        notes.push({
            start_sec: midiTicksToSeconds(startTick, ticksPerQn, bpm),
            end_sec: midiTicksToSeconds(cumulative, ticksPerQn, bpm),
            note: key & 0x7f,
            velocity,
            channel: key >> 7,
            muted: false,
            release_velocity: 0,
        });
    return notes.sort((a, b) => partialCmp(a.start_sec, b.start_sec));
}

/** CC, pitch bend, program change and aftertouch events, in source-domain seconds. */
export function reaperMidiEventsToExpression(
    events: readonly ReaperMidiEvent[],
    ticksPerQn: number,
    bpm: number,
): MidiExpressionEvent[] {
    const out: MidiExpressionEvent[] = [];
    let cumulative = 0;
    for (const event of events) {
        cumulative += event.tick_offset;
        const channel = event.status & 0x0f;
        let kind: MidiExpressionKind | null = null;
        switch (event.status & 0xf0) {
            case 0xb0:
                kind = {
                    variant: "ControlChange",
                    channel,
                    controller: event.data1,
                    value: event.data2,
                };
                break;
            case 0xe0:
                kind = {
                    variant: "PitchBend",
                    channel,
                    value: ((event.data2 << 7) | event.data1) - 8192,
                };
                break;
            case 0xc0:
                kind = { variant: "ProgramChange", channel, program: event.data1 };
                break;
            case 0xd0:
                kind = { variant: "ChannelAftertouch", channel, value: event.data1 };
                break;
            case 0xa0:
                kind = { variant: "PolyAftertouch", channel, key: event.data1, value: event.data2 };
                break;
        }
        if (kind !== null)
            out.push({ time_sec: midiTicksToSeconds(cumulative, ticksPerQn, bpm), kind });
    }
    return out;
}

/** One MIDI item to a MIDI clip; returns the new clip id, or null for an empty item. */
export function processMidiItem(
    item: ReaperItem,
    take: ReaperTake,
    trackId: string,
    timeOffset: number,
    src: ReaperMidiSourceData,
    projectBpm: number,
    clips: Clip[],
): string | null {
    const bpm = resolveMidiBpm(src, projectBpm);
    let notes = reaperMidiEventsToNotes(src.events, src.ticks_per_qn, bpm);
    let expression = reaperMidiEventsToExpression(src.events, src.ticks_per_qn, bpm);
    if (notes.length === 0) return null;

    const soffs = fmax(take.s_offs, 0.0);
    const rawPlayRate = take.play_rate[0] ?? 1.0;
    const reversedPlayback = rawPlayRate < 0.0;
    const playRate = fmax(Math.abs(rawPlayRate), 0.01);
    for (const note of notes) {
        note.start_sec -= soffs;
        note.end_sec -= soffs;
    }
    for (const event of expression) event.time_sec -= soffs;

    const itemLength = clampImportLength(item.length);
    notes = notes.filter((n) => n.end_sec > 0.0 && n.start_sec < itemLength * playRate);

    if (reversedPlayback) {
        const span = itemLength * playRate;
        for (const note of notes) {
            const s = clampF(note.start_sec, 0.0, span);
            const e = clampF(note.end_sec, 0.0, span);
            note.start_sec = span - e;
            note.end_sec = span - s;
        }
        notes = notes.filter((n) => n.end_sec > n.start_sec + 1e-6);
        notes.sort((a, b) => partialCmp(a.start_sec, b.start_sec));
        for (const event of expression) event.time_sec = clampF(span - event.time_sec, 0.0, span);
        expression = expression.filter((e) => e.time_sec >= 0.0 && e.time_sec <= span);
    }
    if (notes.length === 0) return null;

    const firstStart = notes.reduce((m, n) => fmin(m, n.start_sec), Infinity);
    for (const note of notes) {
        note.start_sec -= firstStart;
        note.end_sec -= firstStart;
    }
    expression = expression.filter((e) => e.time_sec >= firstStart - 1e-9);
    for (const event of expression) event.time_sec = fmax(event.time_sec - firstStart, 0.0);
    expression.sort((a, b) => totalCmp(a.time_sec, b.time_sec));

    const minNote = notes.reduce((m, n) => fmin(m, n.note), 127.0);
    const maxNote = notes.reduce((m, n) => fmax(m, n.note), 0.0);

    const takeGain = takeLinearGain(item, take, takeVolumeEnvelopeActive(take));
    const clipStart = clampImportPosition(item.position) + timeOffset;
    const clipId = newClipId();
    const name = take.name === "" ? `MIDI ${clipId.replace(/^clip_/, "")}` : take.name;

    const data = midiTakeFromLegacyNotes(
        notes.map((n) => ({ ...n })),
        false,
        "MIDI",
    );
    data.expression = expression;
    data.ticks_per_beat = Math.min(src.ticks_per_qn, 0xffff);
    data.source_bpm = bpm;
    data.length_sec = itemLength * playRate;
    midiRefreshHash(data);

    const clip = baseClip(clipId, trackId, name, clipStart, fmax(itemLength, 0.1));
    clip.color = "cyan";
    clip.pitch_range = { min: f32(minNote), max: f32(maxNote) };
    clip.gain = convertVolume(takeGain);
    clip.clip_gain = convertVolume(itemTrimGain(item));
    clip.muted = (item.mute[0] ?? 0) !== 0;
    clip.source_start_sec = 0.0;
    clip.source_end_sec = itemLength * playRate;
    clip.playback_rate = f32(playRate);
    clip.loop_enabled = false;
    clip.snap_offset_sec = fmin(fmax(item.snap_offs, 0.0), fmax(itemLength, 0.0));
    clip.midi_take = data;
    clip.midi_note_data = notes;
    clips.push(clip);
    return clipId;
}
