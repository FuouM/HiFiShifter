/**
 * Standard MIDI file reading as the kernel's `midly` 0.5 does it with its default features
 * (not `strict`): an `RMID` RIFF wrapper, unknown chunks skipped, a short chunk or varlen slice
 * cut at the end of the data, a malformed event ending its track, extra top bits dropped from
 * 7-bit values read through `read` (but not from MIDI message data, which is checked).
 *
 * Errors carry `midly`'s `Display` text: `invalid midi: <outermost context>`.
 */

export type MetaMessage =
    | { type: "TrackNumber" }
    | {
          type: "Text" | "Copyright" | "TrackName" | "InstrumentName" | "Lyric" | "Marker";
          data: Uint8Array;
      }
    | { type: "CuePoint" | "ProgramName" | "DeviceName" | "SequencerSpecific"; data: Uint8Array }
    | { type: "MidiChannel" | "MidiPort"; value: number }
    | { type: "EndOfTrack" }
    | { type: "Tempo"; microsPerBeat: number }
    | { type: "SmpteOffset" }
    | { type: "TimeSignature"; numerator: number; denominatorPow2: number }
    | { type: "KeySignature"; sharpsFlats: number; minor: boolean }
    | { type: "Unknown"; kind: number; data: Uint8Array };

export type MidiMessage =
    | { type: "NoteOff" | "NoteOn" | "Aftertouch"; key: number; vel: number }
    | { type: "Controller"; controller: number; value: number }
    | { type: "ProgramChange"; program: number }
    | { type: "ChannelAftertouch"; vel: number }
    /** The raw 14-bit value, 8192 at the centre. */
    | { type: "PitchBend"; bend: number };

export type TrackEventKind =
    | { type: "Midi"; channel: number; message: MidiMessage }
    | { type: "SysEx"; data: Uint8Array }
    | { type: "Escape"; data: Uint8Array }
    | { type: "Meta"; meta: MetaMessage };

export interface TrackEvent {
    delta: number;
    kind: TrackEventKind;
}

export type Timing =
    | { type: "Metrical"; ticksPerBeat: number }
    | { type: "Timecode"; fps: number; subframe: number };

export interface Smf {
    format: number;
    timing: Timing;
    tracks: TrackEvent[][];
}

class MidiError extends Error {}

const invalid = (msg: string): never => {
    throw new MidiError(`invalid midi: ${msg}`);
};

/** A byte cursor with `split_checked` semantics. */
class Cursor {
    bytes: Uint8Array;
    pos: number;
    constructor(bytes: Uint8Array, pos = 0) {
        this.bytes = bytes;
        this.pos = pos;
    }
    get remaining(): number {
        return this.bytes.length - this.pos;
    }
    split(n: number): Uint8Array | null {
        if (n > this.remaining) return null;
        const out = this.bytes.subarray(this.pos, this.pos + n);
        this.pos += n;
        return out;
    }
    /** The rest of the data (non-strict behaviour of a short slice). */
    rest(): Uint8Array {
        const out = this.bytes.subarray(this.pos);
        this.pos = this.bytes.length;
        return out;
    }
    readBe(n: number, msg = "failed to read the expected integer"): number {
        const b = this.split(n) ?? invalid(msg);
        let acc = 0;
        for (const byte of b) acc = acc * 256 + byte;
        return acc;
    }
    /** `u28::read_u7`: a varlen of at most 4 bytes; EOF keeps what was read (never fails). */
    varlen(): number {
        let int = 0;
        for (let i = 0; i < 4; i++) {
            const b = this.split(1);
            if (b === null) break; // non-strict: keep what was read
            int = int * 128 + (b[0] & 0x7f);
            if ((b[0] & 0x80) === 0) return int;
        }
        return int;
    }
    varlenSlice(): Uint8Array {
        const len = this.varlen();
        return this.split(len) ?? this.rest();
    }
}

/** `riff::unwrap`: the `data` chunk of an `RMID` file. */
function unwrapRiff(raw: Uint8Array): Uint8Array {
    const chunks = function* (c: Cursor) {
        while (c.remaining >= 8) {
            const id = String.fromCharCode(...c.split(4)!);
            const b = c.split(4)!;
            const len = (b[0] | (b[1] << 8) | (b[2] << 16) | (b[3] << 24)) >>> 0;
            const data = c.split(len) ?? c.rest();
            if (len % 2 === 1) c.split(1);
            yield [id, data] as const;
        }
    };
    const main = chunks(new Cursor(raw)).next();
    if (main.done) return invalid("no main riff chunk");
    const [id, riff] = main.value;
    if (id !== "RIFF") invalid("invalid main riff chunk");
    const body = new Cursor(riff);
    const form = body.split(4) ?? invalid("failed to read riff formtype");
    if (String.fromCharCode(...form) !== "RMID") invalid("not an rmid riff file");
    for (const [cid, chunk] of chunks(new Cursor(body.rest()))) if (cid === "data") return chunk;
    return invalid("no rmid data chunk");
}

type Chunk =
    { type: "Header"; format: number; timing: Timing } | { type: "Track"; data: Uint8Array };

function readHeader(data: Uint8Array): Chunk {
    const c = new Cursor(data);
    const format = c.readBe(2);
    if (format > 2) invalid("invalid smf format");
    c.readBe(2); // track count hint (only `strict` checks it)
    const raw = c.readBe(2, "unexpected eof when reading midi timing");
    if ((raw & 0x8000) !== 0) {
        const fps = (256 - (raw >> 8)) & 0xff;
        if (fps !== 24 && fps !== 25 && fps !== 29 && fps !== 30) invalid("invalid smpte fps");
        return { type: "Header", format, timing: { type: "Timecode", fps, subframe: raw & 0xff } };
    }
    return { type: "Header", format, timing: { type: "Metrical", ticksPerBeat: raw & 0x7fff } };
}

/** `Chunk::read`: the next `MThd` or `MTrk` chunk, unknown chunks skipped; `null` at the end. */
function readChunk(c: Cursor): Chunk | null {
    for (;;) {
        if (c.remaining === 0) return null;
        const id = c.split(4) ?? invalid("failed to read chunkid");
        const len = c.readBe(4, "failed to read chunklen");
        const data = c.split(len) ?? c.rest();
        const name = String.fromCharCode(...id);
        if (name === "MThd") return readHeader(data);
        if (name === "MTrk") return { type: "Track", data };
    }
}

const LENGTH_BY_STATUS = [0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 2, 2, 1, 1, 2, 0];

function readMidiMessage(status: number, c: Cursor): MidiMessage {
    const len = LENGTH_BY_STATUS[status >> 4];
    const data = c.split(len) ?? invalid("truncated midi message");
    for (const b of data) if (b > 0x7f) invalid("invalid integer with top bits set");
    const d0 = len >= 1 ? data[0] : 0;
    const d1 = len >= 2 ? data[1] : 0;
    switch (status >> 4) {
        case 0x8:
            return { type: "NoteOff", key: d0, vel: d1 };
        case 0x9:
            return { type: "NoteOn", key: d0, vel: d1 };
        case 0xa:
            return { type: "Aftertouch", key: d0, vel: d1 };
        case 0xb:
            return { type: "Controller", controller: d0, value: d1 };
        case 0xc:
            return { type: "ProgramChange", program: d0 };
        case 0xd:
            return { type: "ChannelAftertouch", vel: d0 };
        default:
            return { type: "PitchBend", bend: (d1 << 7) | d0 };
    }
}

function readMeta(c: Cursor): MetaMessage {
    const type = c.readBe(1, "failed to read meta message type");
    const data = c.varlenSlice();
    const d = new Cursor(data);
    switch (type) {
        case 0x00:
            return { type: "TrackNumber" };
        case 0x01:
            return { type: "Text", data };
        case 0x02:
            return { type: "Copyright", data };
        case 0x03:
            return { type: "TrackName", data };
        case 0x04:
            return { type: "InstrumentName", data };
        case 0x05:
            return { type: "Lyric", data };
        case 0x06:
            return { type: "Marker", data };
        case 0x07:
            return { type: "CuePoint", data };
        case 0x08:
            return { type: "ProgramName", data };
        case 0x09:
            return { type: "DeviceName", data };
        case 0x20:
            if (data.length >= 1) return { type: "MidiChannel", value: data[0] & 0x0f };
            break;
        case 0x21:
            if (data.length >= 1) return { type: "MidiPort", value: data[0] & 0x7f };
            break;
        case 0x2f:
            return { type: "EndOfTrack" };
        case 0x51:
            if (data.length >= 3) return { type: "Tempo", microsPerBeat: d.readBe(3) };
            break;
        case 0x54:
            if (data.length >= 5) {
                const [hourFps, minute, second, frame, subframe] = data;
                const fps = [24, 25, 29, 30][(hourFps >> 5) & 3];
                const ok =
                    (hourFps & 0x1f) < 24 &&
                    minute < 60 &&
                    second < 60 &&
                    frame < fps &&
                    subframe < 100;
                if (!ok) invalid("invalid smpte time");
                return { type: "SmpteOffset" };
            }
            break;
        case 0x58:
            if (data.length >= 4)
                return { type: "TimeSignature", numerator: data[0], denominatorPow2: data[1] };
            break;
        case 0x59: {
            const sf = d.readBe(1);
            const mi = d.readBe(1);
            return { type: "KeySignature", sharpsFlats: sf > 127 ? sf - 256 : sf, minor: mi !== 0 };
        }
        case 0x7f:
            return { type: "SequencerSpecific", data };
    }
    return { type: "Unknown", kind: type, data };
}

function readEvent(c: Cursor, running: { status: number | null }): TrackEvent {
    const delta = c.varlen();
    if (c.remaining === 0) invalid("failed to read status");
    let status = c.bytes[c.pos];
    if (status < 0x80) {
        if (running.status === null) invalid("event missing status with no running status active");
        status = running.status!;
    } else c.pos += 1;
    if (status <= 0xef) {
        running.status = status;
        return {
            delta,
            kind: { type: "Midi", channel: status & 0x0f, message: readMidiMessage(status, c) },
        };
    }
    running.status = null;
    if (status === 0xff) return { delta, kind: { type: "Meta", meta: readMeta(c) } };
    if (status === 0xf0) return { delta, kind: { type: "SysEx", data: c.varlenSlice() } };
    if (status === 0xf7) return { delta, kind: { type: "Escape", data: c.varlenSlice() } };
    return invalid("standard midi files cannot contain system events");
}

/** The events of one track; a malformed event ends it (non-strict `into_vec`). */
function readTrack(data: Uint8Array): TrackEvent[] {
    const c = new Cursor(data);
    const running = { status: null as number | null };
    const events: TrackEvent[] = [];
    while (c.remaining > 0) {
        try {
            events.push(readEvent(c, running));
        } catch (e) {
            if (!(e instanceof MidiError)) throw e;
            break;
        }
    }
    return events;
}

/** `Smf::parse`. Throws the `midly` message on a header-level error. */
export function parseSmf(input: Uint8Array): Smf {
    const head = String.fromCharCode(...input.subarray(0, 4));
    const raw =
        input.length >= 4 && head === "RIFF"
            ? unwrapRiff(input)
            : input.length >= 4 && head === "MThd"
              ? input
              : invalid("not a midi file");
    const c = new Cursor(raw);
    let first: Chunk | null;
    try {
        first = readChunk(c);
    } catch (e) {
        if (!(e instanceof MidiError)) throw e;
        return invalid("invalid midi header");
    }
    if (first === null) return invalid("no midi header chunk");
    if (first.type !== "Header") return invalid("expected header, found track");
    const tracks: TrackEvent[][] = [];
    for (;;) {
        let chunk: Chunk | null;
        try {
            chunk = readChunk(c);
        } catch (e) {
            if (!(e instanceof MidiError)) throw e;
            break; // a malformed chunk ends the file
        }
        if (chunk === null) break;
        if (chunk.type === "Track") tracks.push(readTrack(chunk.data));
    }
    return { format: first.format, timing: first.timing, tracks };
}

export function isMidiError(e: unknown): e is Error {
    return e instanceof MidiError;
}
