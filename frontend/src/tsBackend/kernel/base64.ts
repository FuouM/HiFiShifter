/**
 * Base64 as the `base64` crate's `general_purpose::STANDARD` engine (0.23) does it: the
 * standard alphabet, canonical `=` padding required, no trailing bits, no whitespace. A decode
 * error carries the crate's `DecodeError` text, which commands pass on to the frontend.
 */

const ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const PAD = 0x3d;
const INVALID = 0xff;
const TABLE = (() => {
    const t = new Uint8Array(256).fill(INVALID);
    for (let i = 0; i < ALPHABET.length; i++) t[ALPHABET.charCodeAt(i)] = i;
    return t;
})();

/** `STANDARD.encode`. */
export function base64Encode(bytes: Uint8Array): string {
    let out = "";
    let i = 0;
    for (; i + 3 <= bytes.length; i += 3) {
        const n = (bytes[i] << 16) | (bytes[i + 1] << 8) | bytes[i + 2];
        out += ALPHABET[n >> 18] + ALPHABET[(n >> 12) & 63] + ALPHABET[(n >> 6) & 63];
        out += ALPHABET[n & 63];
    }
    const rest = bytes.length - i;
    if (rest === 1) {
        const n = bytes[i] << 16;
        out += ALPHABET[n >> 18] + ALPHABET[(n >> 12) & 63] + "==";
    } else if (rest === 2) {
        const n = (bytes[i] << 16) | (bytes[i + 1] << 8);
        out += ALPHABET[n >> 18] + ALPHABET[(n >> 12) & 63] + ALPHABET[(n >> 6) & 63] + "=";
    }
    return out;
}

export type Base64Result = { ok: true; bytes: Uint8Array } | { ok: false; error: string };

const invalidByte = (offset: number, byte: number): Base64Result => ({
    ok: false,
    error: `Invalid symbol ${byte}, offset ${offset}.`,
});

/** `STANDARD.decode` of the UTF-8 bytes of `text`. */
export function base64Decode(text: string): Base64Result {
    const input = new TextEncoder().encode(text);
    const len = input.length;
    const rem = len % 4;
    // A trailing invalid byte (such as a newline) is reported first.
    if (rem === 1 && input[len - 1] !== PAD && TABLE[input[len - 1]] === INVALID)
        return invalidByte(len - 1, input[len - 1]);
    // Every quad but the last one, which may hold padding.
    const body = Math.max(0, len - rem - (rem === 0 ? 4 : 0));
    const out = new Uint8Array(Math.floor(body / 4) * 3 + 3);
    let o = 0;
    for (let i = 0; i < body; i += 4) {
        let n = 0;
        for (let k = 0; k < 4; k++) {
            const v = TABLE[input[i + k]];
            if (v === INVALID) return invalidByte(i + k, input[i + k]);
            n = (n << 6) | v;
        }
        out[o++] = (n >> 16) & 0xff;
        out[o++] = (n >> 8) & 0xff;
        out[o++] = n & 0xff;
    }

    // `decode_suffix`.
    const morsels: number[] = [];
    let padCount = 0;
    let firstPad = 0;
    let lastSymbol = 0;
    let lastValue = 0;
    for (let j = 0; body + j < len; j++) {
        const b = input[body + j];
        if (b === PAD) {
            if (j < 2) return invalidByte(body + j, b);
            if (padCount === 0) firstPad = j;
            padCount++;
            continue;
        }
        if (padCount > 0) return invalidByte(body + firstPad, PAD);
        lastSymbol = b;
        lastValue = TABLE[b];
        if (lastValue === INVALID) return invalidByte(body + j, b);
        morsels.push(lastValue);
    }
    if (len > 0 && morsels.length < 2)
        return { ok: false, error: `Invalid input length: ${body + morsels.length}` };
    if ((padCount + morsels.length) % 4 !== 0) return { ok: false, error: "Invalid padding" };
    const tailBytes = Math.floor((morsels.length * 6) / 8);
    let num = 0n;
    for (let k = 0; k < 4; k++) num = (num << 6n) | BigInt(morsels[k] ?? 0);
    num <<= 8n; // the four morsels sit in the top 24 bits of a u32
    const mask = 0xffffffffn >> BigInt(tailBytes * 8);
    if ((num & mask) !== 0n) {
        const hex = `0x${lastSymbol.toString(16)}`.padStart(4, " ");
        const bin = `0b${lastValue.toString(2).padStart(8, "0")}`;
        const ch = String.fromCharCode(lastSymbol);
        return {
            ok: false,
            error: `Invalid last symbol ${hex} ('${ch}') at offset ${body + morsels.length - 1}, decoded as ${bin}.`,
        };
    }
    for (let k = 0; k < tailBytes; k++) out[o++] = Number((num >> BigInt(24 - 8 * k)) & 0xffn);
    return { ok: true, bytes: out.slice(0, o) };
}
