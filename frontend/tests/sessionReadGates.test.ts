/**
 * Gate: code outside the session selectors does not read the `session` slice directly.
 *
 * Fork-only (refactor plan, Phase 6.1). Every read of `state.session` goes through
 * `src/features/session/selectors/`, so splitting the slice (Phase 6.2+) only changes
 * selector bodies and reducers. Counted: member access `.session` (`state.session.x`,
 * `getState().session`, `(getState() as RootState).session`, ...) and the type
 * `RootState["session"]`. Comments are ignored.
 *
 * Exempt: the selectors themselves, the session reducers (`sessionSlice*`, the
 * cross-slice `coordinator.ts`), the store setup (`app/store.ts`), the test fixture
 * (`src/test/sessionFixture.ts`) and the detached-window snapshot projection
 * (`features/dock/detachBridge.ts`), which Phase 6.2+ rewrites with the split.
 */
import { readdirSync, readFileSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { expect, test } from "vitest";

const root = process.cwd();
const SRC = join(root, "src");

/** Direct session reads allowed outside the exempt files. Only lower it. */
const MAX_DIRECT_SESSION_READS = 0;

const EXEMPT_PREFIXES = [
    "src/features/session/selectors/",
    "src/features/session/sessionSlice",
    "src/app/store.ts",
    "src/features/dock/detachBridge.ts",
    "src/features/session/coordinator.ts",
    "src/test/sessionFixture.ts",
];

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
    if (EXEMPT_PREFIXES.some((prefix) => key.startsWith(prefix))) continue;
    const lines = stripComments(readFileSync(path, "utf8")).split(/\r?\n/);
    lines.forEach((line, index) => {
        for (const _match of line.matchAll(READ_PATTERN)) {
            reads.push(`${key}:${index + 1}: ${line.trim()}`);
        }
    });
}

test("direct session reads stay behind selectors", () => {
    expect(
        reads.length,
        `read these through features/session/selectors instead:\n${reads.join("\n")}`,
    ).toBeLessThanOrEqual(MAX_DIRECT_SESSION_READS);
});
