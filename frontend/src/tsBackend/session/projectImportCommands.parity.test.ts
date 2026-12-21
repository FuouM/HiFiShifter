/**
 * `import_project` parity with the app crate (stage G3).
 * `tests/fixtures/ts-port/project-import-trace.json` (pinned by
 * `backend/src-tauri/src/commands/project_import/ts_port.rs`) imports patched copies of the
 * seed's project file into the `v4-midi-legacy` seed: appended and at the playhead, the
 * tempo map taken over or skipped, notes appended, empty and v3 projects, parse failures. The
 * TS session replays the script on the same files and must give the same outcome fields,
 * project fields, history, summary and state hash.
 */
import { describe, expect, it } from "vitest";

import baseText from "../../../../backend/hifishifter-kernel/tests/fixtures/projects/v4-midi-legacy.json?raw";
import fixtureText from "../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/project-import-trace.json?raw";
import { blake3Hex } from "../kernel/blake3.ts";
import { memoryFs } from "../kernel/memoryFs.ts";
import { FIXTURES, Names, seed, stateText } from "../kernel/testing/parityTrace.ts";
import type { TimelineState } from "../serde/kernelSchema.gen.ts";
import { importProject } from "./projectImportCommands.ts";
import { Session } from "./session.ts";

type Op = Record<string, unknown> & { op: string };
interface Step {
    result: unknown;
    summary: unknown;
    state_blake3: string;
}
const fixture = JSON.parse(fixtureText) as { script: Op[]; trace: Step[] };
const DIR = `${FIXTURES}/ts-port/project-import/files`;
const fs = memoryFs({ flavor: "posix", cwd: "/" });

const path = (v: unknown) => {
    const s = v as string;
    return s.startsWith("<files>/") ? `${DIR}/${s.slice("<files>/".length)}` : s;
};
const bool = (v: unknown) => (typeof v === "boolean" ? v : null);

/** The seed's project file with `patch` applied (`timeline` field by field, `tracks` to each). */
function patched(patch: Record<string, unknown>): Uint8Array {
    const pf = JSON.parse(baseText) as { timeline: { tracks: object[] } } & Record<string, unknown>;
    for (const [key, value] of Object.entries(patch)) {
        if (key === "timeline") Object.assign(pf.timeline, value);
        else if (key === "tracks")
            for (const track of pf.timeline.tracks) Object.assign(track, value);
        else pf[key] = value;
    }
    return new TextEncoder().encode(JSON.stringify(pf));
}

const OUTCOME_KEYS = [
    "ok",
    "error",
    "empty",
    "sourceProject",
    "importedTrackCount",
    "importedClipCount",
    "tempoMapImported",
    "tempoMapSkipped",
    "missing_files",
    "revision",
    "bpm",
];

function outcome(reply: Record<string, unknown>): unknown {
    return Object.fromEntries(
        OUTCOME_KEYS.filter((k) => k in reply && reply[k] !== undefined).map((k) => [k, reply[k]]),
    );
}

async function run(session: Session, op: Op): Promise<unknown> {
    let result: unknown = null;
    switch (op.op) {
        case "write": {
            const bytes =
                typeof op.text === "string"
                    ? new TextEncoder().encode(op.text)
                    : patched(op.patch as Record<string, unknown>);
            fs.writeFile(`${DIR}/${op.name as string}`, bytes);
            break;
        }
        case "clean":
            session.project.dirty = false;
            break;
        case "clear_tempo":
            session.timeline.tempo_map = null;
            break;
        case "playhead":
            session.timeline.playhead_sec = op.sec as number;
            break;
        case "import":
            result = outcome(
                await importProject(session, path(op.path), bool(op.place), bool(op.tempo)),
            );
            break;
        default:
            throw new Error(`unknown op ${op.op}`);
    }
    const p = session.project;
    const records = session.history.records;
    return {
        result,
        project: `${p.name} ${p.beatsPerBar}/${p.timeSignatureDenominator} dirty=${p.dirty}`,
        notes: p.notesMarkdown,
        history: records.length,
        label: records.at(-1)?.label ?? null,
    };
}

function summary(tl: TimelineState, names: Names): unknown {
    const n = names.name;
    return {
        tracks: tl.tracks.map(
            (t) =>
                `${n(t.id)} '${t.name}' parent=${t.parent_id === null ? "" : n(t.parent_id)} ` +
                `order=${t.order}`,
        ),
        clips: tl.clips.map(
            (c) =>
                `${n(c.id)} on ${n(c.track_id)} '${c.name}' at ${c.start_sec} len ${c.length_sec} ` +
                `loop=${c.loop_enabled}`,
        ),
        bpm: tl.bpm,
        tempo_points: tl.tempo_map?.length ?? null,
    };
}

describe("import_project", () => {
    it("replays the app's project imports", async () => {
        let clock = 0;
        const session = new Session({ fs, nowMs: () => (clock += 10) });
        session.timeline = await seed();
        const names = new Names();
        names.noteTimeline(session.timeline);
        expect(fixture.trace).toHaveLength(fixture.script.length);
        let last: unknown = null;
        for (const [step, op] of fixture.script.entries()) {
            const result = await run(session, op);
            names.noteTimeline(session.timeline);
            const expected = fixture.trace[step];
            const label = `step ${step} (${op.op} ${JSON.stringify(op.path ?? op.name ?? "")})`;
            expect(names.renameJson(result), label).toEqual(expected.result);
            const now = summary(session.timeline, names);
            const shown = JSON.stringify(now) === JSON.stringify(last) ? null : now;
            last = now;
            expect(shown, label).toEqual(expected.summary);
            const text = stateText(names, session.timeline);
            expect(blake3Hex(new TextEncoder().encode(text)), label).toBe(expected.state_blake3);
        }
    });
});
