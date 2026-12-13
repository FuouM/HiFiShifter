import { createSelector } from "@reduxjs/toolkit";
import type { SessionState } from "../sessionSlice/types";
import type { JobsState } from "../slices/jobsSlice";
import type { PresetsState } from "../slices/presetsSlice";
import type { TimelinePrefsState } from "../slices/timelinePrefsSlice";
import type { ParamEditorPrefsState } from "../slices/paramEditorPrefsSlice";
import type { AppPrefsState } from "../slices/appPrefsSlice";
import type { FileBrowserState } from "../../fileBrowser/fileBrowserSlice";
import type { SelectionState } from "../slices/selectionSlice";
import type { TransportState } from "../slices/transportSlice";

/**
 * The part of the root state that session selectors read. `RootState` satisfies it;
 * thunks cast their untyped `getState()` to it.
 */
export interface SessionRoot {
    session: SessionState;
    jobs: JobsState;
    presets: PresetsState;
    timelinePrefs: TimelinePrefsState;
    paramEditorPrefs: ParamEditorPrefsState;
    appPrefs: AppPrefsState;
    fileBrowser: FileBrowserState;
    selection: SelectionState;
    transport: TransportState;
}

type FieldSelectors = Record<string, (state: SessionRoot) => unknown>;

/** The object a field bundle selector returns: one entry per field selector. */
export type FieldBundle<S extends FieldSelectors> = { [K in keyof S]: ReturnType<S[K]> };

/**
 * Builds a memoized selector that returns `{ key: selector(state) }` for each entry.
 * The result keeps its identity until one of the fields changes, so consumers that
 * need several session fields at once can subscribe to exactly those fields.
 */
export function createFieldBundleSelector<S extends FieldSelectors>(
    selectors: S,
): (state: SessionRoot) => FieldBundle<S> {
    const keys = Object.keys(selectors) as Array<keyof S>;
    const inputs: Array<(state: SessionRoot) => unknown> = keys.map((key) => selectors[key]);
    return createSelector(inputs, (...values: unknown[]) => {
        const bundle = {} as Record<keyof S, unknown>;
        keys.forEach((key, index) => {
            bundle[key] = values[index];
        });
        return bundle as FieldBundle<S>;
    });
}
