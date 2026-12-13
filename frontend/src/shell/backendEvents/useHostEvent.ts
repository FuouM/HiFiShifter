/**
 * The one way the app shell subscribes to a backend (host) event.
 * Survives React StrictMode's mount → unmount → mount: a subscription whose
 * `listen()` promise resolves after cleanup is released immediately, and the
 * handler is read through a ref so a new handler never re-subscribes.
 */
import { useEffect, useRef } from "react";
import type { HostEvent } from "../../services/pluginHost";
import { listen } from "../../services/hostEvents";

/**
 * Subscribes `handler` to `event` while mounted (and while `enabled`).
 * Listen failures (no Tauri / plugin host, e.g. plain browser builds) are ignored.
 */
export function useHostEvent<T>(
    event: string,
    handler: (event: HostEvent<T>) => void,
    enabled = true,
): void {
    const handlerRef = useRef(handler);
    useEffect(() => {
        handlerRef.current = handler;
    }, [handler]);

    useEffect(() => {
        if (!enabled) return;
        let cancelled = false;
        let unlisten: (() => void) | null = null;
        listen<T>(event, (payload) => {
            if (!cancelled) handlerRef.current(payload);
        })
            .then((off) => {
                // Cleanup may run before `listen` resolves: release right away.
                if (cancelled) off();
                else unlisten = off;
            })
            .catch(() => {
                // Safe no-op outside a host runtime.
            });
        return () => {
            cancelled = true;
            unlisten?.();
            unlisten = null;
        };
    }, [event, enabled]);
}
