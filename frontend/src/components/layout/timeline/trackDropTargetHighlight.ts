/**
 * Timeline · target track drop highlight (independent store): which tracks the pointer is over during a cross-track drag with an origin-snap hit.
 * Rule: row semantics, separate from `snapHighlight`; no tone, it only means "snap locked".
 * Design notes: docs/frontend/components/layout/timeline/trackDropTargetHighlight.md
 */

export interface TrackDropTargetSnapshot {
    readonly rev: number;
    readonly trackIds: readonly string[];
}

const EMPTY_SNAPSHOT: TrackDropTargetSnapshot = {
    rev: 0,
    trackIds: [],
};

let snapshot: TrackDropTargetSnapshot = EMPTY_SNAPSHOT;
const listeners = new Set<() => void>();

function normalizeTrackIds(trackIds: readonly string[]): string[] {
    const unique = new Set<string>();
    for (const trackId of trackIds) {
        if (typeof trackId === "string" && trackId.length > 0) unique.add(trackId);
    }
    return [...unique].sort();
}

function commit(next: TrackDropTargetSnapshot): void {
    snapshot = next;
    for (const listener of listeners) listener();
}

function sameIds(a: readonly string[], b: readonly string[]): boolean {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i += 1) if (a[i] !== b[i]) return false;
    return true;
}

/** Publish the tracks currently under the dragged clip group (snap engaged only). */
export function publishTrackDropTarget(input: { readonly trackIds: readonly string[] }): void {
    const trackIds = normalizeTrackIds(input.trackIds);
    if (trackIds.length === 0) {
        clearTrackDropTarget();
        return;
    }
    if (sameIds(snapshot.trackIds, trackIds)) return;
    commit({ rev: snapshot.rev + 1, trackIds });
}

/** Clear the ring. Idempotent: a second clear does not notify subscribers. */
export function clearTrackDropTarget(): void {
    if (snapshot.trackIds.length === 0) return;
    commit({ rev: snapshot.rev + 1, trackIds: [] });
}

export function getTrackDropTargetSnapshot(): TrackDropTargetSnapshot {
    return snapshot;
}

export function subscribeTrackDropTarget(listener: () => void): () => void {
    listeners.add(listener);
    return () => {
        listeners.delete(listener);
    };
}
