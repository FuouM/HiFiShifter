/**
 * Timeline payload parity with the kernel: `tests/fixtures/ipc/timeline_state.json` is what
 * `get_timeline_state` returns for the `v8-current` project fixture with a two-point tempo map
 * (pinned by `tests/ipc_payload_golden.rs`). The TS port opens the same file, builds its
 * payload and must write the same text.
 */
import { describe, expect, it } from "vitest";

import golden from "../../../../backend/hifishifter-kernel/tests/fixtures/ipc/timeline_state.json?raw";
import v8 from "../../../../backend/hifishifter-kernel/tests/fixtures/projects/v8-current.json?raw";
import { encode } from "../serde/codec.ts";
import { serToIpcValue, toIpcValue } from "../serde/ipcValue.ts";
import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import { ser, toJsonText, type Ser } from "../serde/ser.ts";
import { memoryFs } from "./memoryFs.ts";
import { formatFixed } from "./numeric.ts";
import { sourceEventId, toPayload, toPayloadLite, toPayloadScoped } from "./payload.ts";
import { loadProjectFile } from "./project/format.ts";
import { finalizeTimelineForSession } from "./project/migrate.ts";

const FIXTURES = "/hfs/fixtures";
const fs = memoryFs({ flavor: "posix", cwd: "/" });

/** `scrub_fixture_dir`. */
function scrub(s: Ser): Ser {
    if (typeof s === "string") {
        const normalized = s.replace(/\\/g, "/");
        return normalized.includes(FIXTURES) ? normalized.split(FIXTURES).join("<fixtures>") : s;
    }
    if (Array.isArray(s)) return s.map(scrub);
    if (s !== null && typeof s === "object" && "entries" in s)
        return ser.map(s.entries.map(([k, v]) => [k, scrub(v)] as const));
    return s;
}

/** The timeline `timeline_state_payload_matches_its_golden` builds. */
async function goldenTimeline(): Promise<TimelineState> {
    const path = `${FIXTURES}/projects/v8-current.json`;
    const pf = loadProjectFile(new TextEncoder().encode(v8));
    const { timeline } = await finalizeTimelineForSession(fs, pf.timeline, path, pf.version, {
        loopNewClipsDefault: true,
    });
    timeline.tempo_map = [
        {
            id: "tempo_0",
            position_sec: 0.0,
            bpm: 140.0,
            numerator: 4,
            denominator: 4,
            scale: { key: "C", name: null, notes: null },
        },
        {
            id: "tempo_1",
            position_sec: 8.0,
            bpm: 90.0,
            numerator: 3,
            denominator: 4,
            scale: null,
        },
    ];
    return timeline;
}

describe("timeline payload", () => {
    it("matches the kernel's get_timeline_state golden", async () => {
        const payload = toPayload(await goldenTimeline());
        expect(payload.clips.length).toBeGreaterThan(0);
        const text = `${toJsonText(scrub(encode("TimelineStatePayload", payload)), {
            pretty: true,
            asValue: true,
        })}\n`;
        expect(text).toBe(golden);
    });

    it("reaches the frontend as JSON.parse of serde_json's text", async () => {
        const encoded = encode("TimelineStatePayload", toPayload(await goldenTimeline()));
        expect(serToIpcValue(encoded)).toEqual(JSON.parse(toJsonText(encoded)));
        // f32 values arrive at f32 precision, not widened.
        const value = toIpcValue<{ clips: Array<{ gain: number }> }>(
            "TimelineStatePayload",
            toPayload(await goldenTimeline()),
        );
        expect(value.clips[0].gain).toBe(0.8);
        // Skipped fields are absent, not null.
        expect("revision" in value).toBe(false);
    });

    it("scoped payloads carry the same clip entries; lite drops the heavy fields", async () => {
        const tl = await goldenTimeline();
        const full = toPayload(tl);
        const id = full.clips[0].id;
        const scoped = toPayloadScoped(tl, [id, "missing"]);
        expect(scoped.clips).toEqual([full.clips[0]]);
        expect(scoped.scope_clip_ids).toEqual([id, "missing"]);
        expect(scoped.tracks).toEqual(full.tracks);
        const lite = toPayloadLite(tl);
        expect(lite.clips.every((c) => c.waveform_preview === null && c.pitch_range === null)).toBe(
            true,
        );
        expect(lite.clips.every((c) => c.takes.every((t) => t.midi_note_data === null))).toBe(true);
    });
});

describe("formatFixed (Rust `{:.N}`)", () => {
    it("rounds the exact value half to even", () => {
        expect(formatFixed(2 ** -10, 9)).toBe("0.000976562");
        expect(formatFixed(0.1, 9)).toBe("0.100000000");
        expect(formatFixed(1.5, 0)).toBe("2");
        expect(formatFixed(2.5, 0)).toBe("2");
        expect(formatFixed(-0, 3)).toBe("-0.000");
        expect(formatFixed(1e22, 1)).toBe("10000000000000000000000.0");
        expect(sourceEventId(1.25, 2)).toBe("1.250000000:2.000000000");
    });
});
