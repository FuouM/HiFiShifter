/**
 * Serde parity with the kernel on hand-picked samples.
 *
 * `backend/hifishifter-kernel/tests/fixtures/ts-port/serde-samples.json` holds inputs that
 * exercise every serde feature the generated schema uses, with the kernel's JSON and
 * MessagePack output for each (pinned by the kernel test `ts_port_serde`). The TS reader and
 * writer must produce the same bytes, from either input format.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/serde-samples.json?raw";
import { decode, encode, typeDefault } from "./codec.ts";
import { toJsonText, toMsgpack } from "./ser.ts";
import { parseJsonWire, parseMsgpackWire } from "./wire.ts";

interface SamplesFixture {
    cases: Array<{ name: string; type: string; input: string; json: string; msgpack: string }>;
    defaults: Record<string, string>;
}

const fixture = JSON.parse(fixtureText) as SamplesFixture;

function base64ToBytes(b64: string): Uint8Array {
    return Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
}

function bytesToBase64(bytes: Uint8Array): string {
    return btoa(Array.from(bytes, (b) => String.fromCharCode(b)).join(""));
}

describe("serde parity with the kernel", () => {
    it("covers the samples", () => {
        expect(fixture.cases.length).toBeGreaterThanOrEqual(8);
    });

    for (const c of fixture.cases) {
        describe(c.name, () => {
            it("reads the input and writes the kernel's JSON", () => {
                const value = decode(c.type, parseJsonWire(c.input));
                expect(toJsonText(encode(c.type, value))).toBe(c.json);
            });

            it("writes the kernel's MessagePack", () => {
                const value = decode(c.type, parseJsonWire(c.input));
                expect(bytesToBase64(toMsgpack(encode(c.type, value)))).toBe(c.msgpack);
            });

            it("reads the kernel's MessagePack to the same value", () => {
                const value = decode(c.type, parseMsgpackWire(base64ToBytes(c.msgpack)));
                expect(toJsonText(encode(c.type, value))).toBe(c.json);
            });

            it("reads its own JSON output back unchanged", () => {
                const once = decode(c.type, parseJsonWire(c.input));
                const twice = decode(c.type, parseJsonWire(toJsonText(encode(c.type, once))));
                expect(toJsonText(encode(c.type, twice))).toBe(c.json);
            });
        });
    }

    it("copies the kernel's hand-written Default values", () => {
        for (const [type, json] of Object.entries(fixture.defaults)) {
            expect(toJsonText(encode(type, typeDefault(type))), type).toBe(json);
        }
    });
});
