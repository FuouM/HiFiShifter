/**
 * Port of `interchange/vocalshifter/format.rs`: the VocalShifter binary layout (`.vshp` /
 * `.vsp`, little endian, 8-byte block tags), the parsed intermediate structures and the block
 * parser. Text is in the system ANSI code page: Shift-JIS off Windows; on Windows the kernel
 * asks `GetACP`, so the caller passes the label it wants.
 */

export const TAG_PRJP = [0x50, 0x52, 0x4a, 0x50, 0x00, 0x01, 0x00, 0x00];
export const TAG_TRKP = [0x54, 0x52, 0x4b, 0x50, 0x00, 0x01, 0x00, 0x00];
export const TAG_ITMP = [0x49, 0x54, 0x4d, 0x50, 0x00, 0x02, 0x00, 0x00];
export const TAG_ITMP_EXT = [0x49, 0x74, 0x6d, 0x70, 0x00, 0x01, 0x00, 0x00];
export const TAG_CTRP = [0x43, 0x74, 0x72, 0x70, 0x60, 0x00, 0x00, 0x00];
export const TAG_TIME = [0x54, 0x69, 0x6d, 0x65, 0x10, 0x00, 0x00, 0x00];

export const PRJP_DATA_SIZE = 0x100;
export const TRKP_DATA_SIZE = 0x100;
export const ITMP_DATA_SIZE = 0x200;
export const ITMP_EXT_DATA_SIZE = 0x100;
export const CTRP_DATA_SIZE = 0x60;
export const TIME_DATA_SIZE = 0x10;
export const FILE_HEADER_SIZE = 16;
const MAGIC = [0x56, 0x53, 0x50, 0x44]; // "VSPD"

/** The encoding label of the system code page (`get_system_encoding`, non-Windows). */
export const DEFAULT_VSP_ENCODING = "shift_jis";

export interface VspProject {
    sample_rate: number;
    time_sig_num: number;
    bpm: number;
}

export interface VspTrack {
    name: string;
    volume: number;
    muted: boolean;
    solo: boolean;
    selected: boolean;
}

export interface VspItemBase {
    audio_path: string;
    track_index: number;
    selected: boolean;
    start_sample: number;
}

export interface VspPitchPoint {
    disabled: boolean;
    pitch: number;
    formant: number;
    bre: number;
    dyn_orig: number;
    dyn_edit: number;
    vol: number;
    pan: number;
}

export interface VspTimeMarker {
    original_pos: number;
    new_pos: number;
}

export interface VspItemExt {
    algo_type: number;
    pitch_points: VspPitchPoint[];
    time_markers: VspTimeMarker[];
}

export interface VspFile {
    project: VspProject;
    tracks: VspTrack[];
    itemBases: VspItemBase[];
    itemExts: VspItemExt[];
}

const decoders = new Map<string, TextDecoder>();

/**
 * `encoding_rs::Encoding::decode` of the bytes before the first NUL: a UTF-8 or UTF-16 byte
 * order mark wins over `encoding`.
 */
export function decodeLocalString(bytes: Uint8Array, encoding: string): string {
    const end = bytes.indexOf(0);
    let raw = end < 0 ? bytes : bytes.subarray(0, end);
    let label = encoding;
    if (raw[0] === 0xef && raw[1] === 0xbb && raw[2] === 0xbf)
        [label, raw] = ["utf-8", raw.subarray(3)];
    else if (raw[0] === 0xff && raw[1] === 0xfe) [label, raw] = ["utf-16le", raw.subarray(2)];
    else if (raw[0] === 0xfe && raw[1] === 0xff) [label, raw] = ["utf-16be", raw.subarray(2)];
    let decoder = decoders.get(label);
    if (decoder === undefined) {
        decoder = new TextDecoder(label, { ignoreBOM: true });
        decoders.set(label, decoder);
    }
    return decoder.decode(raw);
}

function view(data: Uint8Array): DataView {
    return new DataView(data.buffer, data.byteOffset, data.byteLength);
}
const i16At = (d: Uint8Array, o: number) => (o + 2 > d.length ? null : view(d).getInt16(o, true));
const i32At = (d: Uint8Array, o: number) => (o + 4 > d.length ? null : view(d).getInt32(o, true));
const f64At = (d: Uint8Array, o: number) => (o + 8 > d.length ? null : view(d).getFloat64(o, true));

function tagAt(data: Uint8Array, pos: number, tag: readonly number[]): boolean {
    for (let i = 0; i < 8; i++) if (data[pos + i] !== tag[i]) return false;
    return true;
}

/** `parse_vsp_file`. */
export function parseVspFile(data: Uint8Array, encoding: string): VspFile | string {
    if (data.length < FILE_HEADER_SIZE) return "File too small to be a valid VocalShifter project";
    if (MAGIC.some((b, i) => data[i] !== b))
        return "Invalid file header: expected VSPD magic bytes";
    let project: VspProject | null = null;
    const tracks: VspTrack[] = [];
    const itemBases: VspItemBase[] = [];
    const itemExts: VspItemExt[] = [];
    let pos = FILE_HEADER_SIZE;
    const remaining = () => Math.max(data.length - pos, 0);
    /** `read_bytes` after an 8-byte tag: the block, or `null` (the cursor stays after the tag). */
    const block = (size: number): Uint8Array | null => {
        pos = Math.min(pos + 8, data.length);
        if (pos + size > data.length) return null;
        const out = data.subarray(pos, pos + size);
        pos += size;
        return out;
    };
    while (remaining() >= 8) {
        if (tagAt(data, pos, TAG_PRJP)) {
            const b = block(PRJP_DATA_SIZE);
            if (b !== null) project = parsePrjp(b);
        } else if (tagAt(data, pos, TAG_TRKP)) {
            const b = block(TRKP_DATA_SIZE);
            if (b !== null) tracks.push(parseTrkp(b, encoding));
        } else if (tagAt(data, pos, TAG_ITMP)) {
            const b = block(ITMP_DATA_SIZE);
            if (b !== null) itemBases.push(parseItmp(b, encoding));
        } else if (tagAt(data, pos, TAG_ITMP_EXT)) {
            const b = block(ITMP_EXT_DATA_SIZE);
            if (b !== null) {
                const ext: VspItemExt = {
                    algo_type: i16At(b, 0x30) ?? 0,
                    pitch_points: [],
                    time_markers: [],
                };
                while (remaining() >= 8) {
                    if (tagAt(data, pos, TAG_CTRP)) {
                        const c = block(CTRP_DATA_SIZE);
                        if (c !== null) ext.pitch_points.push(parseCtrp(c));
                    } else if (tagAt(data, pos, TAG_TIME)) {
                        const t = block(TIME_DATA_SIZE);
                        if (t !== null)
                            ext.time_markers.push({
                                original_pos: f64At(t, 0) ?? 0,
                                new_pos: f64At(t, 8) ?? 0,
                            });
                    } else break;
                }
                itemExts.push(ext);
            }
        } else pos += 8; // unknown block: skip 8 bytes
    }
    if (project === null) return "Missing PRJP block: no project information found";
    return { project, tracks, itemBases, itemExts };
}

function parsePrjp(d: Uint8Array): VspProject {
    return {
        sample_rate: (i32At(d, 16) ?? 44100) >>> 0,
        time_sig_num: i32At(d, 20) ?? 4,
        bpm: f64At(d, 32) ?? 120,
    };
}

function parseTrkp(d: Uint8Array, encoding: string): VspTrack {
    return {
        name: decodeLocalString(d.subarray(0, Math.min(64, d.length)), encoding),
        volume: f64At(d, 64) ?? 1,
        muted: (i32At(d, 80) ?? 0) !== 0,
        solo: (i32At(d, 84) ?? 0) !== 0,
        selected: (i32At(d, 0x58) ?? 0) === 1,
    };
}

function parseItmp(d: Uint8Array, encoding: string): VspItemBase {
    const nul = d.indexOf(0);
    const end = nul < 0 ? Math.min(0x108, d.length) : nul;
    return {
        audio_path: decodeLocalString(d.subarray(0, end), encoding),
        track_index: i32At(d, 0x108) ?? 0,
        selected: (i32At(d, 0x104) ?? 0) === 1,
        start_sample: f64At(d, 0x110) ?? 0,
    };
}

function parseCtrp(d: Uint8Array): VspPitchPoint {
    return {
        disabled: (i16At(d, 18) ?? 0) !== 0,
        pitch: i16At(d, 22) ?? 0,
        formant: i16At(d, 24) ?? 0,
        bre: i16At(d, 26) ?? 0,
        dyn_orig: f64At(d, 32) ?? 1,
        dyn_edit: f64At(d, 40) ?? 1,
        vol: f64At(d, 48) ?? 1,
        pan: f64At(d, 56) ?? 0,
    };
}
