/**
 * Test helpers for the session-derived state slices.
 *
 * Reducer tests describe session state as one flat object (`SessionFixture`): every
 * session-derived slice merged, which works because their field names are unique. The
 * helpers split such an object into root-state slices, run the real app reducer (slice
 * reducers plus the session coordinator), and flatten the result again.
 */
import { configureStore, createNextState, type UnknownAction } from "@reduxjs/toolkit";
import { appReducer } from "../app/rootReducer";
import type { RootState } from "../app/store";
import type { SessionDrafts } from "../features/session/coordinator";
import type { SessionState } from "../features/session/sessionSlice/types";
import type { JobsState } from "../features/session/slices/jobsSlice";
import type { PresetsState } from "../features/session/slices/presetsSlice";

/** Every session-derived slice, flattened. */
export type SessionFixture = SessionState & JobsState & PresetsState;

const SESSION_SLICES = ["session", "jobs", "presets"] as const;
type SessionSliceKey = (typeof SESSION_SLICES)[number];

/** Optional fields that the initial state leaves out, with the slice that owns them. */
const OPTIONAL_FIELD_OWNERS: Record<string, SessionSliceKey> = {
    error: "jobs",
    lastResult: "jobs",
};

/** A fresh initial root state (plugin-mode aware: read at call time). */
export function initialRootState(): RootState {
    return appReducer(undefined, { type: "@@test/init" });
}

/** Flattens the session-derived slices of `root`. */
export function sessionFixtureOf(root: Pick<RootState, SessionSliceKey>): SessionFixture {
    return Object.assign({}, ...SESSION_SLICES.map((key) => root[key])) as SessionFixture;
}

/** The initial session state, flattened. */
export function initialSessionFixture(): SessionFixture {
    return sessionFixtureOf(initialRootState());
}

function ownerOf(field: string, base: RootState): SessionSliceKey {
    const owner =
        SESSION_SLICES.find((key) => Object.hasOwn(base[key], field)) ??
        OPTIONAL_FIELD_OWNERS[field];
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
    const slices: Record<SessionSliceKey, Record<string, unknown>> = {
        session: { ...base.session },
        jobs: { ...base.jobs },
        presets: { ...base.presets },
    };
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
    if (fixture && SESSION_SLICES.every((key) => next[key] === root[key])) return fixture;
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
