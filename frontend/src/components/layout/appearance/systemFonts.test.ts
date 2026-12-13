import { describe, expect, test } from "vitest";
import { exportFileBaseName, extractFontFamilies, normalizeFontName } from "./systemFonts";

describe("appearance font helpers", () => {
    test("extractFontFamilies drops quotes, duplicates and generic families", () => {
        expect(
            extractFontFamilies(`"Segoe UI", 'Microsoft YaHei', Segoe UI, sans-serif, monospace`),
        ).toEqual(["Microsoft YaHei", "Segoe UI"]);
    });

    test("normalizeFontName strips one pair of surrounding quotes", () => {
        expect(normalizeFontName(`  "Noto Sans"  `)).toBe("Noto Sans");
    });

    test("exportFileBaseName replaces path separators and reserved characters", () => {
        expect(exportFileBaseName("a/b: my theme?")).toBe("a_b__my_theme_");
        expect(exportFileBaseName("")).toBe("hifishifter-theme");
    });
});
