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
 * targets.
 */
import { readdirSync, readFileSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { expect, test } from "vitest";

const root = process.cwd();
const SRC = join(root, "src");

/** Any file not listed below must stay at or under this many lines. */
const NEW_FILE_LIMIT = 1500;

/** Current giant files and their line counts at the fork baseline (3aeefb13). */
const LIMITS: Record<string, number> = {
    "src/components/layout/timeline/kernel/host/timelineKernelHost.ts": 6512,
    "src/components/layout/pianoRoll/panel/usePianoRollPanelModel.tsx": 4797,
    "src/App.tsx": 3563,
    "src/components/layout/pianoRoll/usePianoRollInteractions.ts": 2981,
    "src/components/layout/pianoRoll/kernel/host/pianoRollKernelHost.ts": 2792,
    "src/components/layout/pianoRoll/paramBlockEditing.ts": 2524,
    "src/index.css": 2501,
    "src/components/layout/toolbar/ToolbarStrip.tsx": 2266,
    "src/components/layout/pianoRoll/paramBlocks.ts": 2240,
    "src/components/layout/pianoRoll/panel/useParamBlockPointerDown.ts": 2190,
    "src/components/layout/timeline/TrackList.tsx": 2116,
    "src/components/layout/TimelinePanel.tsx": 2073,
    "src/components/layout/timeline/TempoMapRulerRow.tsx": 2048,
    "src/components/layout/ExportAudioDialog.tsx": 2039,
    "src/components/layout/MenuBar.tsx": 2012,
    "src/components/layout/AppearanceSettingsPanel.tsx": 1594,
    "src/utils/tempoMap.ts": 1519,
    "src/features/session/thunks/importThunks.ts": 1506,
    "src/components/layout/timeline/runtime/timelineCanvasRenderer.ts": 1502,
};

const EXEMPT_DIRS = ["src/i18n/"];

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
    if (EXEMPT_DIRS.some((dir) => key.startsWith(dir))) continue;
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
