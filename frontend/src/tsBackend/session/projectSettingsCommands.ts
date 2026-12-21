/**
 * Port of the project-settings and tempo-map commands (src-tauri `commands/project.rs`:
 * `set_project_base_scale`, `set_project_custom_scale`, `set_project_timeline_settings`,
 * `set_project_stretch_settings`; `commands/timeline.rs`: `set_timeline_tempo_map`). With a
 * tempo map, the settings rewrite its first point (the project's base record) as one
 * "project settings" undo step. Render-cache invalidation, re-rendering and the metronome
 * click table belong to the DSP stage.
 */

import {
    normalizeBeatsPerBar,
    normalizedCustomScale,
    isValidDenominator,
    normalizeGridSize,
} from "../kernel/projectState.ts";
import { baseScaleNotes, normalizeScaleKey } from "../kernel/scale.ts";
import { normalizeTempoMap } from "../kernel/timeline.ts";
import { decode } from "../serde/codec.ts";
import { toIpcValue } from "../serde/ipcValue.ts";
import type {
    CustomScale,
    TempoPointData,
    TempoPointPayload,
    TempoScaleData,
    TimelineStatePayload,
    UserStretchAlgorithm,
} from "../serde/kernelSchema.gen.ts";
import type { Wire } from "../serde/wire.ts";
import { requireNumber, requireString, type CommandArgs } from "./args.ts";
import type { Session } from "./session.ts";

const OP = { editProjectSettings: "edit_project_settings", editTempo: "edit_tempo" } as const;

/** `PartialEq` of two tempo maps (`f64 ==`, so -0 equals 0). */
function sameTempoMap(a: TempoPointData[] | null, b: TempoPointData[] | null): boolean {
    if (a === null || b === null) return a === b;
    const sameNotes = (x: number[] | null, y: number[] | null) =>
        x === null || y === null ? x === y : x.length === y.length && x.every((v, i) => v === y[i]);
    const sameScale = (x: TempoScaleData | null, y: TempoScaleData | null) =>
        x === null || y === null
            ? x === y
            : x.key === y.key && x.name === y.name && sameNotes(x.notes, y.notes);
    return (
        a.length === b.length &&
        a.every((p, i) => {
            const q = b[i];
            return (
                p.id === q.id &&
                p.position_sec === q.position_sec &&
                p.bpm === q.bpm &&
                p.numerator === q.numerator &&
                p.denominator === q.denominator &&
                sameScale(p.scale, q.scale)
            );
        })
    );
}

/** `tempo_scale_data_from_project`. */
export function tempoScaleDataFromProject(session: Session): TempoScaleData {
    const p = session.project;
    if (p.useCustomScale && p.customScale !== null)
        return { key: null, name: p.customScale.name, notes: [...p.customScale.notes] };
    return { key: p.baseScale, name: null, notes: null };
}

/** The project meta inside a `json!` reply. */
const meta = (session: Session) =>
    toIpcValue("ProjectMetaPayload", session.projectMetaPayload(), true);

/** Marks the project dirty, retitling the window when it was clean. */
function markDirty(session: Session): void {
    session.markProjectDirtyAndRetitle();
}

/** With a tempo map, checkpoint and rewrite its first point. */
function editFirstTempoPoint(session: Session, edit: (first: TempoPointData) => void): void {
    const tl = session.timeline;
    if (tl.tempo_map === null) return;
    session.checkpointTimeline(OP.editProjectSettings);
    const first = tl.tempo_map[0];
    if (first !== undefined) edit(first);
}

export function setProjectBaseScaleCommand(session: Session, args: CommandArgs): unknown {
    const normalized = normalizeScaleKey(requireString(args, "baseScale"));
    const p = session.project;
    if (p.baseScale === normalized && !p.useCustomScale)
        return { ok: true, base_scale: p.baseScale };
    p.baseScale = normalized;
    p.useCustomScale = false;
    markDirty(session);
    const tl = session.timeline;
    editFirstTempoPoint(session, (first) => {
        first.scale = { key: normalized, name: null, notes: null };
    });
    tl.project_scale_notes = baseScaleNotes(normalized);
    session.host.onTimelinePublished?.(tl);
    return { ok: true, project: meta(session) };
}

export function setProjectCustomScaleCommand(session: Session, args: CommandArgs): unknown {
    const raw = decode("CustomScale", (args?.customScale ?? null) as Wire, "customScale");
    const normalized = normalizedCustomScale(raw as CustomScale);
    const p = session.project;
    const same =
        p.customScale !== null &&
        p.customScale.id === normalized.id &&
        p.customScale.name === normalized.name &&
        p.customScale.notes.join(",") === normalized.notes.join(",");
    if (same && p.useCustomScale) return { ok: true, project: meta(session) };
    p.customScale = normalized;
    p.useCustomScale = true;
    markDirty(session);
    const tl = session.timeline;
    editFirstTempoPoint(session, (first) => {
        first.scale = { key: null, name: normalized.name, notes: [...normalized.notes] };
    });
    tl.project_scale_notes = [...normalized.notes];
    session.host.onTimelinePublished?.(tl);
    return { ok: true, project: meta(session) };
}

export function setProjectTimelineSettingsCommand(session: Session, args: CommandArgs): unknown {
    const beats = normalizeBeatsPerBar(requireNumber(args, "beatsPerBar"));
    const rawDenominator = requireNumber(args, "timeSignatureDenominator");
    const denominator = isValidDenominator(rawDenominator) ? rawDenominator : 4;
    const grid = normalizeGridSize(requireString(args, "gridSize"));
    const p = session.project;
    if (
        p.beatsPerBar === beats &&
        p.timeSignatureDenominator === denominator &&
        p.gridSize === grid
    )
        return { ok: true, project: meta(session) };
    const wasClean = !p.dirty;
    p.beatsPerBar = beats;
    p.timeSignatureDenominator = denominator;
    p.gridSize = grid;
    p.dirty = true;
    const tl = session.timeline;
    if (tl.tempo_map !== null) {
        editFirstTempoPoint(session, (first) => {
            first.numerator = beats;
            first.denominator = denominator;
        });
        session.host.onTimelinePublished?.(tl);
    }
    // Rust retitles after the tempo-map write; the dirty flag is already set.
    if (wasClean) session.updateWindowTitle();
    return { ok: true, project: meta(session) };
}

export function setProjectStretchSettingsCommand(session: Session, args: CommandArgs): unknown {
    const algorithm =
        args?.stretchAlgorithmOverride === undefined || args.stretchAlgorithmOverride === null
            ? null
            : (decode(
                  "UserStretchAlgorithm",
                  args.stretchAlgorithmOverride as Wire,
                  "stretchAlgorithmOverride",
              ) as UserStretchAlgorithm);
    const mel = args?.hifiganMelStretchOverride;
    const melOverride = typeof mel === "boolean" ? mel : null;
    const p = session.project;
    if (p.stretchAlgorithmOverride === algorithm && p.hifiganMelStretchOverride === melOverride)
        return { ok: true, project: meta(session) };
    p.stretchAlgorithmOverride = algorithm;
    p.hifiganMelStretchOverride = melOverride;
    markDirty(session);
    session.host.onTimelinePublished?.(session.timeline);
    return { ok: true, project: meta(session) };
}

/**
 * `set_timeline_tempo_map`: the normalized map replaces the current one as one undo step,
 * unless it is the same; the first point then sets the project's BPM, time signature and
 * scale. A first map gets the project scale on its first point.
 */
export function setTimelineTempoMapCommand(
    session: Session,
    args: CommandArgs,
): TimelineStatePayload {
    const raw = args?.tempoMap;
    const points =
        raw === undefined || raw === null
            ? null
            : (raw as unknown[]).map(
                  (p, i) =>
                      decode("TempoPointPayload", p as Wire, `tempoMap[${i}]`) as TempoPointPayload,
              );
    const tl = session.timeline;
    const hadMap = tl.tempo_map !== null;
    const incoming = structuredClone(tl);
    incoming.tempo_map =
        points === null
            ? null
            : points.map((p) => ({
                  id: p.id,
                  position_sec: p.position_sec,
                  bpm: p.bpm,
                  numerator: p.numerator,
                  denominator: p.denominator,
                  scale:
                      p.scale === null
                          ? null
                          : { key: p.scale.key, name: p.scale.name, notes: p.scale.notes },
              }));
    normalizeTempoMap(incoming);
    if (!hadMap) {
        const first = incoming.tempo_map?.[0];
        if (first !== undefined && first.scale === null)
            first.scale = tempoScaleDataFromProject(session);
    }
    if (sameTempoMap(incoming.tempo_map, tl.tempo_map)) {
        const payload = session.timelinePayload();
        payload.project = session.projectMetaPayload();
        return payload;
    }
    session.checkpointTimeline(OP.editTempo);
    session.timeline = incoming;
    session.syncProjectRecordFromTempoMap();
    session.host.onTimelinePublished?.(incoming);
    const payload = session.timelinePayload();
    payload.project = session.projectMetaPayload();
    return payload;
}
