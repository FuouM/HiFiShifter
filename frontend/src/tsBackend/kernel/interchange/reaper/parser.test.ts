/**
 * `parseRppFile`: relative source paths are joined to the project folder when that file
 * exists (`update_source_paths`), and `resolvedPath` prefers the joined path while it exists.
 */
import { describe, expect, it } from "vitest";

import { PathOps } from "../../host.ts";
import { memoryFs } from "../../memoryFs.ts";
import { utf8Bytes } from "../rustText.ts";
import { parseRppFile, resolvedPath } from "./parser.ts";

const RPP = `<REAPER_PROJECT 0.1 "7.0"
  <TRACK
    <ITEM
      POSITION 0
      LENGTH 1
      <SOURCE WAVE
        FILE "Audio/vox.wav"
      >
      TAKE
      <SOURCE WAVE
        FILE "missing.wav"
      >
    >
  >
>
`;

describe("parseRppFile", () => {
    it("joins existing relative sources to the project folder", async () => {
        const fs = memoryFs({
            flavor: "posix",
            cwd: "/",
            files: {
                "/p/song.rpp": utf8Bytes(RPP),
                "/p/Audio/vox.wav": new Uint8Array(4),
            },
        });
        const paths = new PathOps("posix");
        const parsed = await parseRppFile("/p/song.rpp", fs, paths);
        expect(parsed.ok).toBe(true);
        if (!parsed.ok) return;
        const item = parsed.value.tracks[0].items[0];
        expect(item.default_take.source?.file_path_full).toBe("/p/Audio/vox.wav");
        expect(await resolvedPath(item.default_take.source!, fs)).toBe("/p/Audio/vox.wav");
        expect(item.takes[0].source?.file_path_full).toBeNull();
        expect(await resolvedPath(item.takes[0].source!, fs)).toBe("missing.wav");
    });

    it("reports unreadable and empty files", async () => {
        const fs = memoryFs({ flavor: "posix", cwd: "/", files: { "/p/e.rpp": utf8Bytes("\n") } });
        const paths = new PathOps("posix");
        expect(await parseRppFile("/p/none.rpp", fs, paths)).toMatchObject({ ok: false });
        expect(await parseRppFile("/p/e.rpp", fs, paths)).toEqual({
            ok: false,
            error: "Empty data",
        });
    });
});
