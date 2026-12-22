/**
 * Port of `state::new_id`: `{prefix}_{uuid v4 without dashes}`.
 *
 * The generator is swappable so tests can make ids deterministic.
 */

let generate = (): string => crypto.randomUUID().replace(/-/g, "");

export function newId(prefix: string): string {
    return `${prefix}_${generate()}`;
}

/** Replaces the random part (tests). Returns a function that restores the previous one. */
export function setIdGenerator(next: () => string): () => void {
    const previous = generate;
    generate = next;
    return () => {
        generate = previous;
    };
}

/** `Uuid::new_v4().to_string()`: the dashed form (clip group ids). */
export function newUuid(): string {
    const hex = generate();
    return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20, 32)}`;
}
