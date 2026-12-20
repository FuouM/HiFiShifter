// Tauri transport: the standalone app's `window.__TAURI__` core invoke (named args).

import { frontendLog } from "../frontendLog";
import { reportFrontendError } from "../frontendErrorLog";
import { BackendInvokeError } from "./errors";
import { buildTauriArgs } from "./registry";
import type { Transport } from "./transport";

type TauriInvoke = <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;

declare global {
    interface Window {
        __TAURI__?: {
            core?: {
                invoke?: TauriInvoke;
            };
            invoke?: TauriInvoke;
        };
    }
}

/** The raw Tauri invoke function, or `null` outside the Tauri app. */
export function getTauriInvoke(): TauriInvoke | null {
    const tauriInvoke = window.__TAURI__?.core?.invoke ?? window.__TAURI__?.invoke;
    if (typeof tauriInvoke !== "function") return null;
    return tauriInvoke;
}

/** The Tauri transport, or `null` outside the Tauri app. */
export function tauriTransport(): Transport | null {
    const tauriInvoke = getTauriInvoke();
    if (!tauriInvoke) return null;
    return {
        mode: "tauri",
        async invoke<T>(method: string, args: unknown[]): Promise<T> {
            const invokeArgs = buildTauriArgs(method, args);
            if (invokeArgs && "__unwired" in invokeArgs) {
                if (args.length > 0) {
                    throw new Error(
                        `Tauri backend: method not wired yet: ${method} (args: ${args.length})`,
                    );
                }
                try {
                    return await tauriInvoke<T>(method);
                } catch (err) {
                    frontendLog("error", "Tauri invoke failed", { method, err });
                    reportFrontendError(`Invoke failed: ${method}`, err);
                    const cause = err instanceof Error ? err : new Error(String(err));
                    throw new BackendInvokeError({
                        mode: "tauri",
                        method,
                        cause,
                    });
                }
            }

            try {
                return await tauriInvoke<T>(method, invokeArgs);
            } catch (err) {
                frontendLog("error", "Tauri invoke failed", { method, invokeArgs, err });
                reportFrontendError(`Invoke failed: ${method}`, err);
                const cause = err instanceof Error ? err : new Error(String(err));
                throw new BackendInvokeError({
                    mode: "tauri",
                    method,
                    args: invokeArgs,
                    cause,
                });
            }
        },
    };
}
