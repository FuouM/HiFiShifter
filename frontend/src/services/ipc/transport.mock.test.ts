// @vitest-environment jsdom
// The mock backend is a transport on the command registry: a call the registry does
// not know must fail, and the mock may only implement registered commands.
import { afterEach, describe, expect, it } from "vitest";

import { installMockBackend } from "../../dev/mockBackend";
import { BackendInvokeError } from "./errors";
import { isCommandName } from "./registry";
import { installMockTransport, mockTransport, uninstallMockTransport } from "./transport.mock";

afterEach(() => {
    uninstallMockTransport();
});

describe("mock transport", () => {
    it("is absent until a mock is installed", () => {
        expect(mockTransport()).toBeNull();
    });

    it("passes positional arguments to the handler", async () => {
        const seen: unknown[][] = [];
        installMockTransport({
            set_ui_locale: (...args: unknown[]) => {
                seen.push(args);
                return { ok: true };
            },
        });
        const result = await mockTransport()!.invoke("set_ui_locale", ["en"]);
        expect(result).toEqual({ ok: true });
        expect(seen).toEqual([["en"]]);
    });

    it("rejects a command the registry does not know", async () => {
        installMockTransport({ not_a_command: () => ({ ok: true }) });
        const call = mockTransport()!.invoke("not_a_command", []);
        await expect(call).rejects.toBeInstanceOf(BackendInvokeError);
        await expect(call).rejects.toMatchObject({ mode: "mock", method: "not_a_command" });
    });

    it("wraps handler failures as BackendInvokeError", async () => {
        installMockTransport({
            ping: () => {
                throw new Error("boom");
            },
        });
        await expect(mockTransport()!.invoke("ping", [])).rejects.toMatchObject({
            mode: "mock",
            method: "ping",
        });
    });

    it("the dev mock backend implements only registered commands", () => {
        const api = installMockBackend();
        const handlers = Object.keys(Object.getOwnPropertyDescriptors(api));
        expect(handlers.length).toBeGreaterThan(50);
        expect(handlers.filter((name) => !isCommandName(name))).toEqual([]);
    });
});
