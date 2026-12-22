/**
 * Gate: nothing reads a `session` state key any more.
 *
 * Fork-only (refactor plan, Phase 6). The former `session` slice was split into
 * `document`, `selection`, `transport`, `editPipeline`, `jobs`, `presets` and the
 * editor-preference slices (Phase 6.2-6.6). Any member access `.session`
 * (`state.session.x`, `getState().session`, ...) or the type `RootState["session"]` in
 * `src/` is now a bug. Comments are ignored; no file is exempt.
 */
import { readdirSync, readFileSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { expect, test } from "vitest";

const root = process.cwd();
const SRC = join(root, "src");

const READ_PATTERN = /(?<=[\w$)\]?])\.session\b(?![\w$])|\[\s*["']session["']\s*\]/g;

function stripComments(text: string): string {
    return text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|[^:"'`])\/\/.*$/gm, "$1");
}

function* sourceFiles(dir: string): Generator<string> {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
        const path = join(dir, entry.name);
        if (entry.isDirectory()) {
            yield* sourceFiles(path);
        } else if (/\.tsx?$/.test(entry.name) && !/\.test\.tsx?$/.test(entry.name)) {
            yield path;
        }
    }
}

const reads: string[] = [];
for (const path of sourceFiles(SRC)) {
    const key = relative(root, path).split(sep).join("/");
    const lines = stripComments(readFileSync(path, "utf8")).split(/\r?\n/);
    lines.forEach((line, index) => {
        for (const _match of line.matchAll(READ_PATTERN)) {
            reads.push(`${key}:${index + 1}: ${line.trim()}`);
        }
    });
}

test("no code reads a session state key", () => {
    expect(reads, "read the split slices through features/session/selectors").toEqual([]);
});
