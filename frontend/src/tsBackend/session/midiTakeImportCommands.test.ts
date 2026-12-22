/**
 * The stage-E7c commands through the command table: the IPC argument shapes the registry
 * builds (positional args to `import_midi_as_take` / `replace_midi_take` /
 * `split_midi_clip_tracks`), required arguments, and the reply as the IPC value. The results
 * themselves are pinned by the app-crate trace (`midiTakeImportCommands.parity.test.ts`).
 */
import { describe, expect, it } from "vitest";

import inputsText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/midi/inputs.json?raw";
import { buildTauriArgs } from "../../services/ipc/registry.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { seed } from "../kernel/testing/parityTrace.ts";
import { COMMAND_HANDLERS } from "./commands.ts";
import { Session } from "./session.ts";

const inputs = JSON.parse(inputsText) as Record<string, string>;
const unhex = (s: string) => Uint8Array.from(s.match(/../g) ?? [], (b) => parseInt(b, 16));

async function setup() {
    const fs = memoryFs({
        flavor: "posix",
        cwd: "/",
        files: { "/m/rich.mid": unhex(inputs.rich) },
    });
    const session = new Session({ fs });
    session.timeline = await seed();
    const call = async (name: string, positional: unknown[]) => {
        const args = buildTauriArgs(name, positional) as Record<string, unknown>;
        return (await COMMAND_HANDLERS[name](session, args)) as Record<string, unknown>;
    };
    return { session, call };
}

describe("MIDI-as-take commands", () => {
    it("imports, replaces and splits through the registry's argument shapes", async () => {
        const { session, call } = await setup();
        const imported = await call("import_midi_as_take", ["/m/rich.mid", [], "track_ref", 2.5]);
        expect(imported.ok).toBe(true);
        const [clipId] = imported.created_clip_ids as string[];
        const clip = session.timeline.clips.find((c) => c.id === clipId)!;
        expect(clip.name).toBe("rich");
        expect(clip.start_sec).toBe(2.5);
        expect(clip.midi_take?.source_path).toBe("/m/rich.mid");
        expect(clip.midi_take?.pitch_source.enabled).toBe(true);
        expect(clip.color).toBe("cyan");

        const replaced = await call("replace_midi_take", [clipId, "/m/rich.mid", [2]]);
        expect(replaced.ok).toBe(true);
        expect(session.timeline.clips.find((c) => c.id === clipId)!.midi_take?.notes).toHaveLength(
            2,
        );

        const split = await call("split_midi_clip_tracks", [clipId]);
        expect(split.ok).toBe(false);
        expect(split.missing_files).toEqual(["midi_split_source_missing"]);
    });

    it("rejects calls without the required arguments, as Tauri does", async () => {
        const { session } = await setup();
        await expect(
            (async () =>
                COMMAND_HANDLERS.import_midi_as_take(session, { midiPath: "/m/rich.mid" }))(),
        ).rejects.toThrow(/invalid args/);
        await expect(
            (async () =>
                COMMAND_HANDLERS.replace_midi_take(session, {
                    clipId: "clip_ref",
                    midiPath: "",
                }))(),
        ).rejects.toThrow(/invalid args/);
        await expect(
            (async () => COMMAND_HANDLERS.split_midi_clip_tracks(session, { trackIndices: [] }))(),
        ).rejects.toThrow(/invalid args/);
    });

    it("reports a failure as the timeline error payload without project meta", async () => {
        const { call } = await setup();
        const out = await call("import_midi_as_take", ["/m/none.mid", [], null, 0]);
        expect(out.ok).toBe(false);
        expect(out.missing_files).toEqual(["file_not_found"]);
        expect(out.project ?? null).toBeNull();
    });
});
