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
