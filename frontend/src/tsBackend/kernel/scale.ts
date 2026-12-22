/** Port of the built-in scale tables in `state/model/scale.rs`. */

export const SCALE_KEYS = [
    "C",
    "Db",
    "D",
    "Eb",
    "E",
    "F",
    "Gb",
    "G",
    "Ab",
    "A",
    "Bb",
    "B",
] as const;

const MAJOR_STEPS = [0, 2, 4, 5, 7, 9, 11];

/** `scale_notes_for_key`: the major scale on `key`, rotated from its tonic. */
export function scaleNotesForKey(key: string): number[] | null {
    const root = (SCALE_KEYS as readonly string[]).indexOf(key);
    if (root < 0) return null;
    return MAJOR_STEPS.map((step) => (root + step) % 12);
}

/** `default_project_scale_notes`. */
export function defaultProjectScaleNotes(): number[] {
    return [0, 2, 4, 5, 7, 9, 11];
}

function pitchClassSet(notes: readonly number[]): number[] {
    return [...new Set(notes.map((n) => n % 12))].sort((a, b) => a - b);
}

/** `key_for_scale_notes`: the built-in key with exactly this pitch-class set. */
export function keyForScaleNotes(notes: readonly number[]): string | null {
    const wanted = pitchClassSet(notes).join(",");
    for (const key of SCALE_KEYS) {
        if (pitchClassSet(scaleNotesForKey(key)!).join(",") === wanted) return key;
    }
    return null;
}

/** `normalize_scale_key`: anything outside [`SCALE_KEYS`] falls back to `C`. */
export function normalizeScaleKey(raw: string): string {
    return (SCALE_KEYS as readonly string[]).includes(raw) ? raw : "C";
}

/** `base_scale_notes` (commands/project.rs): the built-in notes of a normalized key. */
export function baseScaleNotes(key: string): number[] {
    return scaleNotesForKey(normalizeScaleKey(key))!;
}
