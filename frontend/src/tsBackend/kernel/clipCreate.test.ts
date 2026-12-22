/**
 * `import_audio_item`'s display name (the kernel's `import_audio_item_uses_the_display_name_for_the_clip`):
 * the trimmed display name wins; blank falls back to the file name.
 */
import { describe, expect, it } from "vitest";

import { importAudioItem } from "./clipCreate.ts";
import { PathOps } from "./host.ts";
import { memoryFs } from "./memoryFs.ts";
import { seed } from "./testing/parityTrace.ts";

const NOOP = { mode: null, record: null };
const policy = { loopNewClips: false, syncEditsAcrossTakes: true };

describe("importAudioItem", () => {
    it("names the clip after the display name, else the file", async () => {
        const env = { fs: memoryFs({ flavor: "posix", cwd: "/" }), paths: new PathOps("posix") };
        const tl = await seed();
        const name = async (display: string | null) => {
            const id = await importAudioItem(
                env,
                tl,
                "/media/import_abc.wav",
                null,
                0,
                NOOP,
                display,
                policy,
            );
            return tl.clips.find((c) => c.id === id)!.name;
        };
        expect(await name("  01.wav ")).toBe("01.wav");
        expect(await name("   ")).toBe("import_abc.wav");
        expect(await name(null)).toBe("import_abc.wav");
    });
});
