/**
 * WAV header reading for `try_read_audio_header_only` (`audio_utils.rs`), which opens `.wav`
 * files with hound and reads the header only. Covers the RIFF/WAVE layout hound accepts: PCM,
 * IEEE float and WAVE_FORMAT_EXTENSIBLE `fmt ` chunks, any chunk order with `fmt ` before
 * `data`, odd chunks padded to even. Other formats go through the host's media probe.
 */

export interface AudioHeader {
    sample_rate: number;
    total_frames: number;
    duration_sec: number;
    channels: number;
}

const ascii = (b: Uint8Array, at: number) => String.fromCharCode(...b.subarray(at, at + 4));

/** The header of a WAV file, or `null` when hound would refuse it. */
export function readWavHeader(bytes: Uint8Array): AudioHeader | null {
    if (bytes.length < 12 || ascii(bytes, 0) !== "RIFF" || ascii(bytes, 8) !== "WAVE") return null;
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    let at = 12;
    let fmt: { channels: number; sampleRate: number; blockAlign: number } | null = null;
    while (at + 8 <= bytes.length) {
        const id = ascii(bytes, at);
        const len = view.getUint32(at + 4, true);
        const body = at + 8;
        if (id === "fmt ") {
            if (len < 16 || body + 16 > bytes.length) return null;
            const tag = view.getUint16(body, true);
            if (tag !== 1 && tag !== 3 && tag !== 0xfffe) return null;
            fmt = {
                channels: view.getUint16(body + 2, true),
                sampleRate: view.getUint32(body + 4, true),
                blockAlign: view.getUint16(body + 12, true),
            };
        } else if (id === "data") {
            if (fmt === null || fmt.blockAlign === 0) return null;
            if (fmt.sampleRate === 0 || fmt.channels === 0) return null;
            const totalFrames = Math.floor(len / fmt.blockAlign);
            return {
                sample_rate: fmt.sampleRate,
                total_frames: totalFrames,
                duration_sec: totalFrames / fmt.sampleRate,
                channels: fmt.channels,
            };
        }
        at = body + len + (len % 2);
    }
    return null;
}

const EXTENSIBLE = 0xfffe;
/** Bytes 2..16 shared by `KSDATAFORMAT_SUBTYPE_PCM` (01 00 …) and `_IEEE_FLOAT` (03 00 …). */
const SUBFORMAT_TAIL = [0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71];
/** The (bytes per sample, bits) pairs hound reads as integers here. */
const INT_LAYOUTS: [number, number][] = [
    [2, 16],
    [3, 24],
    [4, 24],
    [4, 32],
];

/** `WavInfo`: the header plus a peak waveform preview. */
export interface WavInfo extends AudioHeader {
    waveform_preview: number[];
}

/**
 * `try_read_wav_info_hound`: the header of a PCM (16, 24 or 32-bit int) or 32-bit float WAV and
 * a preview of `previewPoints` peaks (absolute sample maxima over `total_samples / points`
 * interleaved samples). `null` when hound can't read the file or its sample format; the kernel
 * then falls back to its media probe, which this port doesn't have.
 */
export function readWavInfo(bytes: Uint8Array, previewPoints: number): WavInfo | null {
    if (bytes.length < 12 || ascii(bytes, 0) !== "RIFF" || ascii(bytes, 8) !== "WAVE") return null;
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    let at = 12;
    let fmt: {
        tag: number;
        channels: number;
        sampleRate: number;
        bits: number;
        width: number;
    } | null = null;
    while (at + 8 <= bytes.length) {
        const id = ascii(bytes, at);
        const len = view.getUint32(at + 4, true);
        const body = at + 8;
        if (id === "fmt ") {
            if (len < 16 || body + 16 > bytes.length) return null;
            const channels = view.getUint16(body + 2, true);
            fmt = {
                tag: view.getUint16(body, true),
                channels,
                sampleRate: view.getUint32(body + 4, true),
                bits: view.getUint16(body + 14, true),
                width: channels === 0 ? 0 : Math.floor(view.getUint16(body + 12, true) / channels),
            };
            if (fmt.tag === EXTENSIBLE) {
                // WAVEFORMATEXTENSIBLE: hound wants cbSize 22, takes the valid bits (when set)
                // and reads the PCM and IEEE float sub-formats.
                if (len < 40 || body + 40 > bytes.length) return null;
                if (view.getUint16(body + 16, true) !== 22) return null;
                const valid = view.getUint16(body + 18, true);
                if (valid > 0) fmt.bits = valid;
                const sub = bytes.subarray(body + 24, body + 40);
                const tail = SUBFORMAT_TAIL.every((b, i) => sub[i + 2] === b);
                fmt.tag =
                    tail && sub[0] === 1 && sub[1] === 0
                        ? 1
                        : tail && sub[0] === 3 && sub[1] === 0
                          ? 3
                          : 0;
            }
        } else if (id === "data") {
            if (fmt === null || fmt.sampleRate === 0 || fmt.channels === 0) return null;
            const width = fmt.width;
            const kind =
                fmt.tag === 1 && INT_LAYOUTS.some(([w, b]) => w === width && b === fmt!.bits)
                    ? "int"
                    : fmt.tag === 3 && fmt.bits === 32 && width === 4
                      ? "float"
                      : null;
            if (kind === null) return null;
            const totalSamples = Math.floor(len / width);
            if (totalSamples * width !== len || body + len > bytes.length) return null;
            const totalFrames = Math.floor(totalSamples / fmt.channels);
            const info = {
                sample_rate: fmt.sampleRate,
                total_frames: totalFrames,
                duration_sec: totalFrames / fmt.sampleRate,
                channels: fmt.channels,
            };
            const previewLen = Math.max(previewPoints, 2);
            const preview = Array<number>(previewLen).fill(0);
            if (totalFrames === 0 || previewPoints === 0)
                return { ...info, waveform_preview: previewPoints === 0 ? [] : preview };
            const step = Math.max(Math.floor((totalFrames * fmt.channels) / previewLen), 1);
            const scale =
                fmt.bits === 16 ? Math.fround(1 / 32767) : fmt.bits === 24 ? 1 / 8388608 : 2 ** -31;
            let idx = 0;
            let peak = 0;
            let count = 0;
            for (let i = 0; i < totalSamples && idx < previewLen; i++) {
                const p = body + i * width;
                let v: number;
                if (kind === "float") v = view.getFloat32(p, true);
                else if (width === 2) v = Math.fround(view.getInt16(p, true) * scale);
                else if (fmt.bits === 24) {
                    // 24-bit samples in 3 or 4 bytes: the low three, sign-extended.
                    const raw = bytes[p] | (bytes[p + 1] << 8) | (bytes[p + 2] << 16);
                    v = Math.fround(((raw << 8) >> 8) * scale);
                } else v = Math.fround(Math.fround(view.getInt32(p, true)) * scale);
                const a = Math.abs(v);
                if (a > peak) peak = a;
                count += 1;
                if (count >= step) {
                    preview[idx++] = peak;
                    peak = 0;
                    count = 0;
                }
            }
            return { ...info, waveform_preview: preview };
        }
        at = body + len + (len % 2);
    }
    return null;
}
