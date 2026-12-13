import { afterEach, describe, expect, it, vi } from "vitest";
import {
    createWaveformAnalysisTracker,
    type WaveformAnalysisView,
} from "./waveformAnalysisProgress";

function setup(ignored: string[] = []) {
    const views: WaveformAnalysisView[] = [];
    const refreshed: string[] = [];
    const tracker = createWaveformAnalysisTracker({
        publish: (view) => views.push(view),
        refresh: (path) => refreshed.push(path),
        displayName: (path) => `name:${path}`,
        isIgnored: (path) => ignored.includes(path),
    });
    return { tracker, views, refreshed };
}

const HIDDEN = { active: false, sourcePath: null, progress: null };

afterEach(() => {
    vi.useRealTimers();
});

describe("waveform analysis progress", () => {
    it("ignores progress going backwards for the same file", () => {
        const { tracker, views } = setup();
        tracker.handle({ sourcePath: "a", status: "computing", progress: 0.5 });
        tracker.handle({ sourcePath: "a", status: "computing", progress: 0.3 });
        tracker.handle({ sourcePath: "b", status: "computing", progress: 0 });
        expect(views).toEqual([
            { active: true, sourcePath: "name:a", progress: 0.5 },
            { active: true, sourcePath: "name:b", progress: 0 },
        ]);
    });

    it("shows 100 % after done, then hides after the fade-out", () => {
        vi.useFakeTimers();
        const { tracker, views, refreshed } = setup();
        tracker.handle({ sourcePath: "a", status: "computing", progress: 0.2 });
        tracker.handle({ sourcePath: "a", status: "done" });
        expect(refreshed).toEqual(["a"]);
        expect(views.at(-1)).toEqual({ active: true, sourcePath: null, progress: 1 });
        vi.advanceTimersByTime(1500);
        expect(views.at(-1)).toEqual(HIDDEN);
    });

    it("cache hit or failure of the computing file hides the chip at once", () => {
        const cached = setup();
        cached.tracker.handle({ sourcePath: "a", status: "computing", progress: 0.2 });
        cached.tracker.handle({ sourcePath: "a", status: "cached" });
        expect(cached.views.at(-1)).toEqual(HIDDEN);

        const failed = setup();
        failed.tracker.handle({ sourcePath: "a", status: "computing", progress: 0.2 });
        failed.tracker.handle({ sourcePath: "a", status: "failed" });
        expect(failed.views.at(-1)).toEqual(HIDDEN);
    });

    it("never shows progress for ignored media", () => {
        const { tracker, views } = setup(["a"]);
        tracker.handle({ sourcePath: "a", status: "computing", progress: 0.2 });
        expect(views).toEqual([]);
    });

    it("does not publish after dispose", () => {
        vi.useFakeTimers();
        const { tracker, views } = setup();
        tracker.handle({ sourcePath: "a", status: "done" });
        tracker.dispose();
        vi.advanceTimersByTime(2000);
        tracker.handle({ sourcePath: "b", status: "computing", progress: 0.1 });
        expect(views).toEqual([{ active: true, sourcePath: null, progress: 1 }]);
    });
});
