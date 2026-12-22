/**
 * Test-only reader for the app stylesheet as one text: `src/index.css` with every
 * `./styles/*.css` partial inlined at its `@import` line, i.e. in cascade order.
 * Source gates read this instead of `index.css` alone, which now only lists the partials.
 */
import { readFileSync } from "node:fs";

export function readIndexCss(): string {
    const indexUrl = new URL("../index.css", import.meta.url);
    return readFileSync(indexUrl, "utf8").replace(
        /^@import "(\.\/styles\/[\w-]+\.css)";$/gm,
        (_line, partial: string) => readFileSync(new URL(partial, indexUrl), "utf8"),
    );
}
