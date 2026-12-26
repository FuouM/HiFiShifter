/**
 * Port of the undo history: `state/model/history.rs` (records, depths, selection restore) and
 * `editor/history.rs` (`checkpoint`, `jump`). One linear chain of states plus the current
 * position; undo, redo and "jump to step N" share one entry.
 */

import type { TimelineState } from "../serde/kernelSchema.gen.ts";

/** `MAX_UNDO_HISTORY`. */
export const MAX_UNDO_HISTORY = 100;

/** `ParamSelectionStep`: an edge-stretch selection, `[startFrame, frameCount]` pairs (f32). */
export interface ParamSelectionStep {
    before: Array<[number, number]>;
    after: Array<[number, number]>;
}

/** `HistorySource`: who produced a step. Commands of the TS backend are all human edits. */
export type HistorySource = "human" | "agent" | "import";

/** `HistoryRecord`. */
export interface HistoryRecord {
    /** Operation key; `null` = the initial state row. */
    label: string | null;
    atMs: number;
    /** `null` only at the current position (the live timeline, filled on leaving it). */
    state: TimelineState | null;
    notesMarkdown: string | null;
    paramSelection: ParamSelectionStep | null;
    source: HistorySource;
    /** Display detail that is not a localization key (e.g. an MCP edit label). */
    detailLabel: string | null;
}

/** `TimelineHistory`. */
export interface TimelineHistory {
    records: HistoryRecord[];
    position: number;
    startedAtMs: number;
}

/** `HistoryJumpIntent`: which side of a selection snapshot to bring back. */
export type HistoryJumpIntent = "undo" | "redo" | "jump";

export function emptyHistory(): TimelineHistory {
    return { records: [], position: 0, startedAtMs: 0 };
}

/** `history_depths_of`: (undoable steps, redoable steps). */
export function historyDepths(h: TimelineHistory): [number, number] {
    return [h.position, Math.max(0, Math.max(0, h.records.length - 1) - h.position)];
}

/** `param_selection_restore_for`. `null` = leave the selection alone. */
export function paramSelectionRestoreFor(
    h: TimelineHistory,
    target: number,
    intent: HistoryJumpIntent,
): Array<[number, number]> | null {
    const stepAt = (position: number) => h.records[position]?.paramSelection ?? null;
    const copy = (r: Array<[number, number]>) => r.map(([a, b]) => [a, b] as [number, number]);
    switch (intent) {
        case "undo": {
            const s = stepAt(target + 1);
            return s ? copy(s.before) : null;
        }
        case "redo": {
            const s = stepAt(target);
            return s ? copy(s.after) : null;
        }
        case "jump": {
            const own = stepAt(target);
            if (own) return copy(own.after);
            const next = stepAt(target + 1);
            return next ? copy(next.before) : null;
        }
    }
}

const snapshotOf = (tl: TimelineState): TimelineState => structuredClone(tl);

/**
 * `checkpoint` / `checkpoint_with_source`: records the pre-operation state, drops the redo branch, appends the new step
 * and keeps the 100-step cap. `notes` is read only when a record needs it. Returns how many
 * records were evicted from the head.
 */
export function checkpoint(
    h: TimelineHistory,
    snapshot: TimelineState,
    label: string,
    notes: () => string | null,
    nowMs: number,
    source: HistorySource = "human",
    detailLabel: string | null = null,
): number {
    if (h.startedAtMs === 0) h.startedAtMs = nowMs;
    if (h.records.length === 0) {
        h.records.push({
            label: null,
            atMs: h.startedAtMs,
            state: snapshotOf(snapshot),
            notesMarkdown: notes(),
            paramSelection: null,
            source: "human",
            detailLabel: null,
        });
        h.position = 0;
    } else {
        const position = h.position;
        h.records.length = Math.min(h.records.length, position + 1);
        const current = h.records[position];
        if (current) {
            current.state = snapshotOf(snapshot);
            if (current.notesMarkdown === null) current.notesMarkdown = notes();
            current.paramSelection = null;
        }
    }
    h.records.push({
        label,
        atMs: nowMs,
        state: null,
        notesMarkdown: null,
        paramSelection: null,
        source,
        detailLabel,
    });
    h.position = h.records.length - 1;
    let evicted = 0;
    while (h.records.length > MAX_UNDO_HISTORY + 1) {
        h.records.shift();
        h.position = Math.max(0, h.position - 1);
        evicted += 1;
    }
    return evicted;
}

export interface JumpResult {
    state: TimelineState;
    notes: string | null;
    selection: Array<[number, number]> | null;
}

/** `jump`: the pure part of a history jump; `null` when out of range or not moving. */
export function jump(
    h: TimelineHistory,
    current: TimelineState,
    target: number,
    intent: HistoryJumpIntent,
    notes: string | null,
): JumpResult | null {
    if (target >= h.records.length || target === h.position) return null;
    const record = h.records[h.position];
    if (record) {
        record.state = snapshotOf(current);
        if (record.notesMarkdown === null) record.notesMarkdown = notes;
    }
    const targetRecord = h.records[target];
    if (!targetRecord || targetRecord.state === null) return null;
    const next = snapshotOf(targetRecord.state);
    h.position = target;
    return {
        state: next,
        notes: targetRecord.notesMarkdown,
        selection: paramSelectionRestoreFor(h, target, intent),
    };
}

/** `history_state_json`: the `history_state` event / `get_history_state` reply. */
export function historyStateJson(h: TimelineHistory, nowMs: number): HistoryStatePayload {
    const [undoDepth, redoDepth] = historyDepths(h);
    const startedAtMs = h.startedAtMs === 0 ? nowMs : h.startedAtMs;
    const records =
        h.records.length === 0
            ? [{ label: null, atMs: startedAtMs, source: "human" as const, detailLabel: null }]
            : h.records.map((r) => ({
                  label: r.label,
                  atMs: r.atMs,
                  source: r.source,
                  detailLabel: r.detailLabel,
              }));
    const fromAgent = (position: number) => h.records[position]?.source === "agent";
    return {
        ok: true,
        position: h.position,
        undoDepth,
        redoDepth,
        canUndoAgent: fromAgent(h.position - 1),
        canRedoAgent: fromAgent(h.position + 1),
        scope: "session",
        records,
    };
}

export interface HistoryStatePayload {
    ok: true;
    position: number;
    undoDepth: number;
    redoDepth: number;
    /** Whether the previous / next record was made by the agent. */
    canUndoAgent: boolean;
    canRedoAgent: boolean;
    scope: "session";
    records: Array<{
        label: string | null;
        atMs: number;
        source: HistorySource;
        detailLabel: string | null;
    }>;
}
