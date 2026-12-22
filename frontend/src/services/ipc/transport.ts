// The transport seam: one object per backend that can carry a registered command.

import type { InvokeMode } from "./errors";

/**
 * A backend the frontend can talk to. `invoke` receives the call site's positional
 * arguments; each transport maps them through the registry the way its backend
 * expects (named for Tauri and the plugin bridge, positional for the mock).
 */
export interface Transport {
    readonly mode: InvokeMode;
    invoke<T>(method: string, args: unknown[]): Promise<T>;
}
