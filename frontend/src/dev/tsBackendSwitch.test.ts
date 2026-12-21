import { afterEach, describe, expect, it } from "vitest";

import { tsBackendTransport, uninstallTsBackend } from "../services/ipc/transport.tsBackend";
import { installDevTsBackend, wantsTsBackend } from "./tsBackendSwitch";

describe("dev TS backend switch", () => {
    afterEach(() => uninstallTsBackend());

    it("reads the URL flag", () => {
        expect(wantsTsBackend("?tsbackend=1")).toBe(true);
        expect(wantsTsBackend("?tsbackend")).toBe(true);
        expect(wantsTsBackend("?mock=1&tsbackend=0")).toBe(false);
        expect(wantsTsBackend("?tsbackend=false")).toBe(false);
        expect(wantsTsBackend("")).toBe(false);
    });

    it("routes commands to a session over memory", async () => {
        expect(tsBackendTransport()).toBeNull();
        const backend = installDevTsBackend();
        const transport = tsBackendTransport()!;
        expect(await transport.invoke("set_metronome", [true, 2, "bar", true, "beep"])).toEqual({
            ok: true,
        });
        expect(backend.session.settings.metronome.gain).toBe(1);
        await transport.invoke("save_ui_settings", [{ metronome_gain: 0.25 }]);
        expect(await backend.session.host.fs.exists("/config/app_config.json")).toBe(true);
    });
});
