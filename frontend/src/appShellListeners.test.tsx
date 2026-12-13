// @vitest-environment jsdom
/**
 * App shell host-event listeners: one live subscription per event, all released
 * on unmount.
 *
 * Fork-only safety net (refactor plan, Phase 0.3). Phase 2 moves the listener
 * effects out of `AppInner` into separate hooks; a moved effect that subscribes
 * twice or loses its cleanup shows up here, not in a unit test of the hook.
 *
 * The shell mounts against the dev mock backend under `StrictMode`, so every
 * effect runs mount → unmount → mount. A listener must release a subscription
 * whose `listen` resolves after cleanup and still hold exactly one after the
 * remount (see `shell/backendEvents/useHostEvent.ts`). The overlap while the
 * first `listen` is pending is expected, so only the settled count is checked.
 * `EXPECTED_EVENTS` only lists events that must be present, so a new upstream
 * listener does not break the test.
 */
import { StrictMode, act } from "react";
import { createRoot } from "react-dom/client";
import { Provider } from "react-redux";
import { expect, test, vi } from "vitest";

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

// jsdom has no ResizeObserver; Radix scroll areas construct one during layout.
class ResizeObserverStub {
    observe(): void {}
    unobserve(): void {}
    disconnect(): void {}
}
if (!("ResizeObserver" in globalThis)) {
    Object.assign(globalThis, { ResizeObserver: ResizeObserverStub });
}

const subs = vi.hoisted(() => ({
    live: new Map<string, number>(),
}));

vi.mock("./services/hostEvents", () => ({
    listen: vi.fn(async (event: string) => {
        subs.live.set(event, (subs.live.get(event) ?? 0) + 1);
        let released = false;
        return () => {
            if (released) return;
            released = true;
            subs.live.set(event, (subs.live.get(event) ?? 1) - 1);
        };
    }),
    emit: vi.fn(async () => {}),
}));

import App from "./App";
import { store } from "./app/store";
import { installMockBackend } from "./dev/mockBackend";
import { I18nProvider } from "./i18n/I18nProvider";
import { AppThemeProvider } from "./theme/AppThemeProvider";

/** Listeners `AppInner` subscribes in the standalone (non-plugin) shell at 3aeefb13. */
const EXPECTED_EVENTS = [
    "clip_formant_status",
    "clip_pitch_data",
    "clip_syllables_updated",
    "history_state",
    "hs:external-project-open",
    "hs:log-settings-changed",
    "hs:window-event",
    "pitch_orig_analysis_progress",
    "pitch_orig_analysis_started",
    "pitch_orig_updated",
    "recording-meter",
    "stretch_progress",
];

/** Lets dynamic imports and awaited `listen` calls inside effects settle. */
async function settle(ms: number): Promise<void> {
    // Executor form: the project's TS lib predates `Promise.withResolvers` (ES2024).
    await act(() => new Promise<void>((resolve) => setTimeout(resolve, ms)));
}

test("each host event has one live subscription and none survive unmount", async () => {
    installMockBackend();
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);

    await act(async () => {
        root.render(
            <StrictMode>
                <Provider store={store}>
                    <I18nProvider>
                        <AppThemeProvider>
                            <App />
                        </AppThemeProvider>
                    </I18nProvider>
                </Provider>
            </StrictMode>,
        );
    });
    await settle(300);

    const live = (event: string) => subs.live.get(event) ?? 0;
    expect(EXPECTED_EVENTS.filter((event) => live(event) !== 1)).toEqual([]);
    // No event (expected or not) keeps a duplicate subscription after settle.
    expect([...subs.live].filter(([, count]) => count > 1)).toEqual([]);

    await act(async () => root.unmount());
    await settle(50);

    expect([...subs.live].filter(([, count]) => count !== 0)).toEqual([]);
});
