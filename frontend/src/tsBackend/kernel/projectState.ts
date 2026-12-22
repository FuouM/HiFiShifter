/**
 * Port of `ProjectState` (state/model/timeline.rs), `AppState::project_meta_payload` and the
 * project-record normalizers of `commands/project.rs`.
 */

import type {
    CustomScale,
    NotebookAsset,
    ProjectMetaPayload,
    UserStretchAlgorithm,
} from "../serde/kernelSchema.gen.ts";
import { baseScaleNotes } from "./scale.ts";

/** `ProjectState`: what the app knows about the open project besides its timeline. */
export interface ProjectState {
    name: string;
    path: string | null;
    dirty: boolean;
    recent: string[];
    notesMarkdown: string;
    notebookAssets: Record<string, NotebookAsset>;
    /** Undo section gate of notes edits (`seal_project_notes_history`). */
    notesHistorySealed: boolean;
    baseScale: string;
    useCustomScale: boolean;
    customScale: CustomScale | null;
    beatsPerBar: number;
    timeSignatureDenominator: number;
    gridSize: string;
    stretchAlgorithmOverride: UserStretchAlgorithm | null;
    hifiganMelStretchOverride: boolean | null;
    saveUndoHistory: boolean;
}

/** `ProjectState::default`. */
export function defaultProjectState(): ProjectState {
    return {
        name: "Untitled",
        path: null,
        dirty: false,
        recent: [],
        notesMarkdown: "",
        notebookAssets: {},
        notesHistorySealed: false,
        baseScale: "C",
        useCustomScale: false,
        customScale: null,
        beatsPerBar: 4,
        timeSignatureDenominator: 4,
        gridSize: "1/4",
        stretchAlgorithmOverride: null,
        hifiganMelStretchOverride: null,
        saveUndoHistory: false,
    };
}

/** `AppState::project_meta_payload`. */
export function projectMetaPayload(p: ProjectState): ProjectMetaPayload {
    return {
        name: p.name,
        path: p.path,
        dirty: p.dirty,
        recent: [...p.recent],
        notes_markdown: p.notesMarkdown,
        base_scale: p.baseScale,
        use_custom_scale: p.useCustomScale,
        custom_scale: p.customScale !== null ? structuredClone(p.customScale) : null,
        beats_per_bar: p.beatsPerBar,
        time_signature_denominator: p.timeSignatureDenominator,
        grid_size: p.gridSize,
        stretch_algorithm_override: p.stretchAlgorithmOverride,
        hifigan_mel_stretch_override: p.hifiganMelStretchOverride,
        save_undo_history: p.saveUndoHistory,
    };
}

/** `CustomScale::normalized`: pitch classes deduplicated and sorted; names trimmed. */
export function normalizedCustomScale(s: CustomScale): CustomScale {
    let notes = [...new Set(s.notes.map((n) => n % 12))].sort((a, b) => a - b);
    if (notes.length === 0) notes = [0, 2, 4, 5, 7, 9, 11];
    return {
        id: s.id.trim().length === 0 ? "custom" : s.id.trim(),
        name: s.name.trim().length === 0 ? "Custom Scale" : s.name.trim(),
        notes,
    };
}

/** `effective_scale_notes` (commands/project.rs). */
export function effectiveScaleNotes(
    baseScale: string,
    useCustomScale: boolean,
    customScale: CustomScale | null,
): number[] {
    if (useCustomScale && customScale !== null) {
        const normalized = normalizedCustomScale(customScale);
        if (normalized.notes.length > 0) return normalized.notes;
    }
    return baseScaleNotes(baseScale);
}

/** `normalize_beats_per_bar`. */
export function normalizeBeatsPerBar(raw: number): number {
    return Math.min(Math.max(raw, 1), 32);
}

/** The denominators a project may use (`1 | 2 | 4 | 8 | 16 | 32`). */
export function isValidDenominator(d: number): boolean {
    return [1, 2, 4, 8, 16, 32].includes(d);
}

const GRID_SIZES = new Set(
    ["1", "2", "4", "8", "16", "32", "64"].flatMap((d) => [`1/${d}`, `1/${d}d`, `1/${d}t`]),
);

/** `TimelineSnapSettings::normalize_grid_size`: the 21 grid values, else `1/4`. */
export function normalizeGridSize(raw: string): string {
    return GRID_SIZES.has(raw) ? raw : "1/4";
}
