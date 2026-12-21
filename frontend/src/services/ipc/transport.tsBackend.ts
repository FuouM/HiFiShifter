// TS backend transport: the backend ported to TypeScript (`src/tsBackend`), running in the
// page. Installed explicitly (like the mock); while it isn't, nothing changes. This module
// only holds the installed backend, so the port is not part of the bundle until something
// installs it.

import { frontendLog } from "../frontendLog";
import { reportFrontendError } from "../frontendErrorLog";
import { BackendInvokeError } from "./errors";
import { buildTauriArgs } from "./registry";
import type { Transport } from "./transport";

/** What the transport needs from the TS backend (`tsBackend/session/backend.ts`). */
export interface TsBackend {
    /** Whether the port answers `command` yet. */
    handles(command: string): boolean;
    /** Runs `command` with the named arguments the registry built for Tauri. */
    invoke(command: string, args: Record<string, unknown> | undefined): Promise<unknown>;
    /** Subscribes to a backend → UI event; returns the unsubscribe function. */
    listen(event: string, handler: (payload: unknown) => void): () => void;
}

let installed: TsBackend | null = null;

/** Route `invoke` and backend events through `backend`. */
export function installTsBackend(backend: TsBackend): void {
    installed = backend;
}

/** Undo `installTsBackend` (tests). */
export function uninstallTsBackend(): void {
    installed = null;
}

/** The installed TS backend, if any (for the event bridge). */
export function installedTsBackend(): TsBackend | null {
    return installed;
}

/**
 * The TS backend transport, or `null` when none is installed.
 *
 * Arguments are mapped through the registry exactly as for Tauri, so each handler reads the
 * named arguments the Rust command of the same name receives. A command the registry does
 * not know, or one the port does not answer yet, fails here instead of being guessed.
 */
export function tsBackendTransport(): Transport | null {
    const backend = installed;
    if (!backend) return null;
    return {
        mode: "ts",
        async invoke<T>(method: string, args: unknown[]): Promise<T> {
            const mapped = buildTauriArgs(method, args);
            const fail = (cause: Error): never => {
                throw new BackendInvokeError({ mode: "ts", method, args, cause });
            };
            if (mapped && "__unwired" in mapped) {
                return fail(new Error(`TS backend: command not in the registry: ${method}`));
            }
            if (!backend.handles(method)) {
                return fail(new Error(`TS backend: command not ported yet: ${method}`));
            }
            try {
                return (await backend.invoke(method, mapped)) as T;
            } catch (err) {
                frontendLog("error", "TS backend call failed", { method, args, err });
                reportFrontendError(`Invoke failed: ${method}`, err);
                return fail(err instanceof Error ? err : new Error(String(err)));
            }
        },
    };
}
