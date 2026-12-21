/**
 * `base64Encode` / `base64Decode` against the STANDARD alphabet's known vectors and round trips.
 * The decoder's error texts are pinned by the media-takes parity trace (the kernel's `base64`
 * crate errors, as `import_audio_bytes` reports them).
 */
import { describe, expect, it } from "vitest";

import { base64Decode, base64Encode } from "./base64.ts";

const bytes = (s: string) => new TextEncoder().encode(s);

describe("base64", () => {
    it("encodes the RFC 4648 vectors", () => {
        const vectors: [string, string][] = [
            ["", ""],
            ["f", "Zg=="],
            ["fo", "Zm8="],
            ["foo", "Zm9v"],
            ["foob", "Zm9vYg=="],
            ["fooba", "Zm9vYmE="],
            ["foobar", "Zm9vYmFy"],
        ];
        for (const [plain, encoded] of vectors) {
            expect(base64Encode(bytes(plain))).toBe(encoded);
            expect(base64Decode(encoded)).toEqual({ ok: true, bytes: bytes(plain) });
        }
        expect(base64Encode(new Uint8Array([0xfb, 0xff, 0xbf]))).toBe("+/+/");
    });

    it("round-trips every byte value at every length remainder", () => {
        for (let len = 0; len < 300; len++) {
            const data = Uint8Array.from({ length: len }, (_, i) => (i * 37 + len) & 0xff);
            expect(base64Decode(base64Encode(data))).toEqual({ ok: true, bytes: data });
        }
    });

    it("rejects the URL-safe alphabet and missing padding", () => {
        expect(base64Decode("-_-_")).toEqual({
            ok: false,
            error: "Invalid symbol 45, offset 0.",
        });
        expect(base64Decode("Zg")).toEqual({ ok: false, error: "Invalid padding" });
    });
});
