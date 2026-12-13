/**
 * Gate: every `Design notes: docs/frontend/...` header in `src/` points at a page that exists.
 *
 * Fork-only (refactor plan, Phase 1). File-top design essays moved to
 * `docs/frontend/`; a renamed or deleted page would leave the code with a
 * dangling pointer and the rules it described unreachable.
 */
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { expect, test } from "vitest";

const root = process.cwd();
const repoRoot = join(root, "..");

function* sourceFiles(dir: string): Generator<string> {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
        const path = join(dir, entry.name);
        if (entry.isDirectory()) yield* sourceFiles(path);
        else if (/\.(tsx?|css)$/.test(entry.name)) yield path;
    }
}

const links: { file: string; target: string }[] = [];
for (const path of sourceFiles(join(root, "src"))) {
    for (const match of readFileSync(path, "utf8").matchAll(
        /Design notes: (docs\/frontend\/\S+\.md)/g,
    )) {
        links.push({ file: relative(root, path).split(sep).join("/"), target: match[1] });
    }
}

test("design-note links exist", () => {
    expect(links.length).toBeGreaterThan(0);
    const missing = links
        .filter(({ target }) => !existsSync(join(repoRoot, target)))
        .map(({ file, target }) => `${file} -> ${target}`);
    expect(missing).toEqual([]);
});
