/**
 * Port of the MIDI-as-take import commands of the app's `commands/midi.rs`:
 * `import_midi_as_take` (a file or clipboard payload as MIDI clips, merged or one per track),
 * `replace_midi_take` (new content for a clip's MIDI take, keeping its source and audition
 * settings) and `split_midi_clip_tracks` (a merged clip back into one clip per file track, by
 * re-reading the take's `source_path`).
 *
 * Failures are the timeline error payload (`missing_files: [code]`, no project meta). Like
 * Rust, the checkpoint comes before the checks that can still fail with "no notes", so such
 * a failure leaves an undo step.
 */

import { activeTake } from "../kernel/clip.ts";
import type { MidiParseResult } from "../kernel/midiImport.ts";
import { addClip, setClipMidiTake } from "../kernel/midiEdit.ts";
import {
    defaultMidiTake,
    midiEffectiveLengthSec,
    midiMergeFrom,
    midiScaleTime,
    midiTrimLeadingSilence,
} from "../kernel/midiTake.ts";
import { fmax, fmin } from "../kernel/numeric.ts";
import { syncClipTakesFromFlat } from "../kernel/timeline.ts";
import { addTrack } from "../kernel/tracks.ts";
import { defaultPitchSourceOptions } from "../serde/manualCodecs.ts";
import type {
    Clip,
    MidiTakeData,
    PitchSourceState,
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
import type { Session } from "./session.ts";

const fail = (session: Session, code: string) => errorPayload(session, code, false);

/** The note-time options `import_midi_as_take` and `replace_midi_take` share. */
export interface MidiTempoOptions {
    noteBpmMode: string | null;
    specifiedBpm: number | null;
    importMidiBpmAsProject: boolean | null;
}

export interface ImportMidiAsTakeRequest extends MidiTempoOptions {
    midiPath: string;
    trackIndices: number[];
    trackId: string | null;
    startSec: number;
    multiTrackMerge: boolean | null;
    clipboardGuid: string | null;
    closeLeadingGap: boolean | null;
    midiPitchSource: boolean | null;
}

export interface ReplaceMidiTakeRequest extends MidiTempoOptions {
    clipId: string;
    midiPath: string;
    trackIndices: number[];
    clipboardGuid: string | null;
    closeLeadingGap: boolean | null;
    multiTrackMerge: boolean | null;
}

/**
 * The project BPM taken from the file when asked, then every track's times rescaled from the
 * file's first tempo to the project's (`"project"`, unless the project just took the file's)
 * or to `specifiedBpm` (`"specified"`).
 */
function applyTempoOptions(
    tl: TimelineState,
    parsed: MidiParseResult,
    projectBpm: number,
    options: MidiTempoOptions,
): void {
    const initialBpm = parsed.initial_bpm;
    const importAsProject = options.importMidiBpmAsProject ?? false;
    if (importAsProject) setProjectBpmSyncingTempoMap(tl, initialBpm);
    let target: number | null = null;
    const mode = options.noteBpmMode ?? "midi";
    if (mode === "project") target = importAsProject ? null : projectBpm;
    else if (mode === "specified") {
        const b = options.specifiedBpm;
        target = b !== null && Number.isFinite(b) && b > 0 ? b : null;
    }
    if (target === null) return;
    const scale = initialBpm / target;
    if (Number.isFinite(scale) && scale > 0)
        for (const data of parsed.track_data) midiScaleTime(data, scale);
}

/** The chosen track indices that exist (all tracks when none is chosen). */
function trackIndicesIn(parsed: MidiParseResult, chosen: number[]): number[] {
    const count = parsed.track_data.length;
    return chosen.length === 0
        ? Array.from({ length: count }, (_, i) => i)
        : chosen.filter((i) => i < count);
}

const pitchSourceState = (enabled: boolean): PitchSourceState => ({
    enabled,
    options: defaultPitchSourceOptions(),
});

/** The clip's note range: lowest and highest note (127 / 0 with no notes). */
function pitchRangeOf(data: MidiTakeData) {
    return {
        min: data.notes.reduce((m, n) => fmin(m, n.note), 127),
        max: data.notes.reduce((m, n) => fmax(m, n.note), 0),
    };
}

/**
 * A new clip holding `data` (the `add_clip_configured` + `set_midi_take` steps). The split
 * sets the clip fields before the take (`takeLast`), so the take captures them; the imports
 * set the take first.
 */
function addMidiTakeClip(
    session: Session,
    trackId: string | null,
    name: string,
    startSec: number,
    data: MidiTakeData,
    pitchSource: boolean,
    takeLast = false,
): string {
    const tl = session.timeline;
    const length = fmax(midiEffectiveLengthSec(data), 0.1);
    const clipId = addClip(tl, trackId, name, startSec, length, clipPolicy(session));
    const clip = tl.clips.find((c) => c.id === clipId);
    if (clip !== undefined) {
        if (!takeLast) setClipMidiTake(clip, structuredClone(data));
        clip.pitch_range = pitchRangeOf(data);
        clip.color = pitchSource ? "cyan" : "blue";
        clip.source_path = null;
        clip.source_path_relative = null;
        if (takeLast) setClipMidiTake(clip, structuredClone(data));
    }
    return clipId;
}

/**
 * `import_midi_as_take`: the chosen tracks as MIDI clips at `startSec`, merged into one clip
 * (the default) or one clip per track with notes, each after the first on a new track. A
 * pitch source by default; the leading gap is closed by default for a pitch source only.
 */
export async function importMidiAsTake(
    session: Session,
    req: ImportMidiAsTakeRequest,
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
    applyTempoOptions(tl, parsed, projectBpm, req);
    // Only a file source is recorded: "split by track" re-reads it.
    const sourcePath = req.midiPath.length > 0 && req.clipboardGuid === null ? req.midiPath : "";
    for (const data of parsed.track_data) data.source_path = sourcePath;

    const pitchSource = req.midiPitchSource ?? true;
    const closeGap = req.closeLeadingGap ?? pitchSource;
    const merge = req.multiTrackMerge ?? true;
    const indices = trackIndicesIn(parsed, req.trackIndices);
    if (indices.length === 0) return fail(session, "no_notes_in_track");
    const stem = source.value.stem ?? "MIDI";
    session.checkpointTimeline("import_midi");

    const createdClipIds: string[] = [];
    const createdTrackIds: string[] = [];
    let trackId = req.trackId;
    if (merge) {
        const merged = defaultMidiTake();
        for (const index of indices) {
            const data = parsed.track_data[index];
            if (data.notes.length > 0) midiMergeFrom(merged, data, 0);
        }
        if (merged.notes.length === 0) return fail(session, "no_notes_in_track");
        if (closeGap) midiTrimLeadingSilence(merged);
        merged.pitch_source = pitchSourceState(pitchSource);
        merged.source_path = sourcePath;
        merged.preview.enabled = !pitchSource;
        createdClipIds.push(
            addMidiTakeClip(session, trackId, stem, req.startSec, merged, pitchSource),
        );
    } else {
        for (const [position, index] of indices.entries()) {
            const data = structuredClone(parsed.track_data[index]);
            data.pitch_source = pitchSourceState(pitchSource);
            data.preview.enabled = !pitchSource;
            if (data.notes.length === 0) continue;
            if (closeGap) midiTrimLeadingSilence(data);
            if (position > 0) {
                trackId = addTrack(tl, stem, null, null);
                createdTrackIds.push(trackId);
            }
            const name = data.name.trim().length === 0 ? stem : `${stem} - ${data.name}`;
            createdClipIds.push(
                addMidiTakeClip(session, trackId, name, req.startSec, data, pitchSource),
            );
        }
    }
    if (createdClipIds.length === 0) return fail(session, "no_notes_in_track");
    syncClipTakesFromFlat(tl);
    const payload = session.publishEditWithProject();
    payload.created_clip_ids = createdClipIds;
    payload.created_track_ids = createdTrackIds;
    if (req.clipboardGuid !== null && req.clipboardGuid.length > 0)
        takeClipboardMidi(session, req.clipboardGuid);
    return payload;
}

/**
 * `replace_midi_take`: the clip's MIDI take replaced by the chosen tracks (merged, or the
 * first with notes), keeping the old take's pitch source, audition settings and (when the
 * new one has none) name; the clip's length follows the content, at rate 1, not reversed.
 * The clipboard payload is not consumed.
 */
export async function replaceMidiTake(
    session: Session,
    req: ReplaceMidiTakeRequest,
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
    applyTempoOptions(tl, parsed, projectBpm, req);
    const indices = trackIndicesIn(parsed, req.trackIndices);
    if (indices.length === 0) return fail(session, "no_notes_in_track");
    const merge = req.multiTrackMerge ?? true;
    let merged = defaultMidiTake();
    for (const index of indices) {
        if (merge) midiMergeFrom(merged, parsed.track_data[index], 0);
        else if (merged.notes.length === 0) merged = structuredClone(parsed.track_data[index]);
    }
    if (merged.notes.length === 0 && merged.length_sec <= 0)
        return fail(session, "no_notes_in_track");
    if (req.closeLeadingGap ?? false) midiTrimLeadingSilence(merged);
    const target = tl.clips.find((c) => c.id === req.clipId);
    const existing = target === undefined ? null : activeTake(target).midi_take;
    if (existing === null) return fail(session, "not_a_midi_take");
    merged.pitch_source = structuredClone(existing.pitch_source);
    merged.preview = structuredClone(existing.preview);
    if (merged.name.trim().length === 0) merged.name = existing.name;
    const length = fmax(midiEffectiveLengthSec(merged), 0.1);
    session.checkpointTimeline("import_midi");
    const clip = tl.clips.find((c) => c.id === req.clipId) as Clip;
    setClipMidiTake(clip, structuredClone(merged));
    clip.length_sec = length;
    clip.source_start_sec = 0;
    clip.source_end_sec = length;
    clip.playback_rate = 1;
    clip.clip_playback_rate = 1;
    clip.reversed = false;
    clip.pitch_range = pitchRangeOf(merged);
    syncClipTakesFromFlat(tl);
    return session.publishEditWithProject();
}

/**
 * `split_midi_clip_tracks`: the clip replaced by one clip per chosen file track with notes
 * (re-read from the take's `source_path`), the first on the clip's track and the rest on new
 * tracks; each inherits the take's pitch source state. The selection moves to the first.
 */
export async function splitMidiClipTracks(
    session: Session,
    clipId: string,
    trackIndices: number[],
): Promise<TimelineStatePayload> {
    const before = session.timeline;
    const source = before.clips.find((c) => c.id === clipId);
    if (source === undefined) return fail(session, "clip_not_found");
    const take = source.midi_take;
    if (take === null) return fail(session, "not_midi_item");
    if (take.source_path.trim().length === 0) return fail(session, "midi_split_source_missing");
    const sourcePath = take.source_path;
    const { start_sec: startSec, track_id: sourceTrackId, name: clipName } = source;
    const pitchSource = structuredClone(take.pitch_source);

    const resolved = await resolveMidiSourceWithStem(session, sourcePath, null, before.bpm);
    if (!resolved.ok) return fail(session, resolved.error);
    const { parsed } = resolved.value;
    const indices = trackIndicesIn(parsed, trackIndices);
    if (indices.length === 0) return fail(session, "no_notes_in_track");

    const tl = session.timeline;
    session.checkpointTimeline("import_midi");
    const createdClipIds: string[] = [];
    let trackId = sourceTrackId;
    for (const [position, index] of indices.entries()) {
        const data = structuredClone(parsed.track_data[index]);
        if (data.notes.length === 0) continue;
        data.pitch_source = structuredClone(pitchSource);
        data.preview.enabled = !pitchSource.enabled;
        const label = data.name.trim().length === 0 ? clipName : `${clipName} - ${data.name}`;
        if (position > 0) trackId = addTrack(tl, label, null, null);
        createdClipIds.push(
            addMidiTakeClip(session, trackId, label, startSec, data, pitchSource.enabled, true),
        );
    }
    if (createdClipIds.length === 0) return fail(session, "no_notes_in_track");
    tl.clips = tl.clips.filter((c) => c.id !== clipId);
    if (tl.selected_clip_id === clipId) tl.selected_clip_id = createdClipIds[0];
    syncClipTakesFromFlat(tl);
    const payload = session.publishEditWithProject();
    payload.created_clip_ids = createdClipIds;
    return payload;
}
