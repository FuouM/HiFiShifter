/**
 * Readers for the named arguments a command receives (the ones the registry builds for
 * Tauri). Optional readers return null for an absent or mistyped value, as serde reads an
 * `Option<T>`; required readers throw "invalid args", as Tauri rejects the call.
 */

export type CommandArgs = Record<string, unknown> | undefined;

export const str = (v: unknown): string | null => (typeof v === "string" ? v : null);
export const bool = (v: unknown): boolean | null => (typeof v === "boolean" ? v : null);
export const num = (v: unknown): number | null =>
    typeof v === "number" && Number.isFinite(v) ? v : null;

/** A non-negative integer (`usize`), or null. */
export const index = (v: unknown): number | null =>
    typeof v === "number" && Number.isInteger(v) && v >= 0 ? v : null;

export function requireString(args: CommandArgs, key: string): string {
    const v = args?.[key];
    if (typeof v !== "string") throw new Error(`invalid args: \`${key}\` must be a string`);
    return v;
}

export function requireNumber(args: CommandArgs, key: string): number {
    const v = args?.[key];
    if (typeof v !== "number" || !Number.isFinite(v))
        throw new Error(`invalid args: \`${key}\` must be a number`);
    return v;
}

export function requireBool(args: CommandArgs, key: string): boolean {
    const v = args?.[key];
    if (typeof v !== "boolean") throw new Error(`invalid args: \`${key}\` must be a boolean`);
    return v;
}

export function requireIndex(args: CommandArgs, key: string): number {
    const v = index(args?.[key]);
    if (v === null) throw new Error(`invalid args: \`${key}\` must be a non-negative integer`);
    return v;
}

export function requireStrings(args: CommandArgs, key: string): string[] {
    const v = args?.[key];
    if (!Array.isArray(v) || !v.every((x) => typeof x === "string"))
        throw new Error(`invalid args: \`${key}\` must be an array of strings`);
    return v as string[];
}

/** An `Option<Vec<String>>`: absent or null is null; anything else must be strings. */
export function optionalStrings(args: CommandArgs, key: string): string[] | null {
    const v = args?.[key];
    return v === undefined || v === null ? null : requireStrings(args, key);
}

/** A `Vec<usize>`: an array of non-negative integers, else "invalid args". */
export function requireIndices(args: CommandArgs, key: string): number[] {
    const v = args?.[key];
    if (!Array.isArray(v) || !v.every((x) => index(x) !== null))
        throw new Error(`invalid args: \`${key}\` must be an array of non-negative integers`);
    return v as number[];
}

/** An `Option<Vec<usize>>`: absent or null is null; anything else must be indices. */
export function optionalIndices(args: CommandArgs, key: string): number[] | null {
    const v = args?.[key];
    return v === undefined || v === null ? null : requireIndices(args, key);
}

/** A `Vec<f32>`: an array of numbers (rounded to f32), else "invalid args". */
export function requireFloats(args: CommandArgs, key: string): number[] {
    const v = args?.[key];
    if (!Array.isArray(v) || !v.every((x) => typeof x === "number"))
        throw new Error(`invalid args: \`${key}\` must be an array of numbers`);
    return v.map((x: number) => Math.fround(x));
}

/** An `Option<Vec<bool>>`: absent or null is null; anything else must be booleans. */
export function optionalBools(args: CommandArgs, key: string): boolean[] | null {
    const v = args?.[key];
    if (v === undefined || v === null) return null;
    if (!Array.isArray(v) || !v.every((x) => typeof x === "boolean"))
        throw new Error(`invalid args: \`${key}\` must be an array of booleans`);
    return v as boolean[];
}

/** A `Vec<T>` of structs: an array of objects, each read with the readers above. */
export function requireRecords(args: CommandArgs, key: string): Array<Record<string, unknown>> {
    const v = args?.[key];
    if (
        !Array.isArray(v) ||
        !v.every((x) => typeof x === "object" && x !== null && !Array.isArray(x))
    )
        throw new Error(`invalid args: \`${key}\` must be an array of objects`);
    return v as Array<Record<string, unknown>>;
}
