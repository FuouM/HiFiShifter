// @vitest-environment jsdom
// The TS backend is one more transport on the command registry: positional arguments go
// through the same mapping as for Tauri, events reach `hostEvents.listen`, and it only
// answers registered commands.
import { afterEach, describe, expect, it } from "vitest";

import { memoryFs } from "../../tsBackend/kernel/memoryFs";
import { createTsBackend } from "../../tsBackend/session/backend";
import { COMMAND_HANDLERS } from "../../tsBackend/session/commands";
import { listen } from "../hostEvents";
import { activeTransport, invoke } from "../invoke";
import { BackendInvokeError } from "./errors";
import { isCommandName } from "./registry";
import { installTsBackend, tsBackendTransport, uninstallTsBackend } from "./transport.tsBackend";

const backend = () => createTsBackend({ fs: memoryFs({ flavor: "posix", cwd: "/" }) });

afterEach(() => {
    uninstallTsBackend();
});

describe("TS backend transport", () => {
    it("is absent until a backend is installed", () => {
        expect(tsBackendTransport()).toBeNull();
    });

    it("answers through invoke() once installed", async () => {
        installTsBackend(backend());
        expect(activeTransport()?.mode).toBe("ts");
        const state = await invoke<{ ok: boolean; tracks: unknown[] }>("get_timeline_state");
        expect(state.ok).toBe(true);
        expect(state.tracks.length).toBe(1);
    });

    it("maps positional arguments the way Tauri receives them", async () => {
        installTsBackend(backend());
        await invoke("set_project_notes", "hello");
        const meta = await invoke<{ notes_markdown: string; dirty: boolean }>("get_project_meta");
        expect(meta.notes_markdown).toBe("hello");
        expect(meta.dirty).toBe(true);
    });

    it("delivers backend events to hostEvents.listen", async () => {
        installTsBackend(backend());
        const seen: unknown[] = [];
        const off = await listen<{ undoDepth: number }>("history_state", (e) =>
            seen.push(e.payload.undoDepth),
        );
        await invoke("set_project_notes", "a");
        off();
        await invoke("seal_project_notes_history");
        await invoke("set_project_notes", "b");
        expect(seen).toEqual([1, 1]);
    });

    it("fails clearly for a command it does not answer yet", async () => {
        installTsBackend(backend());
        const call = invoke("analyze_clip_silence", [["clip"], {}]);
        await expect(call).rejects.toBeInstanceOf(BackendInvokeError);
        await expect(call).rejects.toMatchObject({ mode: "ts", method: "analyze_clip_silence" });
    });

    it("only implements registered commands", () => {
        const unknown = Object.keys(COMMAND_HANDLERS).filter((name) => !isCommandName(name));
        expect(unknown).toEqual([]);
    });
});
