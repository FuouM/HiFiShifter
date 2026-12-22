// @vitest-environment jsdom
import { StrictMode, act } from "react";
import { createRoot } from "react-dom/client";
import { expect, test, vi } from "vitest";

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const host = vi.hoisted(() => ({
    live: 0,
    handlers: new Set<(event: { payload: unknown }) => void>(),
    pending: [] as Array<() => void>,
}));

// `listen` resolves only when the test says so: cleanup can run first.
vi.mock("../../services/hostEvents", () => ({
    listen: vi.fn(
        (_event: string, handler: (event: { payload: unknown }) => void) =>
            new Promise<() => void>((resolve) => {
                host.pending.push(() => {
                    host.live += 1;
                    host.handlers.add(handler);
                    resolve(() => {
                        host.live -= 1;
                        host.handlers.delete(handler);
                    });
                });
            }),
    ),
}));

import { useHostEvent } from "./useHostEvent";

function Probe({ onEvent }: { onEvent: (payload: unknown) => void }) {
    useHostEvent<unknown>("evt", (event) => onEvent(event.payload));
    return null;
}

async function resolvePending() {
    await act(async () => {
        for (const resolve of host.pending.splice(0)) resolve();
    });
}

test("StrictMode remount keeps exactly one live subscription; unmount releases it", async () => {
    const root = createRoot(document.createElement("div"));
    const first = vi.fn();
    await act(async () => {
        root.render(
            <StrictMode>
                <Probe onEvent={first} />
            </StrictMode>,
        );
    });
    // Both StrictMode passes called `listen`; neither resolved before cleanup.
    expect(host.pending).toHaveLength(2);
    await resolvePending();
    expect(host.live).toBe(1);

    // A new handler is used without re-subscribing.
    const second = vi.fn();
    await act(async () => {
        root.render(
            <StrictMode>
                <Probe onEvent={second} />
            </StrictMode>,
        );
    });
    expect(host.pending).toHaveLength(0);
    for (const handler of host.handlers) handler({ payload: 7 });
    expect(first).not.toHaveBeenCalled();
    expect(second).toHaveBeenCalledWith(7);

    await act(async () => root.unmount());
    expect(host.live).toBe(0);
});
