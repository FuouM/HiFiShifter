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
