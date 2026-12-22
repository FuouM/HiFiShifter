/**
 * Port of the MIDI-as-clip commands of the app's `commands/midi.rs`: `import_midi_as_clip` (a
 * file or clipboard payload as pitch-reference clips, merged or one clip per group of
 * non-overlapping notes, optionally replacing the project's tempo map with the file's) and
 * `replace_midi_clip_data` (a clip's pitch-reference notes from a file).
 *
 * As in Rust, the merged import does not consume a clipboard payload (the per-track import and
 * the replace do), and `replace_midi_clip_data` checks the clip after its checkpoint. The render
 * cache invalidation after a scale change belongs to the DSP stage; affected roots go to
 * `SessionHost.schedulePitchOrig`.
 */

import { groupClips } from "../kernel/clipMoves.ts";
import { addClip } from "../kernel/midiEdit.ts";
import {
    buildTempoMapPointsFromMidi,
    setClipPitchReferenceNotes,
    splitNotesIntoNonOverlappingGroups,
} from "../kernel/midiClipImport.ts";
import type { MidiParseResult } from "../kernel/midiImport.ts";
import { clamp, fmax, fmin, partialCmp } from "../kernel/numeric.ts";
import { scaleNotesForKey } from "../kernel/scale.ts";
import {
    normalizeTempoMap,
    resolveRootTrackId,
    syncClipTakesFromFlat,
} from "../kernel/timeline.ts";
import { addTrack } from "../kernel/tracks.ts";
import type {
    Clip,
    MidiNoteEvent,
    TimelineState,
    TimelineStatePayload,
} from "../serde/kernelSchema.gen.ts";
import { clipPolicy } from "./clipStateCommands.ts";
import { errorPayload } from "./editCommands.ts";
import {
    resolveMidiSourceWithStem,
    setProjectBpmSyncingTempoMap,
    takeClipboardMidi,
} from "./midiFileCommands.ts";
import { tempoScaleDataFromProject } from "./projectSettingsCommands.ts";
import type { Session } from "./session.ts";

const fail = (session: Session, code: string) => errorPayload(session, code, false);

/** The BPM options both commands share. */
interface NoteTempoOptions {
    noteBpmMode: string | null;
    specifiedBpm: number | null;
    importMidiBpmAsProject: boolean | null;
}

export interface ImportMidiAsClipRequest extends NoteTempoOptions {
    midiPath: string;
    trackIndices: number[];
    trackId: string | null;
    startSec: number;
    fillGaps: boolean | null;
    multiTrackMerge: boolean | null;
    clipboardGuid: string | null;
    closeLeadingGap: boolean | null;
    importMidiAsTempoMap: boolean | null;
    importMidiTempo: boolean | null;
    importMidiTimeSignature: boolean | null;
    importMidiKeySignature: boolean | null;
}

export interface ReplaceMidiClipDataRequest extends NoteTempoOptions {
    clipId: string;
    midiPath: string;
    trackIndices: number[];
    fillGaps: boolean | null;
    clipboardGuid: string | null;
    closeLeadingGap: boolean | null;
}

/** The project BPM from the file when asked, then the notes rescaled to the target BPM. */
function applyNoteTempo(
    tl: TimelineState,
    parsed: MidiParseResult,
    projectBpm: number,
    options: NoteTempoOptions,
): void {
    const initialBpm = parsed.initial_bpm;
    const importAsProject = options.importMidiBpmAsProject ?? false;
    if (importAsProject) setProjectBpmSyncingTempoMap(tl, initialBpm);
    let target: number | null = null;
    const mode = options.noteBpmMode ?? "midi";
    if (mode === "project") target = importAsProject ? null : projectBpm;
    else if (mode === "specified") {
        const b = options.specifiedBpm;
        target = b !== null && b > 0 && Number.isFinite(b) ? b : null;
    }
    if (target === null) return;
    const scale = initialBpm / target;
    for (const notes of parsed.track_notes)
        for (const note of notes) {
            note.start_sec *= scale;
            note.end_sec *= scale;
        }
}

/** The chosen tracks' notes (all tracks when none is chosen), sorted by start. */
function chosenNotes(parsed: MidiParseResult, indices: number[]): MidiNoteEvent[] {
    const notes =
        indices.length === 0
            ? parsed.track_notes.flat()
            : indices.flatMap((i) => parsed.track_notes[i] ?? []);
    return notes.map((n) => ({ ...n })).sort((a, b) => partialCmp(a.start_sec, b.start_sec));
}

/** Notes moved to start at 0 (with `closeGap`), unmuted, release velocity 0, and their span. */
function normalizedNotes(notes: MidiNoteEvent[], closeGap: boolean) {
    const lastEnd = notes.reduce((m, n) => fmax(m, n.end_sec), 0);
    const firstStart = notes.reduce((m, n) => fmin(m, n.start_sec), Infinity);
    const shift = closeGap ? firstStart : 0;
    return {
        notes: notes.map((n) => ({
            ...n,
            start_sec: n.start_sec - shift,
            end_sec: n.end_sec - shift,
            muted: false,
            release_velocity: 0,
        })),
        lengthSec: closeGap ? fmax(lastEnd - firstStart, 0.1) : fmax(lastEnd, 0.1),
    };
}

const pitchRangeOf = (notes: MidiNoteEvent[]) => ({
    min: notes.reduce((m, n) => fmin(m, n.note), 127),
    max: notes.reduce((m, n) => fmax(m, n.note), 0),
});

/** The pitch-reference notes, note range and cleared source of an imported clip. */
function fillPitchReferenceClip(clip: Clip, notes: MidiNoteEvent[], fill: boolean): void {
    setClipPitchReferenceNotes(clip, notes, fill);
    clip.pitch_range = pitchRangeOf(notes);
    clip.source_path = null;
    clip.source_path_relative = null;
}

/**
 * The tempo-map part of `import_midi_as_clip`: the file's points replace the map when they
 * change anything after 0; otherwise the point at 0 sets the project's BPM, meter and key and
 * the map is cleared. A checkpoint only when something changes.
 */
function importTempoMap(session: Session, parsed: MidiParseResult, req: ImportMidiAsClipRequest) {
    const tl = session.timeline;
    const p = session.project;
    const beatsPerBar = p.beatsPerBar;
    const denominator = p.timeSignatureDenominator;
    const points = buildTempoMapPointsFromMidi(
        parsed,
        req.importMidiTempo ?? true,
        req.importMidiTimeSignature ?? true,
        req.importMidiKeySignature ?? false,
        tl.bpm,
        beatsPerBar,
        denominator,
    );
    const hasChange =
        points !== null && (points.some((pt) => pt.position_sec > 1e-9) || points.length > 1);
    let willChange: boolean;
    if (points === null) willChange = tl.tempo_map !== null;
    else if (hasChange) willChange = true;
    else {
        const first = points[0];
        willChange =
            first !== undefined &&
            (Math.abs(tl.bpm - clamp(first.bpm, 10, 960)) > 1e-9 ||
                beatsPerBar !== clamp(first.numerator ?? 4, 1, 32) ||
                denominator !== (first.denominator ?? 4));
    }
    if (willChange) session.checkpointTimeline("import_midi");

    if (points === null) {
        tl.tempo_map = null;
        return;
    }
    if (hasChange) {
        tl.tempo_map = points;
        normalizeTempoMap(tl);
        const first = tl.tempo_map?.[0];
        if (first !== undefined && first.scale === null)
            first.scale = tempoScaleDataFromProject(session);
        session.syncProjectRecordFromTempoMap();
        return;
    }
    const first = points[0];
    if (first !== undefined) {
        tl.bpm = clamp(first.bpm, 10, 960);
        p.beatsPerBar = clamp(first.numerator ?? 4, 1, 32);
        p.timeSignatureDenominator = first.denominator ?? 4;
        const key = first.scale?.key ?? null;
        if (key !== null) {
            tl.project_scale_notes = scaleNotesForKey(key) ?? [0, 2, 4, 5, 7, 9, 11];
            p.baseScale = key;
            p.useCustomScale = false;
            p.customScale = null;
        }
        p.dirty = true;
        session.bumpTimelineVersion();
    }
    tl.tempo_map = null;
}

/** Root tracks of the given clips, for the pitch analysis. */
function rootsOf(tl: TimelineState, clipIds: string[]): string[] {
    const roots = new Set<string>();
    for (const id of clipIds) {
        const clip = tl.clips.find((c) => c.id === id);
        const root = clip === undefined ? null : resolveRootTrackId(tl, clip.track_id);
        if (root !== null) roots.add(root);
    }
    return [...roots];
}

/**
 * `import_midi_as_clip`: the chosen tracks as pitch-reference clips at `startSec`. Merged (the
 * default) into one clip; otherwise each track's notes are split into non-overlapping groups,
 * one clip per group on its own track (new tracks below the target), the clips grouped.
 */
export async function importMidiAsClip(
    session: Session,
    req: ImportMidiAsClipRequest,
): Promise<TimelineStatePayload> {
    const projectBpm = session.timeline.bpm;
    const source = await resolveMidiSourceWithStem(
        session,
        req.midiPath.length > 0 ? req.midiPath : null,
        req.clipboardGuid,
        projectBpm,
    );
    if (!source.ok) return fail(session, source.error);
    const { parsed } = source.value;
    const tl = session.timeline;
    const stem = source.value.stem ?? "MIDI";
    applyNoteTempo(tl, parsed, projectBpm, req);
    if (req.importMidiAsTempoMap ?? false) importTempoMap(session, parsed, req);

    const fill = req.fillGaps ?? false;
    const closeGap = req.closeLeadingGap ?? true;
    const policy = clipPolicy(session);

    if (req.multiTrackMerge ?? true) {
        const notes = chosenNotes(parsed, req.trackIndices);
        if (notes.length === 0) return fail(session, "no_notes_in_track");
        const normalized = normalizedNotes(notes, closeGap);
        session.checkpointTimeline("import_midi");
        const clipId = addClip(tl, req.trackId, stem, req.startSec, normalized.lengthSec, policy);
        const clip = tl.clips.find((c) => c.id === clipId);
        if (clip !== undefined) {
            fillPitchReferenceClip(clip, normalized.notes, fill);
            clip.color = "cyan";
        }
        const roots = rootsOf(tl, [clipId]);
        syncClipTakesFromFlat(tl);
        const payload = session.publishEditWithProject();
        payload.created_clip_ids = [clipId];
        for (const root of roots) session.host.schedulePitchOrig?.(root);
        return payload;
    }

    const count = parsed.track_notes.length;
    const indices =
        req.trackIndices.length === 0
            ? Array.from({ length: count }, (_, i) => i)
            : req.trackIndices.filter((i) => i < count);
    if (indices.length === 0) return fail(session, "no_notes_in_track");
    session.checkpointTimeline("import_midi");

    const createdClipIds: string[] = [];
    const createdTrackIds: string[] = [];
    let trackId = req.trackId;
    /** A new track right below the current one (`add_track` at its index + 1). */
    const addTrackBelow = (name: string) => {
        const pos = trackId === null ? -1 : tl.tracks.findIndex((t) => t.id === trackId);
        trackId = addTrack(tl, name, null, pos < 0 ? null : pos + 1);
        createdTrackIds.push(trackId);
    };
    for (const [ti, trackIdx] of indices.entries()) {
        const trackNotes = parsed.track_notes[trackIdx];
        if (trackNotes.length === 0) continue;
        const info = parsed.tracks[trackIdx];
        const trackName = info.name.length === 0 ? `Track ${trackIdx + 1}` : info.name;
        const groups = splitNotesIntoNonOverlappingGroups(trackNotes);
        for (const [gi, group] of groups.entries()) {
            if (group.length === 0) continue;
            if (trackId === null) {
                trackId = addTrack(tl, stem, null, null);
                createdTrackIds.push(trackId);
            }
            const normalized = normalizedNotes(group, closeGap);
            const name =
                groups.length > 1 ? `${stem} - ${trackName} #${gi + 1}` : `${stem} - ${trackName}`;
            const clipId = addClip(tl, trackId, name, req.startSec, normalized.lengthSec, policy);
            const clip = tl.clips.find((c) => c.id === clipId);
            if (clip !== undefined) {
                fillPitchReferenceClip(clip, normalized.notes, fill);
                clip.color = "cyan";
            }
            createdClipIds.push(clipId);
            if (gi + 1 < groups.length)
                addTrackBelow(
                    groups.length > 1
                        ? `${stem} - ${trackName} #${gi + 2}`
                        : `${stem} - ${trackName}`,
                );
        }
        if (ti + 1 < indices.length) addTrackBelow(stem);
    }

    if (createdClipIds.length >= 2) groupClips(tl, createdClipIds);
    const roots = rootsOf(tl, createdClipIds);
    syncClipTakesFromFlat(tl);
    const payload = session.publishEditWithProject();
    payload.created_clip_ids = createdClipIds;
    payload.created_track_ids = createdTrackIds;
    for (const root of roots) session.host.schedulePitchOrig?.(root);
    if (req.clipboardGuid !== null && req.clipboardGuid.length > 0)
        takeClipboardMidi(session, req.clipboardGuid);
    return payload;
}

/**
 * `replace_midi_clip_data`: the clip's pitch-reference notes replaced by the chosen tracks',
 * the clip renamed after the file, its length following the notes, at rate 1, not reversed.
 */
export async function replaceMidiClipData(
    session: Session,
    req: ReplaceMidiClipDataRequest,
): Promise<TimelineStatePayload> {
    const projectBpm = session.timeline.bpm;
    const source = await resolveMidiSourceWithStem(
        session,
        req.midiPath.length > 0 ? req.midiPath : null,
        req.clipboardGuid,
        projectBpm,
    );
    if (!source.ok) return fail(session, source.error);
    const { parsed } = source.value;
    const tl = session.timeline;
    applyNoteTempo(tl, parsed, projectBpm, req);
    const stem = source.value.stem ?? "MIDI";
    const notes = chosenNotes(parsed, req.trackIndices);
    if (notes.length === 0) return fail(session, "no_notes_in_track");
    const normalized = normalizedNotes(notes, req.closeLeadingGap ?? true);
    session.checkpointTimeline("import_midi");
    const clip = tl.clips.find((c) => c.id === req.clipId);
    if (clip === undefined) return fail(session, "clip_not_found");
    const length = normalized.lengthSec;
    clip.name = stem;
    clip.length_sec = length;
    fillPitchReferenceClip(clip, normalized.notes, req.fillGaps ?? false);
    clip.source_start_sec = 0;
    clip.source_end_sec = length;
    clip.playback_rate = 1;
    clip.reversed = false;
    const roots = rootsOf(tl, [req.clipId]);
    syncClipTakesFromFlat(tl);
    const payload = session.publishEditWithProject();
    for (const root of roots) session.host.schedulePitchOrig?.(root);
    if (req.clipboardGuid !== null && req.clipboardGuid.length > 0)
        takeClipboardMidi(session, req.clipboardGuid);
    return payload;
}
