// @vitest-environment jsdom
import { afterEach, expect, it } from "vitest";

import { buildOptionsMenu, type OptionsMenuInputs } from "../components/layout/menuBar/optionsMenu";
import type { MenuBuildContext } from "../components/layout/menuBar/menuContext";
import { store } from "../app/store";
import { selectMenuBarSession } from "../components/layout/menuBar/menuModel";
import { installTsBackend, uninstallTsBackend } from "./ipc/transport.tsBackend";
import { backendHandles } from "./invoke";

afterEach(() => uninstallTsBackend());

const portWithout = (missing: string) => ({
    handles: (command: string) => command !== missing,
    invoke: () => Promise.resolve(null),
    listen: () => () => undefined,
});

function optionKeys(): string[] {
    const ctx = {
        t: (key: string) => key,
        tf: (key: string) => key,
        s: selectMenuBarSession(store.getState()),
        dispatch: () => undefined,
        openDialog: () => undefined,
    } as unknown as MenuBuildContext;
    const inputs = { gpuBackend: null, dmlAdapters: [] } as unknown as OptionsMenuInputs;
    return buildOptionsMenu(ctx, inputs).map((item) => item.key);
}

it("only the TS backend can be without a command", () => {
    expect(backendHandles("get_mcp_status")).toBe(true);
    installTsBackend(portWithout("get_mcp_status"));
    expect(backendHandles("get_mcp_status")).toBe(false);
    expect(backendHandles("ping")).toBe(true);
});

it("the Agent MCP menu entry is there only when the backend has an MCP server", () => {
    expect(optionKeys()).toContain("agent-mcp");
    installTsBackend(portWithout("get_mcp_status"));
    expect(optionKeys()).not.toContain("agent-mcp");
    expect(optionKeys()).toContain("keybindings");
});
