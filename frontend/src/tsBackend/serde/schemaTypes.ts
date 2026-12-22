/**
 * Shape of the generated kernel schema (`kernelSchema.gen.ts`).
 *
 * Each entry mirrors one Rust type's serde behaviour: wire names, aliases, defaults, skip
 * rules and number widths. `codec.ts` walks it to read and write project files and payloads
 * exactly as the kernel does.
 */

/** Rust primitive widths. `u64big` is a u64 that needs all 64 bits (a `bigint` in TS). */
export type Prim =
    | "f32"
    | "f64"
    | "u8"
    | "u16"
    | "u32"
    | "u64"
    | "u64big"
    | "i8"
    | "i16"
    | "i32"
    | "i64"
    | "bool"
    | "string";

export type TypeExpr =
    | { t: "prim"; p: Prim }
    | { t: "option"; of: TypeExpr }
    | { t: "vec"; of: TypeExpr }
    | { t: "array"; of: TypeExpr; len: number }
    | { t: "map"; of: TypeExpr; sorted: boolean }
    | { t: "set"; of: TypeExpr; sorted: boolean }
    | { t: "tuple"; items: TypeExpr[] }
    | { t: "json" }
    | { t: "ref"; name: string };

/** Where a missing field's value comes from. */
export type FieldDefault = { k: "type" } | { k: "fn"; fn: string };

export interface FieldSchema {
    /** Rust field name (the TS property name). */
    name: string;
    /** Wire name (after `rename` / `rename_all`). */
    key: string;
    ty: TypeExpr;
    aliases?: string[];
    default?: FieldDefault;
    /** `#[serde(skip)]`: never read or written. */
    skip?: boolean;
    /** `#[serde(skip_serializing)]`: read but never written. */
    skipSer?: boolean;
    /** `#[serde(skip_deserializing)]`. */
    skipDe?: boolean;
    /** `#[serde(flatten)]` on a `serde_json::Map`: takes every key the other fields don't. */
    flatten?: boolean;
    /** `skip_serializing_if` predicate name (see `SKIP_PREDICATES` in manualCodecs.ts). */
    skipIf?: string;
}

export interface VariantSchema {
    name: string;
    key: string;
    shape: "unit" | "newtype" | "struct";
    ty?: TypeExpr;
    fields?: FieldSchema[];
    aliases?: string[];
    /** `#[serde(other)]`: catches unknown variant names. */
    other?: boolean;
    /** `#[default]` variant (the enum's `Default`). */
    isDefault?: boolean;
}

interface EntryCommon {
    /** Source file under backend/hifishifter-kernel/src. */
    rust: string;
    /** Hand-written `Deserialize` in Rust; decoded by a manual codec. */
    manual?: string;
    /** Deserialized `from = "Wire"`: read as Wire, then converted by `FROM_WIRE`. */
    decodeFrom?: string;
    denyUnknown?: boolean;
    /** Container-level `#[serde(default)]`. */
    containerDefault?: boolean;
    /** `impl Default` written by hand (TS value in `MANUAL_DEFAULTS`). */
    manualDefault?: boolean;
    /** `#[derive(Default)]`. */
    derivedDefault?: boolean;
}

export interface StructSchema extends EntryCommon {
    kind: "struct";
    fields: FieldSchema[];
}

export interface EnumSchema extends EntryCommon {
    kind: "enum";
    /** Internally tagged (`#[serde(tag = "...")]`). */
    tag?: string;
    variants: VariantSchema[];
}

export type TypeSchema = StructSchema | EnumSchema;

export type SchemaTable = Record<string, TypeSchema>;
