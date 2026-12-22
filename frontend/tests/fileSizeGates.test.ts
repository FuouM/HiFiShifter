/**
 * Gate: giant source files may only shrink, and no new one may appear.
 *
 * Fork-only (refactor plan, Phase 0.2). Upstream had a similar
 * `fileSizeBudget.test.ts` and removed it in 6c715b1f; that version failed when
 * a file sat exactly at its limit, so every shrink forced a limit edit. Here a
 * file may equal its limit; limits are lowered in batches (plan Phase 7.2).
 *
 * Scope: `.ts`, `.tsx` and `.css` under `src/`, excluding tests. Locale tables
 * under `src/i18n/` are exempt: they grow with every feature and are not split
 * targets. Generated files (`*.gen.ts`) are exempt too: their size follows the
 * Rust types they are generated from.
 */
import { readdirSync, readFileSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { expect, test } from "vitest";

const root = process.cwd();
const SRC = join(root, "src");

/** Any file not listed below must stay at or under this many lines. */
const NEW_FILE_LIMIT = 1200;

/**
 * Files over NEW_FILE_LIMIT and their line counts after the December 2026 upstream merge.
 * (At the fork baseline 3aeefb13 the largest was timelineKernelHost.ts at 6,512.)
 */
const LIMITS: Record<string, number> = {
    "src/dev/mockBackend.ts": 2530,
    "src/components/layout/pianoRoll/usePianoRollData.ts": 1608,
    "src/components/layout/timeline/runtime/timelineCanvasModel.ts": 1546,
    "src/components/layout/vibratoDialog/useVibratoDialogModel.tsx": 1480,
    "src/ui/Menu.tsx": 1432,
    "src/components/layout/notebook/NotebookPanel.tsx": 1395,
    "src/utils/waveformMipmapStore.ts": 1390,
    "src/components/layout/timeline/hooks/useTimelineKernelTrim.ts": 1345,
    "src/features/keybindings/defaultKeybindings.ts": 1330,
    "src/components/layout/timeline/kernel/TimelineKernelView.tsx": 1301,
    "src/components/layout/TimelinePanel.tsx": 1298,
    "src/features/dock/dockSlice.ts": 1294,
    "src/components/layout/pianoRoll/render.ts": 1293,
    "src/components/layout/timeline/hooks/useTimelineState.ts": 1289,
    "src/components/layout/timeline/hooks/useTimelineClipActions.ts": 1285,
    "src/components/layout/pianoRoll/panel/editOperations.ts": 1235,
    "src/components/layout/timeline/hooks/useTimelineKernelSeekDrag.ts": 1211,
    "src/features/dock/dockSchema.ts": 1211,
};

const EXEMPT_DIRS = ["src/i18n/"];
const GENERATED = /\.gen\.ts$/;

function countLines(text: string): number {
    // A trailing newline does not start another line.
    const body = text.replace(/\r?\n$/, "");
    return body.length === 0 ? 0 : body.split(/\r?\n/).length;
}

function* sourceFiles(dir: string): Generator<string> {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
        const path = join(dir, entry.name);
        if (entry.isDirectory()) {
            yield* sourceFiles(path);
        } else if (/\.(tsx?|css)$/.test(entry.name) && !/\.test\.tsx?$/.test(entry.name)) {
            yield path;
        }
    }
}

const sizes = new Map<string, number>();
for (const path of sourceFiles(SRC)) {
    const key = relative(root, path).split(sep).join("/");
    if (GENERATED.test(key) || EXEMPT_DIRS.some((dir) => key.startsWith(dir))) continue;
    sizes.set(key, countLines(readFileSync(path, "utf8")));
}

test("listed giant files do not grow", () => {
    const grown = Object.entries(LIMITS)
        .filter(([file, max]) => (sizes.get(file) ?? 0) > max)
        .map(([file, max]) => `${file}: ${sizes.get(file)} > ${max}`);
    expect(grown, "split these files instead of raising their limits").toEqual([]);
});

test("every listed file still exists", () => {
    const missing = Object.keys(LIMITS).filter((file) => !sizes.has(file));
    expect(missing, "remove limits for files that were moved, split or deleted").toEqual([]);
});

test(`no unlisted file exceeds ${NEW_FILE_LIMIT} lines`, () => {
    const oversized = [...sizes]
        .filter(([file, lines]) => !(file in LIMITS) && lines > NEW_FILE_LIMIT)
        .map(([file, lines]) => `${file}: ${lines}`);
    expect(oversized, "split new giant files before they land").toEqual([]);
});
