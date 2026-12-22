/**
 * Text handling with Rust `std` semantics, for the interchange parsers: lossy UTF-8 decoding,
 * `str::trim` / `split_whitespace` (Unicode `White_Space`, which is not what JS `trim` strips)
 * and the `FromStr` grammars of `f64`, `i32`, `u32`, `u64` and `u8::from_str_radix(_, 16)`.
 * The JS built-ins accept more (`Number("0x10")`, `Number(" 1")`, `parseInt("1e")`), so each
 * parse checks the Rust grammar first and returns `null` where Rust returns `Err`.
 */

// `String::from_utf8_lossy`: maximal-subpart replacement, as the WHATWG decoder does. A
// leading BOM is kept (`ignoreBOM`), as Rust keeps it.
const lossy = new TextDecoder("utf-8", { fatal: false, ignoreBOM: true });

export function utf8Lossy(bytes: Uint8Array): string {
    return lossy.decode(bytes);
}

const encoder = new TextEncoder();

export function utf8Bytes(text: string): Uint8Array {
    return encoder.encode(text);
}

// `char::is_whitespace`: the Unicode White_Space property. JS `trim` also strips U+FEFF and
// misses U+0085.
const WS =
    "\\t\\n\\v\\f\\r \\u0085\\u00a0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000";
const TRIM = new RegExp(`^[${WS}]+|[${WS}]+$`, "g");
const SPLIT_WS = new RegExp(`[${WS}]+`);

/** `str::trim`. */
export function rustTrim(s: string): string {
    return s.replace(TRIM, "");
}

/** `str::split_whitespace`. */
export function splitWhitespace(s: string): string[] {
    return s.split(SPLIT_WS).filter((t) => t !== "");
}

const F64 = /^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/;
const F64_SPECIAL = /^[+-]?(?:inf|infinity|nan)$/i;

/** `s.parse::<f64>().ok()`. */
export function parseF64(s: string): number | null {
    if (F64.test(s)) return Number(s);
    if (F64_SPECIAL.test(s)) {
        const lower = s.toLowerCase();
        if (lower.endsWith("nan")) return NaN;
        return s.startsWith("-") ? -Infinity : Infinity;
    }
    return null;
}

function parseIntegral(s: string, signed: boolean, max: bigint, min: bigint): bigint | null {
    if (!(signed ? /^[+-]?\d+$/ : /^\+?\d+$/).test(s)) return null;
    const v = BigInt(s.startsWith("+") ? s.slice(1) : s);
    return v > max || v < min ? null : v;
}

/** `s.parse::<i32>().ok()`. */
export function parseI32(s: string): number | null {
    const v = parseIntegral(s, true, 2147483647n, -2147483648n);
    return v === null ? null : Number(v);
}

/** `s.parse::<u32>().ok()`. */
export function parseU32(s: string): number | null {
    const v = parseIntegral(s, false, 4294967295n, 0n);
    return v === null ? null : Number(v);
}

/** `s.parse::<u64>().ok()` (also `usize` on a 64-bit target). */
export function parseU64(s: string): bigint | null {
    return parseIntegral(s, false, 18446744073709551615n, 0n);
}

/** `u8::from_str_radix(s, 16).ok()`. */
export function parseHexU8(s: string): number | null {
    if (!/^\+?[0-9a-fA-F]+$/.test(s)) return null;
    const v = BigInt(`0x${s.startsWith("+") ? s.slice(1) : s}`);
    return v > 255n ? null : Number(v);
}

/** `f64::round`: half away from zero (`Math.round` rounds half up). */
export function roundHalfAway(v: number): number {
    return v < 0 ? -Math.round(-v) : Math.round(v);
}
