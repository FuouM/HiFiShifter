/** 32-bit float WAV, the format of the kernel's internal renders (`OutputSpec::wav_32f`). */

const FORMAT_IEEE_FLOAT = 3;
const HEADER_BYTES = 58;

/** The bytes of a WAV file with the interleaved `samples`. */
export function float32Wav(
    samples: Float32Array,
    sampleRate: number,
    channels: number,
): Uint8Array {
    const dataBytes = samples.length * 4;
    const bytes = new Uint8Array(HEADER_BYTES + dataBytes);
    const view = new DataView(bytes.buffer);
    const text = (at: number, s: string) => bytes.set(new TextEncoder().encode(s), at);
    text(0, "RIFF");
    view.setUint32(4, bytes.length - 8, true);
    text(8, "WAVEfmt ");
    // A format other than PCM has the extension size (0) and a fact chunk.
    view.setUint32(16, 18, true);
    view.setUint16(20, FORMAT_IEEE_FLOAT, true);
    view.setUint16(22, channels, true);
    view.setUint32(24, sampleRate, true);
    view.setUint32(28, sampleRate * channels * 4, true);
    view.setUint16(32, channels * 4, true);
    view.setUint16(34, 32, true);
    text(38, "fact");
    view.setUint32(42, 4, true);
    view.setUint32(46, samples.length / channels, true);
    text(50, "data");
    view.setUint32(54, dataBytes, true);
    // The samples as they lie in memory: little-endian, on every machine that runs a browser.
    bytes.set(new Uint8Array(samples.buffer, samples.byteOffset, dataBytes), HEADER_BYTES);
    return bytes;
}
