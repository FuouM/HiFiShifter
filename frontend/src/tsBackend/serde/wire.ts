/**
 * Readers for the kernel's two wire formats, into one untyped tree (`Wire`).
 *
 * `JSON.parse` is not enough: it rounds integers above 2^53 (64-bit fingerprints) and allows
 * a `__proto__` key to touch the prototype. Both readers keep large integers as `bigint` and
 * build objects without a prototype. `codec.ts` then reads the tree with the schema, which
 * decides widths (f32 rounding, integer checks).
 */

export type WireObject = { [key: string]: Wire };
export type Wire = null | boolean | string | number | bigint | WireFloat | Wire[] | WireObject;

/**
 * A float whose value is a whole number (`3.0` in JSON, a float marker in MessagePack).
 * A plain `number` can't say that it was written as a float, and the difference matters
 * where a value is kept untyped (`serde_json::Value` fields write `3.0` back, not `3`).
 * Non-integral floats are plain numbers.
 */
export class WireFloat {
    readonly v: number;

    constructor(v: number) {
        this.v = v;
    }
}

/** A float read as a JS number, wrapped when it is a whole number. */
export function wireFloat(v: number): number | WireFloat {
    return Number.isInteger(v) ? new WireFloat(v) : v;
}

export function isWireObject(w: Wire | undefined): w is WireObject {
    return typeof w === "object" && w !== null && !Array.isArray(w) && !(w instanceof WireFloat);
}

function newObject(): WireObject {
    return Object.create(null) as WireObject;
}

// ── JSON ──────────────────────────────────────────────────────────────────────────────────

/** Parses JSON text; integers outside the safe range become `bigint`. */
export function parseJsonWire(text: string): Wire {
    let i = 0;
    const value = parseValue();
    skipWs();
    if (i !== text.length) fail("trailing characters");
    return value;

    function fail(msg: string): never {
        throw new SyntaxError(`${msg} at offset ${i}`);
    }

    function skipWs(): void {
        while (i < text.length) {
            const c = text.charCodeAt(i);
            if (c === 0x20 || c === 0x0a || c === 0x0d || c === 0x09) i++;
            else break;
        }
    }

    function parseValue(): Wire {
        skipWs();
        const c = text[i];
        if (c === "{") return parseObject();
        if (c === "[") return parseArray();
        if (c === '"') return parseString();
        if (c === "t" && text.startsWith("true", i)) return ((i += 4), true);
        if (c === "f" && text.startsWith("false", i)) return ((i += 5), false);
        if (c === "n" && text.startsWith("null", i)) return ((i += 4), null);
        return parseNumber();
    }

    function parseObject(): WireObject {
        const obj = newObject();
        i++;
        skipWs();
        if (text[i] === "}") {
            i++;
            return obj;
        }
        for (;;) {
            skipWs();
            if (text[i] !== '"') fail("expected a key");
            const key = parseString();
            skipWs();
            if (text[i] !== ":") fail("expected ':'");
            i++;
            obj[key] = parseValue();
            skipWs();
            if (text[i] === ",") {
                i++;
                continue;
            }
            if (text[i] === "}") {
                i++;
                return obj;
            }
            fail("expected ',' or '}'");
        }
    }

    function parseArray(): Wire[] {
        const arr: Wire[] = [];
        i++;
        skipWs();
        if (text[i] === "]") {
            i++;
            return arr;
        }
        for (;;) {
            arr.push(parseValue());
            skipWs();
            if (text[i] === ",") {
                i++;
                continue;
            }
            if (text[i] === "]") {
                i++;
                return arr;
            }
            fail("expected ',' or ']'");
        }
    }

    function parseString(): string {
        const start = i;
        i++;
        let simple = true;
        while (i < text.length && text[i] !== '"') {
            if (text[i] === "\\") {
                simple = false;
                i += 2;
            } else {
                i++;
            }
        }
        if (i >= text.length) fail("unterminated string");
        i++;
        const raw = text.slice(start, i);
        return simple ? raw.slice(1, -1) : (JSON.parse(raw) as string);
    }

    function parseNumber(): number | bigint | WireFloat {
        const m = /^-?(?:0|[1-9]\d*)(\.\d+)?([eE][+-]?\d+)?/.exec(text.slice(i, i + 400));
        if (!m) fail("unexpected character");
        i += m[0].length;
        if (m[1] === undefined && m[2] === undefined) {
            const n = Number(m[0]);
            if (n === 0) return 0; // "-0" is the integer 0
            return Number.isSafeInteger(n) ? n : BigInt(m[0]);
        }
        return wireFloat(Number(m[0]));
    }
}

// ── MessagePack ──────────────────────────────────────────────────────────────────────────

const utf8 = new TextDecoder("utf-8", { fatal: true });

/** Decodes one MessagePack value; 64-bit integers outside the safe range become `bigint`. */
export function parseMsgpackWire(bytes: Uint8Array): Wire {
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    let i = 0;
    const value = read();
    if (i !== bytes.length) throw new SyntaxError(`trailing bytes at ${i}`);
    return value;

    function need(n: number): void {
        if (i + n > bytes.length) throw new SyntaxError("unexpected end of MessagePack data");
    }

    function str(len: number): string {
        need(len);
        const s = utf8.decode(bytes.subarray(i, i + len));
        i += len;
        return s;
    }

    function arr(len: number): Wire[] {
        const out: Wire[] = [];
        for (let k = 0; k < len; k++) out.push(read());
        return out;
    }

    function map(len: number): WireObject {
        const obj = newObject();
        for (let k = 0; k < len; k++) {
            const key = read();
            if (typeof key !== "string" && typeof key !== "number") {
                throw new SyntaxError("MessagePack map key is not a string");
            }
            obj[String(key)] = read();
        }
        return obj;
    }

    function big(v: bigint): number | bigint {
        return v >= BigInt(Number.MIN_SAFE_INTEGER) && v <= BigInt(Number.MAX_SAFE_INTEGER)
            ? Number(v)
            : v;
    }

    function read(): Wire {
        need(1);
        const m = bytes[i++];
        if (m <= 0x7f) return m;
        if (m >= 0xe0) return m - 0x100;
        if ((m & 0xf0) === 0x80) return map(m & 0x0f);
        if ((m & 0xf0) === 0x90) return arr(m & 0x0f);
        if ((m & 0xe0) === 0xa0) return str(m & 0x1f);
        let v: Wire;
        switch (m) {
            case 0xc0:
                return null;
            case 0xc2:
                return false;
            case 0xc3:
                return true;
            case 0xca:
                need(4);
                v = wireFloat(view.getFloat32(i));
                i += 4;
                return v;
            case 0xcb:
                need(8);
                v = wireFloat(view.getFloat64(i));
                i += 8;
                return v;
            case 0xcc:
                need(1);
                return bytes[i++];
            case 0xcd:
                need(2);
                v = view.getUint16(i);
                i += 2;
                return v;
            case 0xce:
                need(4);
                v = view.getUint32(i);
                i += 4;
                return v;
            case 0xcf:
                need(8);
                v = big(view.getBigUint64(i));
                i += 8;
                return v;
            case 0xd0:
                need(1);
                return view.getInt8(i++);
            case 0xd1:
                need(2);
                v = view.getInt16(i);
                i += 2;
                return v;
            case 0xd2:
                need(4);
                v = view.getInt32(i);
                i += 4;
                return v;
            case 0xd3:
                need(8);
                v = big(view.getBigInt64(i));
                i += 8;
                return v;
            case 0xd9:
                need(1);
                return str(bytes[i++]);
            case 0xda:
                need(2);
                i += 2;
                return str(view.getUint16(i - 2));
            case 0xdb:
                need(4);
                i += 4;
                return str(view.getUint32(i - 4));
            case 0xdc:
                need(2);
                i += 2;
                return arr(view.getUint16(i - 2));
            case 0xdd:
                need(4);
                i += 4;
                return arr(view.getUint32(i - 4));
            case 0xde:
                need(2);
                i += 2;
                return map(view.getUint16(i - 2));
            case 0xdf:
                need(4);
                i += 4;
                return map(view.getUint32(i - 4));
            case 0xc4:
            case 0xc5:
            case 0xc6: {
                // bin: serde reads it as a byte sequence.
                const lenBytes = m === 0xc4 ? 1 : m === 0xc5 ? 2 : 4;
                need(lenBytes);
                const len =
                    lenBytes === 1
                        ? bytes[i]
                        : lenBytes === 2
                          ? view.getUint16(i)
                          : view.getUint32(i);
                i += lenBytes;
                need(len);
                const out = Array.from(bytes.subarray(i, i + len));
                i += len;
                return out;
            }
            default:
                throw new SyntaxError(`unsupported MessagePack marker 0x${m.toString(16)}`);
        }
    }
}
