/**
 * Test helpers for the session-derived state slices.
 *
 * Reducer tests describe session state as one flat object (`SessionFixture`): every
 * session-derived slice merged (plus the persisted preference fields of `fileBrowser`),
 * which works because their field names are unique. The helpers split such an object into
 * root-state slices, run the real app reducer (slice reducers plus the session
 * coordinator), and flatten the result again.
 */
import { configureStore, createNextState, type UnknownAction } from "@reduxjs/toolkit";
import { appReducer } from "../app/rootReducer";
import type { RootState } from "../app/store";
import type { SessionDrafts } from "../features/session/coordinator";
import type { DocumentState } from "../features/session/slices/documentSlice";
import type { SelectionState } from "../features/session/slices/selectionSlice";
import type { TransportState } from "../features/session/slices/transportSlice";
import type { EditPipelineState } from "../features/session/slices/editPipelineSlice";
import type { JobsState } from "../features/session/slices/jobsSlice";
import type { PresetsState } from "../features/session/slices/presetsSlice";
import type { TimelinePrefsState } from "../features/session/slices/timelinePrefsSlice";
import type { ParamEditorPrefsState } from "../features/session/slices/paramEditorPrefsSlice";
import type { AppPrefsState } from "../features/session/slices/appPrefsSlice";
import type { FileBrowserState } from "../features/fileBrowser/fileBrowserSlice";

/** The persisted preference fields of the `fileBrowser` slice (the rest is browsing state). */
const FILE_BROWSER_FIELDS = [
    "fileBrowserView",
    "fileBrowserFavorites",
    "folderImportOptions",
] as const;

/** Every session-derived slice, flattened. */
export type SessionFixture = DocumentState &
    SelectionState &
    TransportState &
    EditPipelineState &
    JobsState &
    PresetsState &
    TimelinePrefsState &
    ParamEditorPrefsState &
    AppPrefsState &
    Pick<FileBrowserState, (typeof FILE_BROWSER_FIELDS)[number]>;

const SESSION_SLICES = [
    "document",
    "selection",
    "transport",
    "editPipeline",
    "jobs",
    "presets",
    "timelinePrefs",
    "paramEditorPrefs",
    "appPrefs",
] as const;
type SessionSliceKey = (typeof SESSION_SLICES)[number] | "fileBrowser";

/** The fields each slice contributes to the fixture; `null` = all of them. */
function fixtureFields(key: SessionSliceKey): readonly string[] | null {
    return key === "fileBrowser" ? FILE_BROWSER_FIELDS : null;
}

const FIXTURE_SLICES: readonly SessionSliceKey[] = [...SESSION_SLICES, "fileBrowser"];

/** Optional fields that the initial state leaves out, with the slice that owns them. */
const OPTIONAL_FIELD_OWNERS: Record<string, SessionSliceKey> = {
    error: "jobs",
    lastResult: "jobs",
    lastParamsRevision: "editPipeline",
};

/** A fresh initial root state (plugin-mode aware: read at call time). */
export function initialRootState(): RootState {
    return appReducer(undefined, { type: "@@test/init" });
}

function sliceFixtureFields(root: Pick<RootState, SessionSliceKey>, key: SessionSliceKey) {
    const slice = root[key];
    const fields = fixtureFields(key);
    return fields
        ? Object.fromEntries(Object.entries(slice).filter(([field]) => fields.includes(field)))
        : slice;
}

/** Flattens the session-derived slices of `root`. */
export function sessionFixtureOf(root: Pick<RootState, SessionSliceKey>): SessionFixture {
    return Object.assign(
        {},
        ...FIXTURE_SLICES.map((key) => sliceFixtureFields(root, key)),
    ) as SessionFixture;
}

/** The initial session state, flattened. */
export function initialSessionFixture(): SessionFixture {
    return sessionFixtureOf(initialRootState());
}

function ownerOf(field: string, base: RootState): SessionSliceKey {
    const owner =
        FIXTURE_SLICES.find((key) =>
            (fixtureFields(key) ?? Object.keys(base[key])).includes(field),
        ) ?? OPTIONAL_FIELD_OWNERS[field];
    if (!owner) throw new Error(`sessionFixture: no slice owns field "${field}"`);
    return owner;
}

/**
 * Builds a root state whose session-derived slices hold `fixture`'s fields. Fields the
 * fixture leaves out keep their value from `base` (the initial state by default).
 */
export function rootStateOf(
    fixture: Partial<SessionFixture>,
    base: RootState = initialRootState(),
): RootState {
    const slices = Object.fromEntries(
        FIXTURE_SLICES.map((key) => [key, { ...base[key] }]),
    ) as unknown as Record<SessionSliceKey, Record<string, unknown>>;
    for (const [field, value] of Object.entries(fixture)) {
        slices[ownerOf(field, base)][field] = value;
    }
    return { ...base, ...(slices as unknown as Pick<RootState, SessionSliceKey>) };
}

/**
 * Runs `action` through the app reducer on `fixture` and returns the flattened result.
 * Returns `fixture` itself when no session-derived slice changed.
 */
export function reduceSession(
    fixture: SessionFixture | undefined,
    action: UnknownAction,
): SessionFixture {
    const root = fixture ? rootStateOf(fixture) : initialRootState();
    const next = appReducer(root, action);
    const unchanged = FIXTURE_SLICES.every((key) => next[key] === root[key]);
    if (fixture && unchanged) return fixture;
    return sessionFixtureOf(next);
}

/**
 * Runs `recipe` on drafts of `fixture`'s slices, the way a coordinator case would, and
 * returns the flattened result. For tests that call reducer helpers directly.
 */
export function produceSession(
    fixture: SessionFixture,
    recipe: (drafts: SessionDrafts) => void,
): SessionFixture {
    return sessionFixtureOf(createNextState(rootStateOf(fixture), (root) => recipe(root)));
}

/** A store on the app reducer, optionally preloaded with `fixture`, without dev checks. */
export function createSessionTestStore(fixture?: Partial<SessionFixture>) {
    return configureStore({
        reducer: appReducer,
        preloadedState: fixture ? rootStateOf(fixture) : undefined,
        middleware: (getDefault) => getDefault({ serializableCheck: false, immutableCheck: false }),
    });
}
