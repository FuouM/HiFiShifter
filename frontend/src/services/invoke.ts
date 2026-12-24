// The one entry point for backend calls.
//
// Commands and their argument mapping live in `ipc/registry.ts`; each backend is a
// transport (`ipc/transport.*.ts`): the plugin's WebView2 bridge, Tauri, or the dev
// mock, plus the TypeScript port of the backend (`src/tsBackend`) when it is installed.

import { BackendInvokeError } from "./ipc/errors";
import type { CommandName } from "./ipc/registry";
import type { Transport } from "./ipc/transport";
import { mockTransport } from "./ipc/transport.mock";
import { pluginTransport } from "./ipc/transport.plugin";
import { tauriTransport } from "./ipc/transport.tauri";
import { installedTsBackend, tsBackendTransport } from "./ipc/transport.tsBackend";

export {
    BackendInvokeError,
    backendDetail,
    invokeErrorCode,
    invokeErrorKind,
    type InvokeMode,
} from "./ipc/errors";
export { buildTauriArgs, type BuildArgsResult, type CommandName } from "./ipc/registry";

/**
 * The transport for this page: plugin bridge, then an installed TS backend, then Tauri, then
 * an installed mock. The TS backend comes before Tauri so that, once installed, it answers
 * inside the Tauri app too.
 */
export function activeTransport(): Transport | null {
    return pluginTransport() ?? tsBackendTransport() ?? tauriTransport() ?? mockTransport();
}

/**
 * Whether the active backend answers `method` at all. Only the TS backend leaves commands out
 * (not ported yet, or out of its scope like MCP); UI whose commands are missing can hide itself.
 */
export function backendHandles(method: CommandName): boolean {
    const transport = activeTransport();
    return transport?.mode !== "ts" || installedTsBackend()!.handles(method);
}

/**
 * Send a registered command with the call site's positional arguments.
 *
 * Without any backend (a plain browser without `?mock=1`) this rejects at once.
 */
export async function invoke<T>(method: CommandName, ...args: unknown[]): Promise<T> {
    const transport = activeTransport();
    if (!transport) {
        throw new BackendInvokeError({
            mode: "none",
            method,
            args,
            cause: new Error("No backend available"),
        });
    }
    return transport.invoke<T>(method, args);
}
