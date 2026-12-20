// Mock transport: the dev-only fake backend (`src/dev/mockBackend.ts`, `?mock=1`).

import { frontendLog } from "../frontendLog";
import { reportFrontendError } from "../frontendErrorLog";
import { BackendInvokeError } from "./errors";
import { buildTauriArgs, type CommandName } from "./registry";
import type { Transport } from "./transport";

/** A fake command implementation; receives the call site's positional arguments. */
export type MockHandler = (...args: unknown[]) => unknown;

/** Fake implementations keyed by registered command name. */
export type MockHandlers = { [K in CommandName]?: MockHandler };

/** The object the transport calls into (a handler table, possibly behind a Proxy). */
export type MockApi = Record<string, MockHandler>;

let installed: MockApi | null = null;

/** Route every `invoke` through `api` (when no plugin host or Tauri is present). */
export function installMockTransport(api: MockApi): void {
    installed = api;
}

/** Undo `installMockTransport` (tests). */
export function uninstallMockTransport(): void {
    installed = null;
}

/**
 * The mock transport, or `null` when no mock is installed.
 *
 * Every call is checked against the registry first, exactly as the Tauri transport
 * would map it: a command the registry does not know fails here instead of being
 * answered by the mock's catch-all. That is what makes registry drift fail tests.
 */
export function mockTransport(): Transport | null {
    const api = installed;
    if (!api) return null;
    return {
        mode: "mock",
        async invoke<T>(method: string, args: unknown[]): Promise<T> {
            const mapped = buildTauriArgs(method, args);
            if (mapped && "__unwired" in mapped) {
                throw new BackendInvokeError({
                    mode: "mock",
                    method,
                    args,
                    cause: new Error(`Mock backend: command not in the registry: ${method}`),
                });
            }
            try {
                // Looked up per call: acceptance scripts swap single handlers at runtime.
                return (await api[method](...args)) as T;
            } catch (err) {
                frontendLog("error", "mock backend call failed", { method, args, err });
                reportFrontendError(`Invoke failed: ${method}`, err);
                const cause = err instanceof Error ? err : new Error(String(err));
                throw new BackendInvokeError({
                    mode: "mock",
                    method,
                    args,
                    cause,
                });
            }
        },
    };
}
