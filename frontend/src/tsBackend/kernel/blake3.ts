/**
 * BLAKE3 (unkeyed hash, 32-byte output), as the `blake3` crate computes it.
 *
 * The kernel hashes MIDI content with it (`MidiTakeData::refresh_hash`); the content hash
 * feeds render keys, so the TS backend must produce the same hex string. The parity tests
 * hash whole timelines with it too, so the inner loop allocates nothing.
 */

const IV = new Uint32Array([
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
]);
const MSG_PERMUTATION = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];
/** The message word order of each of the 7 rounds, 16 indices per round. */
const SCHEDULE = (() => {
    const out = new Uint8Array(7 * 16);
    for (let i = 0; i < 16; i++) out[i] = i;
    for (let i = 16; i < out.length; i++) out[i] = out[i - 16 - (i % 16) + MSG_PERMUTATION[i % 16]];
    return out;
})();
const BLOCK_LEN = 64;
const CHUNK_LEN = 1024;
const CHUNK_START = 1;
const CHUNK_END = 2;
const PARENT = 4;
const ROOT = 8;

/** Compression state, reused between calls. */
const S = new Int32Array(16);

function g(a: number, b: number, c: number, d: number, mx: number, my: number): void {
    let va = S[a];
    let vb = S[b];
    let vc = S[c];
    let vd = S[d];
    va = (va + vb + mx) | 0;
    vd ^= va;
    vd = (vd >>> 16) | (vd << 16);
    vc = (vc + vd) | 0;
    vb ^= vc;
    vb = (vb >>> 12) | (vb << 20);
    va = (va + vb + my) | 0;
    vd ^= va;
    vd = (vd >>> 8) | (vd << 24);
    vc = (vc + vd) | 0;
    vb ^= vc;
    vb = (vb >>> 7) | (vb << 25);
    S[a] = va;
    S[b] = vb;
    S[c] = vc;
    S[d] = vd;
}

/** One compression; its first 8 state words (the chaining value) go to `out`. */
function compress(
    cv: Uint32Array,
    m: Uint32Array,
    counter: number,
    blockLen: number,
    flags: number,
    out: Uint32Array,
): Uint32Array {
    for (let i = 0; i < 8; i++) S[i] = cv[i];
    for (let i = 0; i < 4; i++) S[8 + i] = IV[i];
    S[12] = counter | 0;
    S[13] = Math.floor(counter / 0x100000000) | 0;
    S[14] = blockLen;
    S[15] = flags;
    for (let r = 0; r < SCHEDULE.length; r += 16) {
        g(0, 4, 8, 12, m[SCHEDULE[r]], m[SCHEDULE[r + 1]]);
        g(1, 5, 9, 13, m[SCHEDULE[r + 2]], m[SCHEDULE[r + 3]]);
        g(2, 6, 10, 14, m[SCHEDULE[r + 4]], m[SCHEDULE[r + 5]]);
        g(3, 7, 11, 15, m[SCHEDULE[r + 6]], m[SCHEDULE[r + 7]]);
        g(0, 5, 10, 15, m[SCHEDULE[r + 8]], m[SCHEDULE[r + 9]]);
        g(1, 6, 11, 12, m[SCHEDULE[r + 10]], m[SCHEDULE[r + 11]]);
        g(2, 7, 8, 13, m[SCHEDULE[r + 12]], m[SCHEDULE[r + 13]]);
        g(3, 4, 9, 14, m[SCHEDULE[r + 14]], m[SCHEDULE[r + 15]]);
    }
    for (let i = 0; i < 8; i++) out[i] = S[i] ^ S[i + 8];
    return out;
}

/** The little-endian words of up to 64 bytes, zero padded, into `out`. */
function blockWords(bytes: Uint8Array, offset: number, len: number, out: Uint32Array): Uint32Array {
    const end = offset + len;
    for (let i = 0, p = offset; i < 16; i++, p += 4) {
        out[i] =
            p + 4 <= end
                ? bytes[p] | (bytes[p + 1] << 8) | (bytes[p + 2] << 16) | (bytes[p + 3] << 24)
                : (p < end ? bytes[p] : 0) |
                  (p + 1 < end ? bytes[p + 1] << 8 : 0) |
                  (p + 2 < end ? bytes[p + 2] << 16 : 0);
    }
    return out;
}

interface Output {
    cv: Uint32Array;
    block: Uint32Array;
    counter: number;
    blockLen: number;
    flags: number;
}

/** The output node of one chunk (all blocks but the last compressed). */
function chunkOutput(input: Uint8Array, start: number, end: number, chunkIndex: number): Output {
    const cv = IV.slice();
    const block = new Uint32Array(16);
    const len = end - start;
    const blocks = Math.max(1, Math.ceil(len / BLOCK_LEN));
    for (let b = 0; b < blocks - 1; b++) {
        const flags = b === 0 ? CHUNK_START : 0;
        blockWords(input, start + b * BLOCK_LEN, BLOCK_LEN, block);
        compress(cv, block, chunkIndex, BLOCK_LEN, flags, cv);
    }
    const lastOffset = (blocks - 1) * BLOCK_LEN;
    const lastLen = len - lastOffset;
    return {
        cv,
        block: blockWords(input, start + lastOffset, lastLen, block),
        counter: chunkIndex,
        blockLen: lastLen,
        flags: (blocks === 1 ? CHUNK_START : 0) | CHUNK_END,
    };
}

function chainingValue(o: Output): Uint32Array {
    return compress(o.cv, o.block, o.counter, o.blockLen, o.flags, new Uint32Array(8));
}

function parentOutput(left: Uint32Array, right: Uint32Array): Output {
    const block = new Uint32Array(16);
    block.set(left, 0);
    block.set(right, 8);
    return { cv: IV, block, counter: 0, blockLen: BLOCK_LEN, flags: PARENT };
}

/** BLAKE3 of `input` as lowercase hex (`blake3::hash(..).to_hex()`). */
export function blake3Hex(input: Uint8Array): string {
    const chunks = Math.max(1, Math.ceil(input.length / CHUNK_LEN));
    // Incremental tree: a stack of chaining values merged like a binary counter.
    const stack: Uint32Array[] = [];
    let last: Output | null = null;
    for (let c = 0; c < chunks; c++) {
        const out = chunkOutput(
            input,
            c * CHUNK_LEN,
            Math.min(input.length, (c + 1) * CHUNK_LEN),
            c,
        );
        if (c === chunks - 1) {
            last = out;
            break;
        }
        let cv = chainingValue(out);
        let total = c + 1;
        while ((total & 1) === 0) {
            cv = chainingValue(parentOutput(stack.pop()!, cv));
            total >>= 1;
        }
        stack.push(cv);
    }
    let output = last!;
    while (stack.length > 0) {
        output = parentOutput(stack.pop()!, chainingValue(output));
    }
    const words = compress(
        output.cv,
        output.block,
        output.counter,
        output.blockLen,
        output.flags | ROOT,
        new Uint32Array(8),
    );
    let hex = "";
    for (let i = 0; i < 8; i++) {
        const w = words[i];
        for (let b = 0; b < 4; b++) hex += ((w >>> (8 * b)) & 0xff).toString(16).padStart(2, "0");
    }
    return hex;
}
