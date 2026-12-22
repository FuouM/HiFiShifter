/**
 * Logging rules parity with the kernel (stage G2): `tests/fixtures/ts-port/log-policy.json`,
 * pinned by `backend/hifishifter-kernel/tests/ts_port_log_policy.rs`, holds the verbosity
 * parse, the level -> policy matrix, `log_field` and `strip_prefix` cases.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/log-policy.json?raw";
import {
    LOG_VERBOSITIES,
    logField,
    logPolicy,
    parseLogVerbosity,
    stripLogPrefix,
} from "./logPolicy.ts";

const fixture = JSON.parse(fixtureText) as {
    parse: Array<[string, string | null]>;
    policies: unknown[];
    fields: Array<[string, number, string]>;
    strip: Array<[string, string]>;
};

describe("log policy", () => {
    it("parses verbosity like the kernel", () => {
        for (const [input, expected] of fixture.parse)
            expect(parseLogVerbosity(input), JSON.stringify(input)).toBe(expected);
    });
    it("maps every level to the kernel's policy", () => {
        expect(LOG_VERBOSITIES.map(logPolicy)).toEqual(fixture.policies);
    });
    it("shapes log fields like the kernel", () => {
        for (const [text, max, expected] of fixture.fields)
            expect(logField(text, max), JSON.stringify(text).slice(0, 60)).toBe(expected);
    });
    it("strips only our own log prefix", () => {
        for (const [line, expected] of fixture.strip)
            expect(stripLogPrefix(line), line).toBe(expected);
    });
});
