/**
 * Path-template formatting parity with the app (stage G5b): `tests/fixtures/ts-port/strftime.json`,
 * pinned by `backend/src-tauri/src/commands/naming/ts_port.rs`, holds `apply_time_format` for
 * templates × fixed-offset date-times (`null` where Rust panics) and
 * `sanitize_file_name_segment`.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/strftime.json?raw";
import {
    applyTimeFormat,
    localNow,
    sanitizeFileNameSegment,
    type ZonedDateTime,
} from "./strftime.ts";

const fixture = JSON.parse(fixtureText) as {
    templates: string[];
    times: ZonedDateTime[];
    results: Array<Array<[string, boolean] | null>>;
    segments: Array<[string, string]>;
};

describe("apply_time_format", () => {
    it("formats like chrono", () => {
        for (const [t, time] of fixture.times.entries()) {
            for (const [i, template] of fixture.templates.entries()) {
                const [text, fallback] = applyTimeFormat(template, time);
                const got = text === null ? null : [text, fallback];
                expect(got, `${JSON.stringify(time)} ${JSON.stringify(template)}`).toEqual(
                    fixture.results[t][i],
                );
            }
        }
    });
    it("sanitizes name segments like the app", () => {
        for (const [raw, expected] of fixture.segments)
            expect(sanitizeFileNameSegment(raw), raw).toBe(expected);
    });
    it("reads the host's local clock", () => {
        const now = localNow(Date.UTC(2026, 0, 2, 3, 4, 5, 678));
        expect(now.nanosecond).toBe(678_000_000);
        expect(now.offsetSec).toBe(-new Date(Date.UTC(2026, 0, 2)).getTimezoneOffset() * 60);
    });
});
