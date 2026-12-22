/**
 * Reads and writes kernel types the way serde does, driven by the generated schema.
 *
 * - `decode(type, wire)`: a parsed JSON / MessagePack tree -> a TS value with Rust field names.
 *   Applies aliases, `default` / `default = "fn"`, missing `Option` = `None`, container
 *   defaults, `skip` fields, `#[serde(other)]`, f32 rounding and integer checks.
 * - `encode(type, value)`: a TS value -> a typed `Ser` tree (wire names, declaration order,
 *   `skip_serializing` / `skip_serializing_if`, sorted `BTreeMap`s), for `toJsonText` /
 *   `toMsgpack` in `ser.ts`.
 * - `typeDefault(type)`: the Rust `Default::default()` value.
 *
 * Values: structs are plain objects keyed by Rust field names; unit enum variants are their
 * Rust variant names (`"NsfHifiganOnnx"`); other variants are `{ variant, value }` (newtype)
 * or `{ variant, ...fields }` (struct). Maps are plain objects, sets are `Set`s, `Option` is
 * `T | null`, `serde_json::Value` is plain JSON data.
 */

import { DEFAULT_FNS, KERNEL_SCHEMA } from "./kernelSchema.gen.ts";
import { FROM_WIRE, MANUAL_DECODERS, MANUAL_DEFAULTS, SKIP_PREDICATES } from "./manualCodecs.ts";
import type {
    EnumSchema,
    FieldSchema,
    Prim,
    SchemaTable,
    StructSchema,
    TypeExpr,
    VariantSchema,
} from "./schemaTypes.ts";
import { compareCodePoints } from "./order.ts";
import { ser, type Ser } from "./ser.ts";
import { isWireObject, WireFloat, type Wire, type WireObject } from "./wire.ts";

export class SerdeError extends Error {
    readonly path: string;

    constructor(path: string, message: string) {
        super(`${path || "<root>"}: ${message}`);
        this.name = "SerdeError";
        this.path = path;
    }
}

const SCHEMA: SchemaTable = KERNEL_SCHEMA;

function entry(name: string): StructSchema | EnumSchema {
    const e = SCHEMA[name];
    if (!e) throw new Error(`kernel schema has no type ${name}`);
    return e;
}

type Obj = Record<string, unknown>;

// ── Defaults ──────────────────────────────────────────────────────────────────────────────

/** Rust `Default::default()` of a type expression. */
export function defaultOf(ty: TypeExpr): unknown {
    switch (ty.t) {
        case "prim":
            return ty.p === "bool" ? false : ty.p === "string" ? "" : ty.p === "u64big" ? 0n : 0;
        case "option":
            return null;
        case "vec":
            return [];
        case "array":
            return Array.from({ length: ty.len }, () => defaultOf(ty.of));
        case "map":
            return {};
        case "set":
            return new Set();
        case "tuple":
            return ty.items.map(defaultOf);
        case "json":
            return null;
        case "ref":
            return typeDefault(ty.name);
    }
}

/** Rust `Default::default()` of a named type. */
export function typeDefault(name: string): unknown {
    const e = entry(name);
    if (e.manualDefault) {
        const make = MANUAL_DEFAULTS[name];
        if (!make) throw new Error(`no TS value for the hand-written Default of ${name}`);
        return make();
    }
    if (!e.derivedDefault) throw new Error(`${name} has no Default`);
    if (e.kind === "enum") {
        const v = e.variants.find((x) => x.isDefault);
        if (!v || v.shape !== "unit") throw new Error(`${name}: no unit #[default] variant`);
        return v.name;
    }
    const out: Obj = {};
    for (const f of e.fields) out[f.name] = defaultOf(f.ty);
    return out;
}

/** The value serde uses for a missing (or skipped) field. */
function missingField(
    owner: string,
    f: FieldSchema,
    containerDefault: boolean,
    path: string,
): unknown {
    if (f.default?.k === "fn")
        return roundPrim(f.ty, (DEFAULT_FNS as Record<string, () => unknown>)[f.default.fn]());
    if (f.default?.k === "type") return defaultOf(f.ty);
    if (containerDefault) return (typeDefault(owner) as Obj)[f.name];
    if (f.skip || f.skipDe) return defaultOf(f.ty);
    if (f.ty.t === "option") return null;
    throw new SerdeError(path, `missing field \`${f.key}\``);
}

function roundPrim(ty: TypeExpr, v: unknown): unknown {
    if (ty.t === "prim" && ty.p === "f32" && typeof v === "number") return Math.fround(v);
    if (ty.t === "array" && Array.isArray(v)) return v.map((x) => roundPrim(ty.of, x));
    return v;
}

// ── Decode ────────────────────────────────────────────────────────────────────────────────

const INT_RANGE: Partial<Record<Prim, [number, number]>> = {
    u8: [0, 0xff],
    u16: [0, 0xffff],
    u32: [0, 0xffffffff],
    u64: [0, Number.MAX_SAFE_INTEGER],
    i8: [-0x80, 0x7f],
    i16: [-0x8000, 0x7fff],
    i32: [-0x80000000, 0x7fffffff],
    i64: [Number.MIN_SAFE_INTEGER, Number.MAX_SAFE_INTEGER],
};

function decodePrim(p: Prim, w: Wire, path: string): unknown {
    switch (p) {
        case "bool":
            if (typeof w !== "boolean") throw new SerdeError(path, `expected a boolean`);
            return w;
        case "string":
            if (typeof w !== "string") throw new SerdeError(path, `expected a string`);
            return w;
        case "f32":
        case "f64": {
            const n = typeof w === "bigint" ? Number(w) : w instanceof WireFloat ? w.v : w;
            if (typeof n !== "number") throw new SerdeError(path, `expected a number`);
            return p === "f32" ? Math.fround(n) : n;
        }
        case "u64big": {
            if (w instanceof WireFloat)
                throw new SerdeError(path, `expected an integer, got a float`);
            if (typeof w === "bigint") return w;
            if (typeof w === "number" && Number.isInteger(w) && w >= 0) return BigInt(w);
            throw new SerdeError(path, `expected an unsigned integer`);
        }
        default: {
            if (typeof w === "bigint") throw new SerdeError(path, `${w} out of range for ${p}`);
            const [lo, hi] = INT_RANGE[p]!;
            if (typeof w !== "number" || !Number.isInteger(w)) {
                throw new SerdeError(path, `expected an integer (${p})`);
            }
            if (w < lo || w > hi) throw new SerdeError(path, `${w} out of range for ${p}`);
            return w;
        }
    }
}

function wireToJson(w: Wire): unknown {
    if (Array.isArray(w)) return w.map(wireToJson);
    if (isWireObject(w)) {
        const out: Obj = {};
        for (const k of Object.keys(w)) out[k] = wireToJson(w[k]);
        return out;
    }
    return w;
}

function decodeType(ty: TypeExpr, w: Wire, path: string): unknown {
    switch (ty.t) {
        case "prim":
            return decodePrim(ty.p, w, path);
        case "option":
            return w === null ? null : decodeType(ty.of, w, path);
        case "vec":
        case "array": {
            if (!Array.isArray(w)) throw new SerdeError(path, `expected a sequence`);
            if (ty.t === "array" && w.length !== ty.len) {
                throw new SerdeError(path, `expected ${ty.len} elements, got ${w.length}`);
            }
            return w.map((x, idx) => decodeType(ty.of, x, `${path}[${idx}]`));
        }
        case "tuple": {
            if (!Array.isArray(w) || w.length !== ty.items.length) {
                throw new SerdeError(path, `expected a tuple of ${ty.items.length}`);
            }
            return ty.items.map((t, idx) => decodeType(t, w[idx], `${path}[${idx}]`));
        }
        case "map": {
            if (!isWireObject(w)) throw new SerdeError(path, `expected a map`);
            const out: Obj = {};
            for (const k of Object.keys(w)) out[k] = decodeType(ty.of, w[k], `${path}.${k}`);
            return out;
        }
        case "set": {
            if (!Array.isArray(w)) throw new SerdeError(path, `expected a sequence`);
            return new Set(w.map((x, idx) => decodeType(ty.of, x, `${path}[${idx}]`)));
        }
        case "json":
            return wireToJson(w);
        case "ref":
            return decode(ty.name, w, path);
    }
}

function decodeFields(
    owner: string,
    fields: FieldSchema[],
    obj: WireObject,
    opts: { containerDefault: boolean; denyUnknown: boolean; extraKeys?: string[] },
    path: string,
): Obj {
    const out: Obj = {};
    const known = new Set(opts.extraKeys ?? []);
    let flatten: FieldSchema | null = null;
    for (const f of fields) {
        if (f.flatten) {
            flatten = f;
            continue;
        }
        if (f.skip || f.skipDe) {
            out[f.name] = missingField(owner, f, opts.containerDefault, path);
            continue;
        }
        const keys = [f.key, ...(f.aliases ?? [])];
        keys.forEach((k) => known.add(k));
        const key = keys.find((k) => k in obj);
        out[f.name] =
            key === undefined
                ? missingField(owner, f, opts.containerDefault, `${path}.${f.key}`)
                : decodeType(f.ty, obj[key], `${path}.${f.key}`);
    }
    if (flatten !== null) {
        // `#[serde(flatten)]` JSON map: every key the other fields didn't take.
        const extra: Obj = {};
        for (const k of Object.keys(obj)) if (!known.has(k)) extra[k] = wireToJson(obj[k]);
        out[flatten.name] = extra;
        return out;
    }
    if (opts.denyUnknown) {
        const unknown = Object.keys(obj).find((k) => !known.has(k));
        if (unknown !== undefined) throw new SerdeError(path, `unknown field \`${unknown}\``);
    }
    return out;
}

/**
 * A struct from a sequence (`visit_seq`): one element per read field, in declaration order. A
 * missing trailing element takes the field's `default`, else the container default, else it
 * is an error (an `Option` field too); leftover elements are an error.
 */
function decodeSeqFields(
    owner: string,
    fields: FieldSchema[],
    seq: Wire[],
    containerDefault: boolean,
    path: string,
): Obj {
    const out: Obj = {};
    let next = 0;
    const read = fields.filter((f) => !f.skip && !f.skipDe).length;
    for (const f of fields) {
        if (f.skip || f.skipDe) {
            out[f.name] = missingField(owner, f, containerDefault, path);
        } else if (next < seq.length) {
            out[f.name] = decodeType(f.ty, seq[next], `${path}[${next}]`);
            next++;
        } else if (f.default !== undefined || containerDefault) {
            out[f.name] = missingField(owner, f, containerDefault, path);
        } else {
            throw new SerdeError(
                path,
                `invalid length ${next}, expected struct ${owner} with ${read} elements`,
            );
        }
    }
    if (next < seq.length)
        throw new SerdeError(path, `invalid length ${seq.length}, expected ${read} elements`);
    return out;
}

function variantByKey(e: EnumSchema, key: string): VariantSchema | undefined {
    return (
        e.variants.find((v) => v.key === key || v.aliases?.includes(key)) ??
        e.variants.find((v) => v.other)
    );
}

function decodeEnum(name: string, e: EnumSchema, w: Wire, path: string): unknown {
    if (e.tag !== undefined) {
        if (!isWireObject(w)) throw new SerdeError(path, `expected a map tagged by \`${e.tag}\``);
        const tag = w[e.tag];
        if (typeof tag !== "string") throw new SerdeError(path, `missing tag \`${e.tag}\``);
        const v = variantByKey(e, tag);
        if (!v) throw new SerdeError(path, `unknown variant \`${tag}\` of ${name}`);
        if (v.shape === "unit") return v.name;
        if (v.shape === "newtype")
            throw new SerdeError(path, `internally tagged newtype variants are not supported`);
        return {
            variant: v.name,
            ...decodeFields(
                `${name}::${v.name}`,
                v.fields!,
                w,
                { containerDefault: false, denyUnknown: false },
                path,
            ),
        };
    }
    if (typeof w === "string") {
        const v = variantByKey(e, w);
        if (!v) throw new SerdeError(path, `unknown variant \`${w}\` of ${name}`);
        if (v.shape !== "unit") throw new SerdeError(path, `variant \`${w}\` needs content`);
        return v.name;
    }
    if (isWireObject(w)) {
        const keys = Object.keys(w);
        if (keys.length !== 1) throw new SerdeError(path, `expected a single-key map for ${name}`);
        const v = variantByKey(e, keys[0]);
        if (!v) throw new SerdeError(path, `unknown variant \`${keys[0]}\` of ${name}`);
        const content = w[keys[0]];
        const p = `${path}.${keys[0]}`;
        if (v.shape === "unit") return v.name;
        if (v.shape === "newtype") return { variant: v.name, value: decodeType(v.ty!, content, p) };
        if (!isWireObject(content)) throw new SerdeError(p, `expected a map`);
        return {
            variant: v.name,
            ...decodeFields(
                `${name}::${v.name}`,
                v.fields!,
                content,
                { containerDefault: false, denyUnknown: false },
                p,
            ),
        };
    }
    throw new SerdeError(path, `expected an enum ${name}`);
}

/** Decodes a wire tree as the named kernel type. */
export function decode(name: string, w: Wire, path = ""): unknown {
    const e = entry(name);
    if (e.manual) {
        const manual = MANUAL_DECODERS[name];
        if (!manual) throw new Error(`no manual decoder for ${name}`);
        return manual(w, (t, x, p) => decode(t, x as Wire, p), path);
    }
    if (e.decodeFrom) {
        const wire = decode(e.decodeFrom, w, path);
        return FROM_WIRE[name](wire as never);
    }
    if (e.kind === "enum") return decodeEnum(name, e, w, path);
    const containerDefault = e.containerDefault === true;
    // serde's derived `visit_seq`: a struct also reads from a sequence of its fields in order,
    // unless a flattened field makes it map-only.
    if (Array.isArray(w) && !e.fields.some((f) => f.flatten))
        return decodeSeqFields(name, e.fields, w, containerDefault, path);
    if (!isWireObject(w)) throw new SerdeError(path, `expected a map for ${name}`);
    return decodeFields(
        name,
        e.fields,
        w,
        {
            containerDefault: e.containerDefault === true,
            denyUnknown: e.denyUnknown === true,
        },
        path,
    );
}

// ── Encode ────────────────────────────────────────────────────────────────────────────────

function encodePrim(p: Prim, v: unknown): Ser {
    switch (p) {
        case "bool":
            return v as boolean;
        case "string":
            return v as string;
        case "f32":
            return ser.f32(v as number);
        case "f64":
            return ser.f64(v as number);
        default:
            return ser.int(v as number | bigint);
    }
}

function sortedKeys(keys: string[]): string[] {
    return keys.sort(compareCodePoints);
}

function encodeType(ty: TypeExpr, v: unknown): Ser {
    switch (ty.t) {
        case "prim":
            return encodePrim(ty.p, v);
        case "option":
            return v === null || v === undefined ? null : encodeType(ty.of, v);
        case "vec":
        case "array":
            return (v as unknown[]).map((x) => encodeType(ty.of, x));
        case "tuple":
            return ty.items.map((t, idx) => encodeType(t, (v as unknown[])[idx]));
        case "map": {
            const obj = v as Obj;
            const keys = ty.sorted ? sortedKeys(Object.keys(obj)) : Object.keys(obj);
            return ser.map(keys.map((k) => [k, encodeType(ty.of, obj[k])] as const));
        }
        case "set": {
            const items = [...(v as Set<unknown>)];
            if (ty.sorted)
                items.sort((a, b) => (String(a) < String(b) ? -1 : String(a) > String(b) ? 1 : 0));
            return items.map((x) => encodeType(ty.of, x));
        }
        case "json":
            return jsonToSer(v);
        case "ref":
            return encode(ty.name, v);
    }
}

/**
 * serde_json::Value -> Ser. Integers stay integers, other numbers are f64 (a whole-number
 * float read from a file is a `WireFloat`). Object keys are sorted: the workspace's
 * serde_json has no `preserve_order`, so `Value` maps are `BTreeMap`s.
 */
export function jsonToSer(v: unknown): Ser {
    if (v === null || v === undefined) return null;
    if (typeof v === "boolean" || typeof v === "string") return v;
    if (typeof v === "bigint") return ser.int(v);
    if (v instanceof WireFloat) return ser.f64(v.v);
    if (typeof v === "number")
        return Number.isInteger(v) && !Object.is(v, -0) ? ser.int(v) : ser.f64(v);
    if (Array.isArray(v)) return v.map(jsonToSer);
    const obj = v as Obj;
    return ser.map(sortedKeys(Object.keys(obj)).map((k) => [k, jsonToSer(obj[k])] as const));
}

function encodeFields(fields: FieldSchema[], obj: Obj): Array<readonly [string, Ser]> {
    const out: Array<readonly [string, Ser]> = [];
    for (const f of fields) {
        if (f.flatten) {
            // A BTreeMap of JSON values, written in place of the field, sorted by key.
            const extra = obj[f.name] as Obj;
            for (const k of sortedKeys(Object.keys(extra))) out.push([k, jsonToSer(extra[k])]);
            continue;
        }
        if (f.skip || f.skipSer) continue;
        const value = obj[f.name];
        if (f.skipIf && (SKIP_PREDICATES[f.skipIf] as (x: unknown) => boolean)(value)) continue;
        out.push([f.key, encodeType(f.ty, value)]);
    }
    return out;
}

function encodeEnum(name: string, e: EnumSchema, v: unknown): Ser {
    const variantName = typeof v === "string" ? v : (v as { variant: string }).variant;
    const variant = e.variants.find((x) => x.name === variantName);
    if (!variant) throw new Error(`${name}: unknown variant ${variantName}`);
    if (e.tag !== undefined) {
        const head: readonly [string, Ser] = [e.tag, variant.key];
        if (variant.shape === "unit") return ser.map([head]);
        return ser.map([head, ...encodeFields(variant.fields!, v as Obj)]);
    }
    if (variant.shape === "unit") return variant.key;
    if (variant.shape === "newtype") {
        return ser.map([[variant.key, encodeType(variant.ty!, (v as { value: unknown }).value)]]);
    }
    return ser.map([[variant.key, ser.map(encodeFields(variant.fields!, v as Obj))]]);
}

/** Encodes a value of the named kernel type into a typed tree. */
export function encode(name: string, v: unknown): Ser {
    const e = entry(name);
    if (e.kind === "enum") return encodeEnum(name, e, v);
    return ser.map(encodeFields(e.fields, v as Obj));
}
