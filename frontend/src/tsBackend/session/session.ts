/**
 * The TS backend's application state: port of `AppState` (src-tauri `state/app.rs`) and its
 * commit tail (`state/commit.rs`), without the audio engine, caches and windows.
 *
 * One session holds the open timeline, the project record, the undo history and the payload
 * revisions. Edit commands go through `commitTimeline` (checkpoint -> mutate -> publish), the
 * same tail every Rust edit command uses. JS is single-threaded, so the Rust locks have no
 * counterpart; their order rules become "no await between reading and writing state".
 */

import type { HostDialogs } from "./dialogCommands.ts";
import type { HostFileOps } from "./fileBrowserCommands.ts";
import type { HostDiagnostics } from "./diagnosticsCommands.ts";
import type { HostPlatform } from "./platformCommands.ts";
import { frontendLog } from "../../services/frontendLog.ts";
import { typeDefault } from "../serde/codec.ts";
import type {
    Clip,
    OutputSpec,
    ProjectMetaPayload,
    TimelineState,
    TimelineStatePayload,
    TrackParamsState,
    UserStretchAlgorithm,
} from "../serde/kernelSchema.gen.ts";
import {
    applyPolicyToClips,
    type ChannelImportPolicy,
    DEFAULT_CHANNEL_IMPORT_POLICY,
} from "../kernel/channelPolicy.ts";
import type { RippleMode } from "../kernel/clipMoves.ts";
import type { BakedGlueSource, GlueBakePlan } from "../kernel/glue.ts";
import { DEFAULT_FRAME_PERIOD_MS, defaultTimelineState } from "../kernel/defaults.ts";
import {
    checkpoint,
    emptyHistory,
    historyDepths,
    historyStateJson,
    paramSelectionRestoreFor,
    type HistoryJumpIntent,
    type HistoryStatePayload,
    type TimelineHistory,
} from "../kernel/history.ts";
import {
    DEFAULT_SPLIT_TRANSITION_SETTINGS,
    type SplitTransitionSettings,
} from "../kernel/split.ts";
import type { HostFs, HostFsWrite } from "../kernel/host.ts";
import { newId } from "../kernel/ids.ts";
import type { UnvoicedFill } from "../kernel/pitchBridge.ts";
import { sourceDigest, timelineEqualExceptBlocks } from "../kernel/paramBlocks.ts";
import { toPayload, toPayloadLite, toPayloadScoped } from "../kernel/payload.ts";
import {
    defaultProjectState,
    isValidDenominator,
    projectMetaPayload,
    type ProjectState,
} from "../kernel/projectState.ts";
import { scaleNotesForKey } from "../kernel/scale.ts";

/** `HistoryOp::key` values the session itself uses. */
export const HISTORY_OP = {
    batch: "batch",
    editNotes: "edit_notes",
    paramCurve: "param_curve",
    paramBlockEdit: "param_block_edit",
} as const;

/** The global settings the session reads (`UiSettings` / `config` in the Rust app). */
export interface SessionSettings {
    /** `UiSettings::save_undo_history_by_default`: the switch new projects start with. */
    saveUndoHistoryByDefault: boolean;
    /** `UiSettings::default_stretch_algorithm`: pinned into project files on save. */
    defaultStretchAlgorithm: UserStretchAlgorithm;
    /** `UiSettings::default_hifigan_mel_stretch`. */
    defaultHifiganMelStretch: boolean;
    /** `config::loop_new_clips_default`: how pre-v4 clips open. */
    loopNewClipsDefault: boolean;
    /**
     * `UiSettings::ripple_enabled` + `ripple_mode` folded into one (`ripple_settings`):
     * which clips follow a move or removal.
     */
    rippleMode: RippleMode;
    /** `UiSettings::lock_param_lines`: parameter edits move with their clips. */
    lockParamLines: boolean;
    /** `config::sync_edits_across_takes`: content edits go to every take of a clip. */
    syncEditsAcrossTakes: boolean;
    /** `UiSettings::split_transition_*` and `auto_crossfade`: what a split leaves at the cut. */
    splitTransition: SplitTransitionSettings;
    /**
     * `TimelineSnapSettings::reaper_midi_import_pitch_source`: REAPER MIDI items import as
     * pitch references (else as MIDI takes).
     */
    reaperMidiImportPitchSource: boolean;
    /** `config::unvoiced_pitch_policy`: how unvoiced frames are filled in exported pitch. */
    unvoicedPitchPolicy: UnvoicedFill;
    /** `ui.channelImportPolicy`: folding of fake-stereo sources on import. */
    channelImportPolicy: ChannelImportPolicy;
    /** `UiSettings::metronome_*` as the in-process cache holds them (`set_metronome`). */
    metronome: MetronomeSettings;
    /** `TimelineSnapSettings::swing_percent`, 0 with swing off: the metronome follows it. */
    swingPercent: number;
}

/** The metronome's settings: `gain` in 0..1, `mode` and `sound` among their names. */
export interface MetronomeSettings {
    enabled: boolean;
    gain: number;
    mode: "beat" | "bar" | "grid";
    accent: boolean;
    sound: "woodblock" | "beep" | "click";
}

export const DEFAULT_METRONOME_SETTINGS: MetronomeSettings = {
    enabled: false,
    gain: 0.5,
    mode: "grid",
    accent: true,
    sound: "click",
};

export const DEFAULT_SESSION_SETTINGS: SessionSettings = {
    saveUndoHistoryByDefault: false,
    defaultStretchAlgorithm: "Signalsmith",
    defaultHifiganMelStretch: true,
    loopNewClipsDefault: true,
    rippleMode: "off",
    lockParamLines: true,
    syncEditsAcrossTakes: true,
    splitTransition: DEFAULT_SPLIT_TRANSITION_SETTINGS,
    reaperMidiImportPitchSource: true,
    unvoicedPitchPolicy: "bridge",
    channelImportPolicy: DEFAULT_CHANNEL_IMPORT_POLICY,
    metronome: DEFAULT_METRONOME_SETTINGS,
    swingPercent: 0,
};

/** The parts of the machine the session talks to. */
/** The state of `HostPlayer` (`AudioEngineStateSnapshot`). */
export interface PlayerState {
    playing: boolean;
    /** Playing, but the position stands still until the audio under it is rendered. */
    waiting: boolean;
    target: "original" | null;
    positionSec: number;
    durationSec: number;
}

/** `AudioEngine`: plays the session's timeline from a position of its own. */
export interface HostPlayer {
    play(): void;
    /** Keeps the position: the next `play` goes on from there. */
    stop(): void;
    seek(sec: number): void;
    state(): PlayerState;
    /** Renders ahead of any play; `skipped` when it is at it already. */
    prerender(): { rendering: number } | { skipped: true };
    /** Whether a prerender was under way. */
    cancelPrerender(): boolean;
}

/** `RuntimeStretchSettings`: the project's choices, or else the app's. */
export interface StretchSettings {
    algorithm: UserStretchAlgorithm;
    /** NSF-HiFiGAN stretches the clips it sings itself. */
    hifiganMelStretch: boolean;
}

/** `MixdownOptions` as the export commands fill them. */
export interface ExportMixOptions {
    path: string;
    sampleRate: number;
    startSec: number;
    /** `null`: the end of the project. */
    endSec: number | null;
    stretch: StretchSettings;
    output: OutputSpec;
    signal?: AbortSignal;
    /** The done fraction, 0 to 1. */
    onProgress?(fraction: number): void;
}

/** `MixdownResult`, as far as the export replies tell it. */
export interface ExportedMix {
    sampleRate: number;
    durationSec: number;
    bytesWritten: number;
}

/** `ClipPitchBatchProgress`. */
export interface PitchAnalysisProgress {
    currentClipName: string | null;
    completedClips: number;
    totalClips: number;
}

export interface SessionHost {
    fs: HostFs & HostFsWrite;
    /** `window.set_title`; absent in tests and headless use. */
    setWindowTitle?(title: string): void;
    /** Milliseconds since the Unix epoch (`now_unix_ms`); a clock is injectable for tests. */
    nowMs?(): number;
    /**
     * Stand-in for `AudioEngine::update_timeline`: called with every timeline the session
     * publishes. The DSP stage connects playback here.
     */
    onTimelinePublished?(tl: TimelineState): void;
    /**
     * Stand-in for `sync_metronome_config` + `refresh_metronome_schedule`: the engine's click
     * settings changed. The DSP stage connects playback here.
     */
    onMetronomeChanged?(metronome: MetronomeSettings): void;
    /** `pitch_analysis::cancel_syllable_analysis`: stop a running syllable analysis (stage F). */
    cancelSyllableAnalysis?(): void;
    /**
     * `pitch_analysis::maybe_schedule_pitch_orig` for a root track whose pitch line may need
     * (re)analysis. The DSP stage connects the analysis here. Returning `true` means analysis is
     * still pending (a parameter read reports it as `analysis_pending`).
     */
    schedulePitchOrig?(rootTrackId: string): unknown;
    /**
     * `compute_clip_pitch_midi`: a clip's analysed pitch curve (MIDI per frame at
     * `framePeriodMs`), or `null` when it can't be analysed. The DSP stage connects the
     * analysis here; without it no clip converts to a pitch reference.
     */
    clipPitchMidi?(clip: Clip, framePeriodMs: number): Promise<readonly number[] | null>;
    /** The analysed pitch of a clip's whole source at 5 ms per frame, if it is known by now. */
    clipSourcePitch?(clip: Clip): ArrayLike<number> | null;
    /** `get_clip_pitch_batch_progress`; `null` while nothing is analysed. */
    pitchAnalysisProgress?(): PitchAnalysisProgress | null;
    /** `clear_pitch_analysis_state`: another project replaces this one. */
    clearPitchAnalysis?(): void;
    /**
     * `pitch_ledger::assemble` + `apply_assembled_pitch` for a root: its original pitch line
     * re-assembled from the analysis cache after its pitch-reference notes changed (stage F).
     */
    assembleRootPitch?(tl: TimelineState, rootTrackId: string): void;
    /**
     * An audio clip's analysed pitch over its timeline span at `framePeriodMs`, for the MIDI
     * export (`compute_clip_pitch_midi` + `trim_and_resample_midi` + reverse, stage F); `null`
     * when it can't be analysed.
     */
    clipExportPitch?(clip: Clip, framePeriodMs: number): Promise<number[] | null>;
    /**
     * `editor::glue::bake_glue`: the plan's clips rendered into a temp WAV (stage F), or `null`
     * when the render failed. Without it a glue keeps the first clip's source. `stretch` is what
     * the project uses. A rejection cancels the glue (`dsp/dspHost.ts`).
     */
    bakeGlue?(
        tl: TimelineState,
        plan: GlueBakePlan,
        stretch: StretchSettings,
    ): Promise<BakedGlueSource | null>;
    /**
     * `render_mixdown_to_file`: the offline mix of `tl` written to `options.path` (stage F3).
     * Rejects with the kernel's message, or `export_cancelled` when `options.signal` aborts, and
     * then leaves no new file. Without it the export commands fail.
     */
    exportMix?(tl: TimelineState, options: ExportMixOptions): Promise<ExportedMix>;
    /** Playback (stage F4). Without it the transport commands fail. */
    player?: HostPlayer;
    /** A native "open file" dialog; `null` when the user cancels. */
    pickFile?(filter: { name: string; extensions: string[] }): Promise<string | null>;
    /** The system clipboard formats the interchange commands read. */
    clipboard?: HostClipboard;
    /**
     * `pitch_analysis::maybe_schedule_dyn_orig`: the energy channel of a root, which the
     * REAPER export of a timeline copy reads.
     */
    scheduleDynOrig?(rootTrackId: string): unknown;
    /**
     * Whether a pitch-editing engine can run (`world_vocoder::is_available` /
     * `nsf_hifigan_onnx::is_available`); absent means neither can.
     */
    pitchBackendAvailable?(engine: "world" | "nsf_hifigan"): boolean;
    /**
     * VocalShifter's clipboard folder (`std::env::temp_dir()/vocalshifter_tmp`), where it
     * leaves `.clb` parameter lines and `.clb.vshp` projects.
     */
    vocalShifterClipboardDir?: string;
    /**
     * Overrides the port of `channel_policy::apply_policy_to_clips` (`Session.applyChannelPolicy`),
     * e.g. to let the native kernel decode. Returns how many takes it rewrote.
     */
    applyChannelPolicy?(clips: Clip[]): Promise<number>;
    /**
     * `media::extract_audio_stream_to_wav`: one audio stream of a multi-stream video, written
     * to a WAV cache next to it. Without it, picking a stream fails the import.
     */
    extractAudioStream?(
        videoPath: string,
        streamIndex: number,
    ): Promise<{ ok: true; path: string } | { ok: false; error: string }>;
    /** `syllable::start_clip_syllables`: GAME analysis of a clip on a Compose root track. */
    startClipSyllables?(clipId: string): void;
    /**
     * `channel_scan::request_channel_scan`: the full-budget background scan that settles the
     * channel decisions an import left pending.
     */
    requestChannelScan?(): void;
    /** The system code page's encoding label (VocalShifter text); Shift-JIS when absent. */
    systemEncoding?: string;
    /**
     * The app config directory holding `app_config.json` (`AppState::config_dir`); without
     * one the settings commands use defaults and persist nothing.
     */
    configDir?: string;
    /**
     * `app_paths::local_data_dir`: the root of the unsaved-session media directories
     * (`<root>/unsaved/<session>`), where dropped media lands before a project is saved.
     */
    localDataDir?: string;
    /** The system temp directory, the last resort for dropped media. */
    tempDir?: string;
    /**
     * `resolve_documents_dir`: the user's documents folder, where `<ProjectFolder>` points for
     * an unsaved project (absent: `.`).
     */
    documentsDir?: string;
    /**
     * The machine and windowing side of the core commands: build identity, engine state,
     * safe-area insets, the logger (`platformCommands.ts`).
     */
    platform?: HostPlatform;
    /** The file pickers and the mobile workspace locations (`dialogCommands.ts`). */
    dialogs?: HostDialogs;
    /** Create, rename, trash, drives, decoding, the file manager (`fileBrowserCommands.ts`). */
    files?: HostFileOps;
    /** What the diagnostics bundle needs from the running app (stage G6). */
    diagnostics?: HostDiagnostics;
}

/** `hifishifter_clipboard`: the platform clipboard. */
export interface HostClipboard {
    /**
     * `system_clipboard::read_bytes`: the app's private slot (a project fragment or a
     * param-line JSON), null when it holds nothing of ours, or the platform's error.
     */
    readObject?(): Promise<{ ok: true; value: Uint8Array | null } | { ok: false; error: string }>;
    /**
     * `system_clipboard::write_bytes_with_reaper`: replaces the whole clipboard with the slot
     * bytes, the plain-text `summary` and, when given, REAPERMedia.
     */
    writeObject?(
        bytes: Uint8Array,
        summary: string,
        reaperMedia: Uint8Array | null,
    ): Promise<{ ok: true } | { ok: false; error: string }>;
    /** `system_clipboard::write_text`. */
    writeText?(text: string): Promise<{ ok: true } | { ok: false; error: string }>;
    /** `reaper_media::read_reaper_media`: the REAPERMedia bytes, or the platform's error code. */
    readReaperMedia(): Promise<{ ok: true; value: Uint8Array } | { ok: false; error: string }>;
    /** `has_reaper_clipboard`: whether the clipboard holds REAPERMedia data. */
    hasReaperMedia(): Promise<boolean>;
    /** `read_standard_midi_file`: the "Standard MIDI File" bytes, or the platform's error. */
    readStandardMidiFile?(): Promise<
        { ok: true; value: Uint8Array } | { ok: false; error: string }
    >;
    /**
     * `system_clipboard::read_bitmap_dib`: the clipboard bitmap (Windows `CF_DIB`), `null` when
     * there is none. Absent: Rust off Windows, which never has one.
     */
    readBitmap?(): Promise<
        | {
              ok: true;
              value: {
                  width: number;
                  height: number;
                  bitsPerPixel: number;
                  bytes: Uint8Array;
              } | null;
          }
        | { ok: false; error: string }
    >;
    /** `write_standard_midi_file`: replaces the clipboard with a Standard MIDI File. */
    writeStandardMidiFile?(bytes: Uint8Array): Promise<{ ok: true } | { ok: false; error: string }>;
}

export type SessionEventHandler = (payload: unknown) => void;

export class Session {
    timeline: TimelineState = defaultTimelineState();
    project: ProjectState = defaultProjectState();
    history: TimelineHistory = emptyHistory();
    settings: SessionSettings;
    readonly host: SessionHost;

    /** `timeline_version`: advances on every checkpoint (save compares it). */
    timelineVersion = 0;
    /** `payload_revision`: one monotonic sequence for every payload sent. */
    private payloadRevision = 0;
    /** `param_curve_revision`: advances only when parameters or geometry may have changed. */
    private paramCurveRevision = 0;
    /** `suppress_checkpoints`: inside an undo group. */
    private suppressCheckpoints = false;
    private readonly listeners = new Map<string, Set<SessionEventHandler>>();
    /**
     * `clipboard_midi_cache`: clipboard MIDI payloads by GUID, oldest first (at most
     * `CLIPBOARD_MIDI_CACHE_MAX`, see `midiFileCommands.ts`).
     */
    clipboardMidi: Array<[string, Uint8Array]> = [];
    /** The MIDI file summary cache, keyed by path, modification time and size, oldest first. */
    midiSummaryCache: Array<[string, unknown]> = [];
    /** `AppState::ui_locale`, as `set_ui_locale` normalized it. */
    uiLocale = "en-US";
    /** `FRONTEND_REPLAY_LINES` / `FRONTEND_REPLAY_SUPPRESSED`: the frontend log budget. */
    frontendLogLines = 0;
    frontendLogSuppressed = 0;

    constructor(host: SessionHost, settings: Partial<SessionSettings> = {}) {
        this.host = host;
        this.settings = { ...DEFAULT_SESSION_SETTINGS, ...settings };
    }

    /**
     * `channel_policy::apply_policy_to_clips`: the import channel policy on freshly imported
     * clips without channel authority (it decodes audio). Returns how many takes changed mode.
     */
    async applyChannelPolicy(clips: Clip[]): Promise<number> {
        if (this.host.applyChannelPolicy !== undefined) return this.host.applyChannelPolicy(clips);
        return applyPolicyToClips({ fs: this.host.fs }, clips, this.settings.channelImportPolicy);
    }

    now(): number {
        return this.host.nowMs ? this.host.nowMs() : Date.now();
    }

    // ── events ────────────────────────────────────────────────────────────────────────

    stretchSettings(): StretchSettings {
        const { project, settings } = this;
        return {
            algorithm: project.stretchAlgorithmOverride ?? settings.defaultStretchAlgorithm,
            hifiganMelStretch:
                project.hifiganMelStretchOverride ?? settings.defaultHifiganMelStretch,
        };
    }

    /** Subscribe to a backend event; returns the unsubscribe function. */
    listen(event: string, handler: SessionEventHandler): () => void {
        let set = this.listeners.get(event);
        if (!set) {
            set = new Set();
            this.listeners.set(event, set);
        }
        set.add(handler);
        return () => set.delete(handler);
    }

    emit(event: string, payload: unknown): void {
        for (const handler of [...(this.listeners.get(event) ?? [])]) handler(payload);
    }

    // ── payloads ──────────────────────────────────────────────────────────────────────

    /** `bump_timeline_version`. */
    bumpTimelineVersion(): number {
        this.paramCurveRevision += 1;
        this.timelineVersion += 1;
        return this.timelineVersion;
    }

    /** `next_payload_revision`. */
    nextPayloadRevision(): number {
        this.payloadRevision += 1;
        return this.payloadRevision;
    }

    private stamp(payload: TimelineStatePayload): TimelineStatePayload {
        payload.revision = this.nextPayloadRevision();
        payload.params_revision = this.paramCurveRevision;
        return payload;
    }

    /** `timeline_payload`: the versioned full payload. */
    timelinePayload(): TimelineStatePayload {
        return this.stamp(toPayload(this.timeline));
    }

    /** `timeline_payload_scoped`. */
    timelinePayloadScoped(clipIds: readonly string[]): TimelineStatePayload {
        return this.stamp(toPayloadScoped(this.timeline, clipIds));
    }

    /** `timeline_payload_lite`. */
    timelinePayloadLite(): TimelineStatePayload {
        return this.stamp(toPayloadLite(this.timeline));
    }

    /** `project_meta_payload`. */
    projectMetaPayload(): ProjectMetaPayload {
        return projectMetaPayload(this.project);
    }

    /** `publish_edit`: hand the timeline to playback and build its payload. */
    publishEdit(): TimelineStatePayload {
        this.host.onTimelinePublished?.(this.timeline);
        return this.timelinePayload();
    }

    /** `publish_edit_with_project`. */
    publishEditWithProject(): TimelineStatePayload {
        const payload = this.publishEdit();
        payload.project = this.projectMetaPayload();
        return payload;
    }

    /**
     * `commit_timeline`: checkpoint `op` -> `mutate` -> publish with the project meta.
     * Returns the payload and what `mutate` returned.
     */
    commitTimeline<R>(op: string, mutate: (tl: TimelineState) => R): [TimelineStatePayload, R] {
        this.checkpointTimeline(op);
        const out = mutate(this.timeline);
        return [this.publishEditWithProject(), out];
    }

    // ── window title and dirty flag ───────────────────────────────────────────────────

    /** `update_window_title`. */
    updateWindowTitle(): void {
        this.host.setWindowTitle?.(
            `HiFiShifter - ${this.project.name}${this.project.dirty ? "*" : ""}`,
        );
    }

    /** `param_curve_revision`, which parameter payloads report as `authority_revision`. */
    authorityRevision(): number {
        return this.paramCurveRevision;
    }

    /** `ParamHost::mark_dirty` for the app: parameters changed, the project is dirty. */
    markParamsDirty(): void {
        this.paramCurveRevision += 1;
        this.markProjectDirtyAndRetitle();
    }

    /** `mark_project_dirty_and_retitle`. */
    markProjectDirtyAndRetitle(): void {
        const wasClean = !this.project.dirty;
        this.project.dirty = true;
        if (wasClean) this.updateWindowTitle();
    }

    // ── undo history ──────────────────────────────────────────────────────────────────

    /** `checkpoint_timeline`: call before modifying the timeline. */
    checkpointTimeline(op: string): void {
        this.pushCheckpoint(op, null);
    }

    /** `checkpoint_block_layout`: a boundary-only step that invalidates no audio or curves. */
    checkpointBlockLayout(): void {
        if (this.suppressCheckpoints) return;
        checkpoint(
            this.history,
            this.timeline,
            HISTORY_OP.paramBlockEdit,
            () => this.project.notesMarkdown,
            this.now(),
        );
        this.emitHistoryState();
    }

    /** `push_checkpoint_with_notes`: `notes` is the notes text before this operation. */
    private pushCheckpoint(label: string, notes: string | null): void {
        if (this.suppressCheckpoints) {
            this.markProjectDirtyAndRetitle();
            return;
        }
        let supplied = notes;
        checkpoint(
            this.history,
            this.timeline,
            label,
            () => {
                const out = supplied ?? this.project.notesMarkdown;
                supplied = null;
                return out;
            },
            this.now(),
        );
        this.bumpTimelineVersion();
        this.emitHistoryState();
        this.markProjectDirtyAndRetitle();
    }

    /** `clear_history`: new / opened project. */
    clearHistory(): void {
        this.history.records = [];
        this.history.position = 0;
        this.history.startedAtMs = this.now();
        this.emitHistoryState();
    }

    historyDepths(): [number, number] {
        return historyDepths(this.history);
    }

    /** `history_step_is_open`: the current position is a step whose snapshot is pending. */
    historyStepIsOpen(): boolean {
        const record = this.history.records[this.history.position];
        return record !== undefined && record.state === null;
    }

    historyStateJson(): HistoryStatePayload {
        return historyStateJson(this.history, this.now());
    }

    /** `emit_history_state`. */
    emitHistoryState(): void {
        this.emit("history_state", this.historyStateJson());
    }

    /** `begin_undo_group`: one checkpoint now, none until `endUndoGroup`. */
    beginUndoGroup(label: string | null): TimelineStatePayload {
        if (this.suppressCheckpoints) {
            frontendLog("warn", "[undo] begin_undo_group while a previous group never ended");
        }
        this.suppressCheckpoints = false;
        this.pushCheckpoint(label ?? HISTORY_OP.batch, null);
        this.suppressCheckpoints = true;
        const payload = this.timelinePayload();
        payload.project = this.projectMetaPayload();
        const [undo, redo] = this.historyDepths();
        payload.undo_depth = undo;
        payload.redo_depth = redo;
        return payload;
    }

    /** `end_undo_group`. */
    endUndoGroup(): { ok: true } {
        if (!this.suppressCheckpoints)
            frontendLog("warn", "[undo] end_undo_group without an open group");
        this.suppressCheckpoints = false;
        return { ok: true };
    }

    /** `history_top_is_notes_edit`: the frontier step is an unsealed notes edit. */
    private historyTopIsNotesEdit(): boolean {
        if (this.project.notesHistorySealed) return false;
        return this.history.records[this.history.position]?.label === HISTORY_OP.editNotes;
    }

    /** `set_notes_markdown`: consecutive writes merge into one "edit notes" step. */
    setNotesMarkdown(markdown: string): void {
        if (!this.historyTopIsNotesEdit()) {
            this.pushCheckpoint(HISTORY_OP.editNotes, this.project.notesMarkdown);
        }
        if (this.project.notesMarkdown !== markdown) {
            this.project.notesMarkdown = markdown;
            this.project.dirty = true;
        }
        this.project.notesHistorySealed = false;
        this.emitHistoryState();
    }

    /** `seal_notes_history`: the next notes write starts a new step. */
    sealNotesHistory(): void {
        this.project.notesHistorySealed = true;
        this.emitHistoryState();
    }

    /** `set_project_save_undo_history`. */
    setProjectSaveUndoHistory(enabled: boolean): ProjectMetaPayload {
        if (this.project.saveUndoHistory !== enabled) {
            this.project.saveUndoHistory = enabled;
            this.markProjectDirtyAndRetitle();
        }
        return this.projectMetaPayload();
    }

    /** `record_param_selection_step`: frames, rounded; only on a parameter-curve step. */
    recordParamSelectionStep(
        before: Array<[number, number]>,
        after: Array<[number, number]>,
    ): { ok: true } | { ok: false; reason: string } {
        const record = this.history.records[this.history.position];
        if (!record) return { ok: false, reason: "no-step" };
        if (record.label !== HISTORY_OP.paramCurve)
            return { ok: false, reason: "step-is-not-param-curve" };
        const filtered = (ranges: Array<[number, number]>) =>
            ranges
                .map(([a, b]) => [Math.fround(a), Math.fround(b)] as [number, number])
                .filter(([a, b]) => Number.isFinite(a) && Number.isFinite(b))
                .map(
                    ([a, b]) =>
                        [roundHalfAway(a), roundHalfAway(Math.max(b, 0))] as [number, number],
                );
        record.paramSelection = { before: filtered(before), after: filtered(after) };
        return { ok: true };
    }

    /** `undo_timeline`. */
    undoTimeline(): TimelineStatePayload {
        return this.setHistoryPosition(Math.max(0, this.history.position - 1), "undo");
    }

    /** `redo_timeline`. */
    redoTimeline(): TimelineStatePayload {
        return this.setHistoryPosition(this.history.position + 1, "redo");
    }

    private refusedJump(): TimelineStatePayload {
        const [undo, redo] = this.historyDepths();
        const payload = this.timelinePayload();
        payload.project = this.projectMetaPayload();
        payload.ok = false;
        payload.undo_depth = undo;
        payload.redo_depth = redo;
        return payload;
    }

    /**
     * `set_history_position`: undo, redo and "jump to step N" share this entry. Out of range
     * or no movement answers `ok = false` with the authoritative depths.
     */
    setHistoryPosition(target: number, intent: HistoryJumpIntent): TimelineStatePayload {
        const h = this.history;
        if (target >= h.records.length || target === h.position) return this.refusedJump();
        const current = h.records[h.position];
        if (current) {
            current.state = structuredClone(this.timeline);
            if (current.notesMarkdown === null) current.notesMarkdown = this.project.notesMarkdown;
        }
        const targetState = h.records[target]?.state;
        if (!targetState) return this.refusedJump();
        const next = structuredClone(targetState);
        const live = this.timeline;
        // Analysis results are not undoable: carry the live ones into the restored snapshot.
        carryAnalysisForward(live, next, DEFAULT_FRAME_PERIOD_MS);
        // Block-edit revisions stay monotonic across both sides' roots.
        const roots = new Set([
            ...Object.keys(live.params_by_root_track),
            ...Object.keys(next.params_by_root_track),
        ]);
        for (const root of [...roots].sort()) {
            if (!next.tracks.some((t) => t.id === root)) continue;
            const targetRev = next.params_by_root_track[root]?.param_block_edits.revision ?? 0;
            const liveRev = live.params_by_root_track[root]?.param_block_edits.revision ?? 0;
            const entry = (next.params_by_root_track[root] ??= defaultTrackParams());
            entry.param_block_edits.revision =
                Math.max(entry.param_block_edits.revision, targetRev, liveRev) + 1;
        }
        // Block views are derived caches valid only where they were made.
        for (const params of Object.values(next.params_by_root_track))
            params.param_block_view = null;
        const layoutOnly = timelineEqualExceptBlocks(live, next);
        this.timeline = next;
        h.position = target;
        const targetNotes = h.records[target]?.notesMarkdown ?? null;
        if (targetNotes !== null) this.project.notesMarkdown = targetNotes;
        const selection = paramSelectionRestoreFor(h, target, intent);
        const [undo, redo] = historyDepths(h);
        if (!layoutOnly) this.bumpTimelineVersion();
        this.emitHistoryState();
        this.syncProjectRecordFromTempoMap();
        if (!layoutOnly) this.host.onTimelinePublished?.(this.timeline);
        const payload = this.timelinePayload();
        payload.project = this.projectMetaPayload();
        payload.undo_depth = undo;
        payload.redo_depth = redo;
        payload.notes_markdown = targetNotes;
        payload.param_selection_restore = selection;
        return payload;
    }

    /**
     * `sync_project_record_from_tempo_map`: the tempo map's first point is the project's BPM,
     * time signature and scale. Writes (and marks dirty) only on a change.
     */
    syncProjectRecordFromTempoMap(): void {
        const tl = this.timeline;
        const p = this.project;
        const first = tl.tempo_map?.[0];
        if (!first) return;
        let changed = false;
        const bpm = Math.min(Math.max(first.bpm, 10), 960);
        if (Math.abs(tl.bpm - bpm) > 1e-9) {
            tl.bpm = bpm;
            changed = true;
        }
        const beats = Math.min(Math.max(first.numerator ?? 4, 1), 32);
        if (p.beatsPerBar !== beats) {
            p.beatsPerBar = beats;
            changed = true;
        }
        const denominator =
            first.denominator !== null && isValidDenominator(first.denominator)
                ? first.denominator
                : p.timeSignatureDenominator;
        if (p.timeSignatureDenominator !== denominator) {
            p.timeSignatureDenominator = denominator;
            changed = true;
        }
        const scale = first.scale;
        if (scale !== null) {
            if (scale.key !== null) {
                if (p.baseScale !== scale.key || p.useCustomScale) {
                    p.baseScale = scale.key;
                    p.useCustomScale = false;
                    p.customScale = null;
                    changed = true;
                }
                const notes = scaleNotesForKey(scale.key);
                if (notes !== null) tl.project_scale_notes = notes;
            } else if (scale.notes !== null) {
                const normalized = [...new Set(scale.notes.map((n) => n % 12))].sort(
                    (a, b) => a - b,
                );
                if (normalized.length > 0) {
                    const name =
                        scale.name !== null && scale.name.trim().length > 0
                            ? scale.name
                            : "Custom Scale";
                    const same =
                        p.useCustomScale &&
                        p.customScale !== null &&
                        p.customScale.name === name &&
                        p.customScale.notes.join(",") === normalized.join(",");
                    if (!same) {
                        p.customScale = {
                            id: p.customScale !== null ? p.customScale.id : newId("cs"),
                            name,
                            notes: [...normalized],
                        };
                        p.useCustomScale = true;
                        changed = true;
                    }
                    tl.project_scale_notes = normalized;
                }
            }
        }
        if (changed) p.dirty = true;
    }
}

/** Rust `f32::round`: half away from zero. */
function roundHalfAway(v: number): number {
    return Math.fround(Math.sign(v) * Math.round(Math.abs(v)));
}

function defaultTrackParams(): TrackParamsState {
    return typeDefault("TrackParamsState") as TrackParamsState;
}

/**
 * `carry_analysis_forward`: syllable analysis is derived from the media, not an edit, so a
 * restored snapshot keeps the live analysis wherever the source still matches.
 */
function carryAnalysisForward(
    live: TimelineState,
    restored: TimelineState,
    framePeriodMs: number,
): void {
    for (const clip of restored.clips) {
        const liveClip = live.clips.find((c) => c.id === clip.id);
        if (!liveClip) continue;
        const digest = sourceDigest(clip, framePeriodMs);
        for (const take of clip.takes) {
            const liveTake = liveClip.takes.find((t) => t.id === take.id);
            const analysis = liveTake?.syllable_analysis;
            if (!liveTake || !analysis) continue;
            if (analysis.source_digest !== digest) continue;
            take.syllable_analysis = structuredClone(analysis);
            if (take.game_block_baseline === null)
                take.game_block_baseline = structuredClone(liveTake.game_block_baseline);
        }
    }
}
