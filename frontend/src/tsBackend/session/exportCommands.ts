/**
 * Port of the audio export commands (`commands/synth.rs`): the defaults of the dialog, the plan
 * it previews, the project / separated / quick exports and the two older save commands. The mix
 * and its encoding are `SessionHost.exportMix` (`dsp/dspHost.ts`).
 */

import { decode, SerdeError, typeDefault } from "../serde/codec.ts";
import { toIpcValue } from "../serde/ipcValue.ts";
import type {
    ExportSettings,
    OutputFormat,
    OutputSpec,
    TimelineState,
} from "../serde/kernelSchema.gen.ts";
import type { Wire } from "../serde/wire.ts";
import { loadConfig, rustTrim, updateConfig } from "../kernel/appConfig.ts";
import {
    exportRange,
    fillTokens,
    formatTime,
    indexWidth,
    quickExportScene,
    resolveSeparatedTargets,
    subtreeIds,
    tracksScene,
    uniqueExportFileName,
    type NameContext,
    type ResolvedTarget,
    type SeparatedTarget,
} from "../kernel/exportPlan.ts";
import {
    applyOutputSpecToSettings,
    normalizeExportBitDepth,
    normalizeExportSampleRate,
    outputName,
    persistedOutputSpec,
    resolveOutputSpec,
    snapSampleRateForFormat,
    withFormatExtension,
} from "../kernel/exportSpec.ts";
import { PathOps } from "../kernel/host.ts";
import { localNow, sanitizeFileNameSegment } from "../kernel/strftime.ts";
import { index, num, requireString, str, type CommandArgs } from "./args.ts";
import { resolveProjectFolder, resolveProjectName } from "./autoBackupCommands.ts";
import type { ExportedMix, Session } from "./session.ts";
import { configEnv } from "./settingsCommands.ts";

type Reply = Record<string, unknown>;
type Fields = Record<string, unknown>;

const CANCELLED = "export_cancelled";
const TARGET_EXISTS = "export_target_exists";
const DEFAULT_PROJECT_NAME = "<ProjectName>.wav";
const DEFAULT_SEPARATED_NAME = "<ExportIndex>_<TrackName>.wav";
/** The rate and format of `save_synthesized` and `save_separated`. */
const SAVE_RATE = 44_100;

const errorText = (e: unknown): string => (e instanceof Error ? e.message : String(e));
const opsOf = (s: Session): PathOps => new PathOps(s.host.fs.flavor);
const nowOf = (s: Session) => localNow(s.now());
/** A template field: trimmed, `null` when absent or blank. */
const template = (v: unknown): string | null => rustTrim(str(v) ?? "") || null;

// ── Request ──────────────────────────────────────────────────────────────────────────────

interface ExportRequest {
    mode: "project" | "separated";
    range: Parameters<typeof exportRange>[1];
    projectOutputDir: string | null;
    projectFileName: string | null;
    projectOutputPath: string | null;
    separatedOutputDir: string | null;
    separatedNamePattern: string;
    targets: SeparatedTarget[];
    overwrite: Set<string>;
    skip: Set<string>;
    sampleRate: number | null;
    bitDepth: number | null;
    format: OutputFormat | null;
    encoder: OutputSpec | null;
}

const invalid = (what: string): never => {
    throw new Error(`invalid args: \`request\`: ${what}`);
};

const fields = (v: unknown, what: string): Fields =>
    typeof v === "object" && v !== null && !Array.isArray(v)
        ? (v as Fields)
        : invalid(`${what} must be an object`);

function list(v: unknown, what: string): unknown[] {
    if (v === undefined) return [];
    return Array.isArray(v) ? v : invalid(`${what} must be an array`);
}

const strings = (v: unknown, what: string): string[] =>
    list(v, what).map((x) => str(x) ?? invalid(`${what} must hold strings`));

/** An `Option<T>` of a kernel type. */
function optional<T>(type: string, v: unknown): T | null {
    if (v === undefined || v === null) return null;
    try {
        return decode(type, v as Wire) as T;
    } catch (e) {
        if (e instanceof SerdeError) return invalid(e.message);
        throw e;
    }
}

/** `normalize_path_key`: how two spellings of a path are compared. */
function pathKey(session: Session, path: string): string {
    const key = path.replaceAll("\\", "/");
    if (session.host.fs.flavor === "posix") return key;
    return key.replace(/[A-Z]/g, (c) => c.toLowerCase());
}

function readRequest(session: Session, args: CommandArgs): ExportRequest {
    const r = fields(args?.request, "it");
    const range = fields(r.range, "range");
    const { mode } = r;
    const { kind } = range;
    if (mode !== "project" && mode !== "separated") return invalid("unknown mode");
    if (kind !== "all" && kind !== "custom") return invalid("unknown range kind");
    const keys = (v: unknown, what: string) =>
        new Set(strings(v, what).map((p) => pathKey(session, p)));
    return {
        mode,
        range: { kind, startSec: num(range.startSec), endSec: num(range.endSec) },
        projectOutputDir: template(r.projectOutputDir),
        projectFileName: template(r.projectFileName),
        projectOutputPath: template(r.projectOutputPath),
        separatedOutputDir: template(r.separatedOutputDir),
        separatedNamePattern: template(r.separatedNamePattern) ?? DEFAULT_SEPARATED_NAME,
        targets: list(r.separatedTargets, "separatedTargets").map((v) => {
            const t = fields(v, "a target");
            const kind = t.kind === "main" ? "root" : t.kind;
            if (kind !== "root" && kind !== "sub") return invalid("unknown target kind");
            return { kind, trackId: str(t.trackId) ?? invalid("a target needs a trackId") };
        }),
        overwrite: keys(r.overwriteExistingPaths, "overwriteExistingPaths"),
        skip: keys(r.skipExistingPaths, "skipExistingPaths"),
        sampleRate: index(r.sampleRate),
        bitDepth: index(r.bitDepth),
        format: optional("OutputFormat", r.format),
        encoder: optional("OutputSpec", r.encoder),
    };
}

// ── Settings and paths ───────────────────────────────────────────────────────────────────

async function loadExportSettings(session: Session): Promise<ExportSettings> {
    const env = configEnv(session);
    return env === null
        ? (typeDefault("ExportSettings") as ExportSettings)
        : (await loadConfig(env)).export;
}

/** `persist_successful_export_settings`. */
async function persistExport(
    session: Session,
    templates: Partial<ExportSettings>,
    sampleRate: number,
    output: OutputSpec,
): Promise<void> {
    const env = configEnv(session);
    if (env === null) return;
    await updateConfig(env, (cfg) => {
        Object.assign(cfg.export, templates);
        cfg.export.sample_rate = normalizeExportSampleRate(sampleRate);
        applyOutputSpecToSettings(cfg.export, output);
    });
}

/** The two project tokens and the time specifiers of a folder or file template. */
const resolveTemplate = (session: Session, text: string): string =>
    formatTime(
        rustTrim(
            fillTokens(text, {
                ProjectName: resolveProjectName(session),
                ProjectFolder: resolveProjectFolder(session),
            }),
        ),
        nowOf(session),
    );

/** A file name template as one path segment with the format's extension. */
function resolveFileName(
    session: Session,
    text: string,
    fallback: string,
    format: OutputFormat,
): string {
    const name = sanitizeFileNameSegment(resolveTemplate(session, text));
    return withFormatExtension(name === "" ? fallback : name, format);
}

interface ProjectOutput {
    path: string;
    /** What the settings store after the export: the templates, not the resolved names. */
    dir: string;
    name: string;
}

/** `resolve_project_output_path`. */
function projectOutput(session: Session, r: ExportRequest, format: OutputFormat): ProjectOutput {
    const ops = opsOf(session);
    if (r.projectOutputDir !== null) {
        const dir = resolveTemplate(session, r.projectOutputDir);
        if (rustTrim(dir) === "") throw new Error("project_output_dir resolves to empty path");
        const name = r.projectFileName ?? DEFAULT_PROJECT_NAME;
        const file = resolveFileName(session, name, resolveProjectName(session), format);
        return { path: ops.join(dir, file), dir: r.projectOutputDir, name };
    }
    if (r.projectOutputPath === null)
        throw new Error("project_output_dir and project_file_name are required");
    const path = r.projectOutputPath;
    return { path, dir: ops.parent(path) ?? "", name: ops.fileName(path) ?? "output.wav" };
}

const nameContext = (
    session: Session,
    pattern: string,
    format: OutputFormat,
): Omit<NameContext, "time"> => ({
    ops: opsOf(session),
    pattern,
    projectName: resolveProjectName(session),
    indexWidth: indexWidth(session.timeline.tracks),
    format,
    used: new Set(),
});

/** `create_dir_all` with the commands' message. */
async function createDir(session: Session, dir: string | null): Promise<void> {
    if (dir === null || dir === "") return;
    try {
        await session.host.fs.createDirAll?.(dir);
    } catch (e) {
        throw new Error(`Cannot create directory: ${errorText(e)}`, { cause: e });
    }
}

// ── Defaults and plan ────────────────────────────────────────────────────────────────────

/** `get_export_audio_defaults`. */
export async function getExportAudioDefaults(session: Session): Promise<Reply> {
    const s = await loadExportSettings(session);
    const output = persistedOutputSpec(s);
    return {
        ok: true,
        projectName: resolveProjectName(session),
        documentsDir: session.host.documentsDir ?? ".",
        projectOutputDir: template(s.project_output_dir) ?? "<ProjectFolder>",
        projectFileName: template(s.project_file_name) ?? DEFAULT_PROJECT_NAME,
        separatedOutputDir:
            template(s.separated_output_dir) ??
            opsOf(session).join("<ProjectFolder>", "<ProjectName>"),
        separatedFileName: template(s.separated_file_name_pattern) ?? DEFAULT_SEPARATED_NAME,
        sampleRate: normalizeExportSampleRate(s.sample_rate),
        bitDepth: normalizeExportBitDepth(s.bit_depth),
        format: outputName(output.format),
        encoder: toIpcValue("OutputSpec", output),
    };
}

/** `preview_export_audio_plan`: the files an export would write, and which exist already. */
export async function previewExportAudioPlan(session: Session, args: CommandArgs): Promise<Reply> {
    const r = readRequest(session, args);
    const { format } = resolveOutputSpec(r, await loadExportSettings(session));
    let targets: { trackId: string | null; path: string }[];
    try {
        targets = planTargets(session, r, format);
    } catch {
        return { ok: false, mode: r.mode, targets: [], existingPaths: [] };
    }
    const existingPaths: string[] = [];
    for (const { path } of targets)
        if (await session.host.fs.exists(path)) existingPaths.push(path);
    return { ok: true, mode: r.mode, targets, existingPaths };
}

function planTargets(session: Session, r: ExportRequest, format: OutputFormat) {
    if (r.mode === "project")
        return [{ trackId: null, path: projectOutput(session, r, format).path }];
    if (r.separatedOutputDir === null) throw new Error("separated_output_dir is required");
    const dir = resolveTemplate(session, r.separatedOutputDir);
    const names = nameContext(session, r.separatedNamePattern, format);
    return resolveSeparatedTargets(session.timeline.tracks, r.targets).map((target, i) => ({
        trackId: target.track.id,
        path: names.ops.join(
            dir,
            uniqueExportFileName({ ...names, time: nowOf(session) }, target, i),
        ),
    }));
}

// ── Export ───────────────────────────────────────────────────────────────────────────────

/** The running exports that `cancel_export_audio` stops. */
const running = new WeakMap<Session, Set<AbortController>>();

/** `cancel_export_audio`. */
export function cancelExportAudio(session: Session): Reply {
    const exports = running.get(session) ?? new Set<AbortController>();
    const active = exports.size > 0;
    for (const controller of exports) controller.abort();
    return { ok: true, active };
}

interface Render {
    path: string;
    sampleRate: number;
    startSec: number;
    endSec: number | null;
    output: OutputSpec;
    signal?: AbortSignal;
    onProgress?(fraction: number): void;
}

async function render(session: Session, tl: TimelineState, r: Render): Promise<ExportedMix> {
    const { exportMix } = session.host;
    if (exportMix === undefined) throw new Error("audio export is not available");
    const stretch =
        session.project.stretchAlgorithmOverride ?? session.settings.defaultStretchAlgorithm;
    return exportMix(tl, { ...r, stretch });
}

const mixReply = (mix: ExportedMix) => ({
    sample_rate: mix.sampleRate,
    num_samples: Math.round(mix.durationSec * mix.sampleRate),
});

type Emit = (active: boolean, progress: number | null, current: number) => void;
function progressEmitter(session: Session, mode: ExportRequest["mode"], total: number): Emit {
    return (active, progress, current) =>
        session.emit("export_audio_progress", { active, mode, progress, current, total });
}

/** `export_audio_advanced`. */
export async function exportAudioAdvanced(session: Session, args: CommandArgs): Promise<Reply> {
    const r = readRequest(session, args);
    const controller = new AbortController();
    const exports = running.get(session) ?? new Set();
    running.set(session, exports.add(controller));
    try {
        const output = resolveOutputSpec(r, await loadExportSettings(session));
        // The project may be edited while the export runs.
        const tl = structuredClone(session.timeline);
        let range: [number, number];
        try {
            range = exportRange(tl, r.range);
        } catch (e) {
            return { ok: false, error: errorText(e) };
        }
        const job: Job = {
            session,
            request: r,
            tl,
            render: {
                sampleRate: normalizeExportSampleRate(r.sampleRate ?? 44_100),
                startSec: range[0],
                endSec: range[1],
                output,
                signal: controller.signal,
            },
        };
        return await (r.mode === "project" ? exportProject(job) : exportSeparated(job));
    } finally {
        exports.delete(controller);
    }
}

interface Job {
    session: Session;
    request: ExportRequest;
    tl: TimelineState;
    render: Omit<Render, "path" | "onProgress">;
}

/** What to do about a file that is there already. */
async function existing(job: Job, path: string): Promise<"none" | "skip" | "overwrite" | "error"> {
    const { session, request } = job;
    if (!(await session.host.fs.exists(path))) return "none";
    const key = pathKey(session, path);
    if (request.skip.has(key)) return "skip";
    return request.overwrite.has(key) ? "overwrite" : "error";
}

async function exportProject(job: Job): Promise<Reply> {
    const { session, request, render: options } = job;
    const { output, sampleRate } = options;
    const reply = { ok: false, mode: "project" };
    const emit = progressEmitter(session, "project", 1);
    let target: ProjectOutput;
    try {
        target = projectOutput(session, request, output.format);
    } catch (e) {
        return { ...reply, error: errorText(e) };
    }
    const { path } = target;
    const output_dir = opsOf(session).parent(path) ?? "";
    try {
        await createDir(session, output_dir);
    } catch (e) {
        return { ...reply, path, error: errorText(e) };
    }
    const there = await existing(job, path);
    if (there === "error") return { ...reply, path, error: TARGET_EXISTS };
    if (there === "skip") {
        emit(false, 1, 1);
        return { ...reply, ok: true, path, output_dir, skipped: true };
    }

    emit(true, 0, 0);
    let mix: ExportedMix;
    try {
        const onProgress = (fraction: number) => emit(true, fraction, 1);
        mix = await render(session, job.tl, { ...options, path, onProgress });
    } catch (e) {
        const error = errorText(e);
        const cancelled = error === CANCELLED;
        // A cancelled export reports no value: 1 would show as done.
        emit(false, cancelled ? null : 1, 1);
        return { ...reply, path, ...(cancelled ? { cancelled } : {}), error };
    }
    const templates = { project_output_dir: target.dir, project_file_name: target.name };
    await persistExport(session, templates, sampleRate, output);
    emit(false, 1, 1);
    return {
        ok: true,
        mode: "project",
        cache_reused: 0,
        cache_stored: 0,
        path,
        output_dir,
        format: outputName(output.format),
        ...mixReply(mix),
        bytes_written: mix.bytesWritten,
    };
}

async function exportSeparated(job: Job): Promise<Reply> {
    const { session, request, tl, render: options } = job;
    const { output, sampleRate } = options;
    if (request.separatedOutputDir === null)
        return { ok: false, error: "separated_output_dir is required" };
    let outputDir: string;
    let targets: ResolvedTarget[];
    try {
        outputDir = resolveTemplate(session, request.separatedOutputDir);
        if (rustTrim(outputDir) === "") throw new Error("Invalid separated_output_dir");
        if (!(await session.host.fs.exists(outputDir))) await createDir(session, outputDir);
        targets = resolveSeparatedTargets(tl.tracks, request.targets);
        if (targets.length === 0) throw new Error("No separated export targets selected");
    } catch (e) {
        return { ok: false, error: errorText(e) };
    }

    const total = targets.length;
    const emit = progressEmitter(session, "separated", total);
    const names = nameContext(session, request.separatedNamePattern, output.format);
    const tracks: Reply[] = [];
    let cancelled = false;
    emit(true, 0, 0);
    for (const [i, target] of targets.entries()) {
        const { track } = target;
        const about = { track_id: track.id, track_index: target.trackIndex, name: track.name };
        if (options.signal?.aborted) {
            cancelled = true;
            tracks.push({ ...about, ok: false, cancelled, error: CANCELLED });
            break;
        }
        const relative = uniqueExportFileName({ ...names, time: nowOf(session) }, target, i);
        const path = names.ops.join(outputDir, relative);
        const entry = { ...about, track_type: target.kind === "root" ? "Root" : "Sub", path };
        try {
            await createDir(session, names.ops.parent(path));
        } catch (e) {
            tracks.push({ ...entry, ok: false, error: errorText(e) });
            continue;
        }
        const there = await existing(job, path);
        if (there === "skip") tracks.push({ ...entry, ok: true, skipped: true });
        else if (there === "error") tracks.push({ ...entry, ok: false, error: TARGET_EXISTS });
        else {
            try {
                const onProgress = (f: number) => emit(true, (i + f) / total, i + 1);
                const scene = tracksScene(tl, target.includedTrackIds);
                const mix = await render(session, scene, { ...options, path, onProgress });
                tracks.push({
                    ...entry,
                    ok: true,
                    format: outputName(output.format),
                    ...mixReply(mix),
                    bytes_written: mix.bytesWritten,
                });
            } catch (e) {
                const error = errorText(e);
                cancelled = error === CANCELLED;
                tracks.push({ ...entry, ok: false, cancelled, error });
                if (cancelled) break;
            }
        }
        emit(true, (i + 1) / total, i + 1);
    }

    const ok = tracks.every((t) => t.ok === true);
    if (ok) {
        const templates = {
            separated_output_dir: request.separatedOutputDir,
            separated_file_name_pattern: request.separatedNamePattern,
        };
        await persistExport(session, templates, sampleRate, output);
    }
    emit(false, cancelled ? null : 1, total);
    return {
        ok,
        mode: "separated",
        cache_reused: 0,
        cache_stored: 0,
        cancelled,
        count: tracks.length,
        tracks,
        output_dir: outputDir,
    };
}

/** `quick_export_selected_clips`. */
export async function quickExportSelectedClips(
    session: Session,
    args: CommandArgs,
): Promise<Reply> {
    const r = fields(args?.request, "it");
    const clipIds = strings(r.clipIds, "clipIds");
    const dirTemplate = rustTrim(str(r.outputDir) ?? invalid("outputDir must be a string"));
    const nameTemplate = rustTrim(str(r.fileName) ?? invalid("fileName must be a string"));
    const format = optional<OutputFormat>("OutputFormat", r.format);
    if (dirTemplate === "") return { ok: false, error: "quick_export_output_dir_required" };
    if (nameTemplate === "") return { ok: false, error: "quick_export_file_name_required" };

    let quick: ReturnType<typeof quickExportScene>;
    try {
        quick = quickExportScene(structuredClone(session.timeline), clipIds);
    } catch (e) {
        return { ok: false, error: errorText(e) };
    }
    const settings = await loadExportSettings(session);
    const output = persistedOutputSpec(settings);
    output.format = format ?? output.format;
    const sampleRate = snapSampleRateForFormat(
        output.format,
        normalizeExportSampleRate(settings.sample_rate),
    );
    const dir = resolveTemplate(session, dirTemplate);
    if (rustTrim(dir) === "") return { ok: false, error: "quick_export_output_dir_required" };
    const fallback = `${resolveProjectName(session)}_quick_export`;
    const ops = opsOf(session);
    const path = ops.join(dir, resolveFileName(session, nameTemplate, fallback, output.format));
    const output_dir = ops.parent(path) ?? "";
    try {
        await createDir(session, output_dir);
        const { scene, startSec, endSec } = quick;
        const mix = await render(session, scene, { path, sampleRate, startSec, endSec, output });
        await persistExport(session, { project_output_dir: dirTemplate }, sampleRate, output);
        return {
            ok: true,
            path,
            output_dir,
            format: outputName(output.format),
            ...mixReply(mix),
            duration_sec: mix.durationSec,
            bytes_written: mix.bytesWritten,
        };
    } catch (e) {
        return { ok: false, path, error: errorText(e) };
    }
}

// ── The older save commands: always 32-bit float WAV at 44.1 kHz ─────────────────────────

const renderSave = (session: Session, tl: TimelineState, path: string) =>
    render(session, tl, {
        path,
        sampleRate: SAVE_RATE,
        startSec: 0,
        endSec: null,
        output: typeDefault("OutputSpec") as OutputSpec,
    });

/** `save_synthesized`: the whole project into one file. */
export async function saveSynthesized(session: Session, args: CommandArgs): Promise<Reply> {
    const path = requireString(args, "outputPath");
    try {
        const mix = await renderSave(session, structuredClone(session.timeline), path);
        return { ok: true, path, ...mixReply(mix) };
    } catch (e) {
        return { ok: false, path, error: errorText(e) };
    }
}

/** `save_separated`: one file for every root track that is not muted. */
export async function saveSeparated(session: Session, args: CommandArgs): Promise<Reply> {
    const outputDir = requireString(args, "outputDir");
    const tl = structuredClone(session.timeline);
    try {
        if (!(await session.host.fs.exists(outputDir))) await createDir(session, outputDir);
    } catch (e) {
        return { ok: false, error: errorText(e) };
    }
    const roots = tl.tracks.filter((t) => t.parent_id === null);
    if (roots.length === 0) return { ok: false, error: "No root tracks found" };
    const heard = roots.filter((t) => !t.muted);
    const width = String(Math.max(heard.length - 1, 0)).length;
    const tracks: Reply[] = [];
    for (const [i, root] of heard.entries()) {
        const included = subtreeIds(tl.tracks, root);
        for (const t of tl.tracks) if (t.muted) included.delete(t.id);
        const name = sanitizeFileNameSegment(root.name) || `track_${root.id}`;
        const path = opsOf(session).join(
            outputDir,
            `${String(i).padStart(width, "0")}_${name}.wav`,
        );
        const about = { track_id: root.id, name: root.name };
        try {
            const mix = await renderSave(session, tracksScene(tl, included), path);
            tracks.push({ ...about, path, ok: true, ...mixReply(mix) });
        } catch (e) {
            tracks.push({ ...about, ok: false, error: errorText(e) });
        }
    }
    return {
        ok: tracks.every((t) => t.ok === true),
        count: tracks.length,
        tracks,
        output_dir: outputDir,
    };
}
