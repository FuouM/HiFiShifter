/**
 * The backend → UI event-name table is the same on both sides, and every listener uses it.
 *
 * Golden list: `backend/hifishifter-kernel/tests/fixtures/event-names.txt`, which
 * `hifishifter_kernel::event_names::ALL` is pinned to by a Rust unit test.
 */
import { describe, expect, it } from "vitest";

import goldenText from "../../../../backend/hifishifter-kernel/tests/fixtures/event-names.txt?raw";
import { BACKEND_EVENTS, isBackendEventName } from "./events";

/** Listened to, emitted by nothing (see KNOWN_DEAD_LISTENERS in check-event-wiring.py). */
const KNOWN_DEAD_LISTENERS = ["appearance-applied"];

const LISTEN = /\b(?:listen|once|useHostEvent)(?:<[^>()]*>)?\(\s*"([A-Za-z0-9_:-]+)"/g;

describe("backend event names", () => {
    it("the frontend table equals the golden list", () => {
        const golden = goldenText
            .split("\n")
            .map((line) => line.trim())
            .filter((line) => line && !line.startsWith("#"));
        expect(golden.length).toBeGreaterThan(20);
        expect([...BACKEND_EVENTS]).toEqual(golden);
    });

    it("every listener listens to a name in the table", () => {
        const sources = import.meta.glob("/src/**/*.{ts,tsx}", {
            query: "?raw",
            import: "default",
            eager: true,
        }) as Record<string, string>;
        const listened = new Set<string>();
        for (const [file, text] of Object.entries(sources)) {
            if (/\.test\.(ts|tsx)$/.test(file)) continue;
            for (const match of text.matchAll(LISTEN)) listened.add(match[1]);
        }
        expect(listened.size).toBeGreaterThan(20);
        const unknown = [...listened]
            .filter((name) => !isBackendEventName(name) && !KNOWN_DEAD_LISTENERS.includes(name))
            .sort();
        expect(unknown).toEqual([]);
    });
});
