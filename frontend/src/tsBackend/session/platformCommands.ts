/**
 * Ports of the app's core and platform commands (src-tauri `commands/core.rs`,
 * `surface_commands.rs`, `log_settings.rs`, the logging half of `diagnostics.rs` and
 * `close_window`). What only the machine knows (build identity, playback state, safe-area
 * insets, where logs live) comes from `SessionHost.platform`; the rules (locale
 * normalization, transport and tempo, the surface capability table, the log policy matrix,
 * frontend log-line shaping and its replay budget) are ported here.
 */

import {
    LOG_POLICY_VERSION,
    logField,
    logPolicy,
    parseLogVerbosity,
    stripLogPrefix,
    type LogVerbosity,
} from "../kernel/logPolicy.ts";
import { clamp } from "../kernel/numeric.ts";
import { bool, num, requireString, str, type CommandArgs } from "./args.ts";
import type { Session } from "./session.ts";

type Payload = Record<string, unknown>;

export type OsId = "windows" | "macos" | "linux" | "android" | "ios";

export interface SafeAreaInsets {
    top: number;
    right: number;
    bottom: number;
    left: number;
}

/** What the build stamped in (`build_info`): `commit` / `repoUrl` are null when unknown. */
export interface BuildIdentity {
    version: string;
    commit: string | null;
    commitShort: string | null;
    dirty: boolean;
    repoUrl: string | null;
}

/** The engine and model state `runtime_info` reports (`AppState.runtime` + the engine). */
export interface RuntimeState {
    device: string;
    modelLoaded: boolean;
    audioLoaded: boolean;
    hasSynthesized: boolean;
    isPlaying: boolean | null;
    playbackTarget: string | null;
    gpuBackend: string;
}

/** The host's logger: where lines go and what it has written (`crate::logging`). */
export interface HostLogging {
    /** The level in force and where it came from (`log_policy::policy` / `source`). */
    current(): { verbosity: LogVerbosity; source: "default" | "persisted" | "env" | "cli" };
    /** `log_settings::load_or_default().verbosity`. */
    persistedVerbosity(): LogVerbosity;
    /** `log_policy::apply(level, Persisted)`: persist and hot-switch; false when saving failed. */
    apply(level: LogVerbosity): boolean;
    /** Log files and logger health (`logging::log_file_stats`, `log_policy` status). */
    status(): {
        logDir: string | null;
        logFile: string | null;
        files: Array<{ name: string; bytes: number; modifiedAt: number | null }>;
        totalBytes: number;
        loggingHealthy: boolean;
        hostLoggerOwned: boolean;
        lastError: string | null;
        overrideHint: string | null;
        sessionId: string;
        recentChanges: Array<{ at: number; from: LogVerbosity; to: LogVerbosity; source: string }>;
    };
    /** One line through the `log` facade with target `frontend`. */
    write(level: "error" | "warn" | "info" | "debug", line: string): void;
    /** `logging::flush_logs`. */
    flush?(): void;
}

export interface HostPlatform {
    /** `platform::os()`; the form factor follows (Android and iOS are mobile). */
    os: OsId;
    /** The app version and git identity (`build_info::about_payload`). */
    build?: BuildIdentity;
    runtime?(): RuntimeState;
    /** `take_pending_startup_project_path`: a project the OS asked us to open at launch. */
    takeStartupProjectPath?(): string | null;
    /** `mark_frontend_ready`: earlier "open this project" requests can now be delivered. */
    markFrontendReady?(): void;
    closeWindow?(): void;
    /** `platform::native::insets`: the window's safe-area insets, CSS px. */
    insets?(): Promise<SafeAreaInsets>;
    /** `platform::native::set_system_bars`: status / navigation bar icons for a dark theme. */
    setSystemBars?(dark: boolean): Promise<void>;
    logging?: HostLogging;
    /** Opens a path in the system file manager (`opener::open_path`). */
    openPath?(path: string): Promise<{ ok: true } | { ok: false; error: string }>;
    /** `fs::create_dir_all` for the log directory before opening it. */
    createDirAll?(path: string): Promise<void>;
    /** `AudioEngine::seek_sec`. */
    seekSec?(sec: number): void;
    /** `refresh_metronome_schedule` after a BPM change. */
    refreshMetronome?(): void;
}

const isMobile = (os: OsId): boolean => os === "android" || os === "ios";

/** `ping`. */
export function ping(): Payload {
    return { ok: true, message: "pong" };
}

function aboutPayload(session: Session, host: string): Payload {
    const build = session.host.platform?.build;
    return {
        version: build?.version ?? "",
        commit: build?.commit ?? null,
        commitShort: build?.commitShort ?? null,
        dirty: build?.dirty ?? false,
        repoUrl: build?.repoUrl ?? null,
        host,
    };
}

/** `get_about_info`. */
export function getAboutInfo(session: Session): Payload {
    return aboutPayload(session, "standalone");
}

/** `get_runtime_info`: the engine state when the host has one, else nothing loaded. */
export function getRuntimeInfo(session: Session): Payload {
    const rt = session.host.platform?.runtime?.();
    return {
        ok: true,
        device: rt?.device ?? "tauri",
        model_loaded: rt?.modelLoaded ?? false,
        audio_loaded: rt?.audioLoaded ?? false,
        has_synthesized: rt?.hasSynthesized ?? false,
        is_playing: rt === undefined ? false : rt.isPlaying,
        playback_target: rt?.playbackTarget ?? null,
        timeline: null,
        gpu_backend: rt?.gpuBackend ?? "",
        build: aboutPayload(session, ""),
    };
}

/** `consume_startup_project_path`. */
export function consumeStartupProjectPath(session: Session): Payload {
    return { ok: true, path: session.host.platform?.takeStartupProjectPath?.() ?? null };
}

/** `mark_frontend_ready`. */
export function markFrontendReady(session: Session): Payload {
    session.host.platform?.markFrontendReady?.();
    return { ok: true };
}

/** `close_window`. */
export function closeWindow(session: Session): Payload {
    session.host.platform?.closeWindow?.();
    return { ok: true };
}

/** `set_ui_locale`: one of the four UI locales, en-US for anything unknown. */
export function setUiLocale(session: Session, args: CommandArgs): Payload {
    const locale = requireString(args, "locale").trim();
    const lower = locale.toLowerCase();
    const is = (tag: string): boolean =>
        locale.toLowerCase() === tag.toLowerCase() ||
        locale.toLowerCase() === tag.replace("-", "_").toLowerCase();
    const normalized =
        is("zh-CN") || lower.startsWith("zh")
            ? "zh-CN"
            : is("ja-JP") || lower.startsWith("ja")
              ? "ja-JP"
              : is("ko-KR") || lower.startsWith("ko")
                ? "ko-KR"
                : "en-US";
    session.uiLocale = normalized;
    return { ok: true, locale: normalized };
}

/**
 * `set_transport`: moves the playhead only on an explicit finite `playheadSec` (clamped at 0),
 * and takes a BPM change as one undo step, clamped to 10..960 and mirrored into the tempo
 * map's first point.
 */
export function setTransport(session: Session, args: CommandArgs): Payload {
    const playheadSec = num(args?.playheadSec);
    const bpm = num(args?.bpm);
    const tl = session.timeline;
    const prevBpm = tl.bpm;
    const seek =
        playheadSec !== null && Number.isFinite(playheadSec) ? Math.max(playheadSec, 0) : null;
    if (seek !== null) tl.playhead_sec = seek;
    if (bpm !== null && Number.isFinite(bpm) && bpm > 0) {
        session.checkpointTimeline("edit_tempo");
        const clamped = clamp(bpm, 10, 960);
        tl.bpm = clamped;
        const first = tl.tempo_map?.[0];
        if (first !== undefined) first.bpm = clamped;
    }
    const platform = session.host.platform;
    if (seek !== null) {
        session.host.player?.seek(seek);
        platform?.seekSec?.(seek);
    }
    const bpmChanged = Math.abs(tl.bpm - prevBpm) > 1e-9;
    if (bpmChanged) {
        session.host.onTimelinePublished?.(tl);
        platform?.refreshMetronome?.();
    }
    return { ok: true, playhead_sec: tl.playhead_sec, bpm: tl.bpm };
}

// ── surface ──────────────────────────────────────────────────────────────────────────

const REASON_TOUCH_INPUT = "surface_reason_touch_input";
const REASON_NO_PATH_ACCESS = "surface_reason_no_path_access";
const REASON_NOT_ON_THIS_SURFACE = "surface_reason_not_on_this_surface";

/** `platform::profile_with_insets`: the capability table of a form factor. */
export function surfaceProfile(os: OsId, insets: SafeAreaInsets): Payload {
    const mobile = isMobile(os);
    const yes = { allowed: true, reason: null };
    const no = (reason: string) => ({ allowed: false, reason });
    const desktopOnly = (reason: string) => (mobile ? no(reason) : yes);
    const capabilities: Record<string, unknown> = {
        "audio.background": no(REASON_NOT_ON_THIS_SURFACE),
        "audio.focusEvents": no(REASON_NOT_ON_THIS_SURFACE),
        "dialog.nativeFilePicker": yes,
        "export.revealInFolder": desktopOnly(REASON_NOT_ON_THIS_SURFACE),
        "export.share": yes,
        "fs.pathAccess": desktopOnly(REASON_NO_PATH_ACCESS),
        "input.hover": desktopOnly(REASON_TOUCH_INPUT),
        "input.modifierKeys": desktopOnly(REASON_TOUCH_INPUT),
        "input.multiTouch": yes,
        "input.pressure": yes,
        "input.secondaryButton": desktopOnly(REASON_TOUCH_INPUT),
        "input.wheel": desktopOnly(REASON_TOUCH_INPUT),
        "window.multi": desktopOnly(REASON_NOT_ON_THIS_SURFACE),
        "window.resizable": desktopOnly(REASON_NOT_ON_THIS_SURFACE),
    };
    return {
        form: mobile ? "mobile" : "desktop",
        os,
        input: {
            primary: mobile ? "touch" : "pointer",
            hover: !mobile,
            wheel: !mobile,
            secondary_button: !mobile,
            modifier_keys: !mobile,
            pressure: true,
            multi_touch: true,
            two_finger_gesture: mobile,
            long_press_menu: mobile,
        },
        viewport: { safe_area: mobile, insets, resizable: !mobile, multi_window: !mobile },
        storage: {
            path_access: !mobile,
            sandboxed: mobile,
            import_copies: mobile,
            reveal_in_folder: !mobile,
            share_sheet: true,
        },
        audio: { output: true, microphone: true, background: false, focus_events: false },
        capabilities,
    };
}

const NO_INSETS: SafeAreaInsets = { top: 0, right: 0, bottom: 0, left: 0 };

async function hostInsets(session: Session): Promise<SafeAreaInsets> {
    const insets = session.host.platform?.insets;
    if (insets === undefined) return { ...NO_INSETS };
    try {
        return await insets();
    } catch {
        return { ...NO_INSETS };
    }
}

/** `get_surface_profile` (desktop Linux when the host names no OS). */
export async function getSurfaceProfile(session: Session): Promise<Payload> {
    return surfaceProfile(session.host.platform?.os ?? "linux", await hostInsets(session));
}

/** `get_surface_insets`. */
export async function getSurfaceInsets(session: Session): Promise<SafeAreaInsets> {
    return hostInsets(session);
}

/** `set_system_bars`. */
export async function setSystemBars(session: Session, args: CommandArgs): Promise<null> {
    const dark = bool(args?.dark);
    if (dark === null) throw new Error("invalid args: `dark` must be a boolean");
    await session.host.platform?.setSystemBars?.(dark);
    return null;
}

// ── logging ──────────────────────────────────────────────────────────────────────────

const FRONTEND_DETAIL_MAX_CHARS = 4000;
const FRONTEND_MESSAGE_MAX_CHARS = 512;
const FRONTEND_REPLAY_MAX_LINES = 500;

/** Without a host logger: the default level, nothing written anywhere. */
const NO_LOGGER: HostLogging = {
    current: () => ({ verbosity: "low", source: "default" }),
    persistedVerbosity: () => "low",
    apply: () => false,
    status: () => ({
        logDir: null,
        logFile: null,
        files: [],
        totalBytes: 0,
        loggingHealthy: true,
        hostLoggerOwned: false,
        lastError: null,
        overrideHint: null,
        sessionId: "00000000",
        recentChanges: [],
    }),
    write: () => {},
};

const logger = (session: Session): HostLogging => session.host.platform?.logging ?? NO_LOGGER;

const overridesUi = (source: string): boolean => source === "env" || source === "cli";

/** `log_settings::view`: policy, destination, health and the file list in one object. */
function logSettingsView(session: Session, overrideError: string | null): Payload {
    const log = logger(session);
    const { verbosity, source } = log.current();
    const policy = logPolicy(verbosity);
    const status = log.status();
    const out: Payload = {
        ok: overrideError === null,
        verbosity,
        persistedVerbosity: log.persistedVerbosity(),
        source,
        overridden: overridesUi(source),
        overrideHint: status.overrideHint,
        fileEnabled: policy.fileEnabled,
        fileWritable: policy.fileEnabled && status.logFile !== null,
        loggingHealthy: status.loggingHealthy,
        hostLoggerOwned: status.hostLoggerOwned,
        lastError: status.lastError ?? overrideError,
        logDir: status.logDir,
        logFile: status.logFile,
        sessionId: status.sessionId,
        files: status.files.map((f) => ({
            name: f.name,
            bytes: f.bytes,
            modifiedAt: f.modifiedAt,
        })),
        totalBytes: status.totalBytes,
        maxFileBytes: policy.maxFileBytes,
        maxFiles: policy.maxFiles,
        policyVersion: LOG_POLICY_VERSION,
        recentChanges: status.recentChanges.map((c) => ({
            at: c.at,
            from: c.from,
            to: c.to,
            source: c.source,
        })),
    };
    if (overrideError !== null) out.error = overrideError;
    return out;
}

/** `get_log_settings`. */
export function getLogSettings(session: Session): Payload {
    logger(session).flush?.();
    return logSettingsView(session, null);
}

/** `set_log_settings`: parse, refuse a startup override, persist and switch, broadcast. */
export function setLogSettings(session: Session, args: CommandArgs): Payload {
    const verbosity = requireString(args, "verbosity");
    const level = parseLogVerbosity(verbosity);
    if (level === null) return logSettingsView(session, `invalid log verbosity: ${verbosity}`);
    const log = logger(session);
    if (overridesUi(log.current().source))
        return logSettingsView(
            session,
            "log verbosity is controlled by a startup argument or environment variable",
        );
    if (!log.apply(level)) return logSettingsView(session, "failed to save log settings");
    const payload = logSettingsView(session, null);
    session.emit("hs:log-settings-changed", payload);
    return payload;
}

/** `frontend_replay_budget`: 500 lines per session, then a summary line now and then. */
function replayBudget(session: Session, log: HostLogging): boolean {
    const written = session.frontendLogLines;
    session.frontendLogLines += 1;
    if (written < FRONTEND_REPLAY_MAX_LINES) return true;
    session.frontendLogSuppressed += 1;
    const suppressed = session.frontendLogSuppressed;
    if (suppressed === 1 || suppressed % FRONTEND_REPLAY_MAX_LINES === 0)
        log.write(
            "warn",
            `[frontend] ${suppressed} line(s) suppressed (replay budget ${FRONTEND_REPLAY_MAX_LINES} per session)`,
        );
    return false;
}

const trimUnicode = (s: string): string => s.replace(/^\s+|\s+$/gu, "");

/** `log_frontend_error`: one capped, single-line `[frontend]` entry when the level accepts it. */
export function logFrontendError(session: Session, args: CommandArgs): Payload {
    const message = requireString(args, "message");
    const detail = str(args?.detail);
    const requested = str(args?.level) ?? "error";
    const log = logger(session);
    const policy = logPolicy(log.current().verbosity);
    const level =
        requested === "warn" || requested === "info" || requested === "debug" ? requested : "error";
    if (!policy.frontendAccept[level] || !policy.fileEnabled) return { ok: true, suppressed: true };
    const body = logField(stripLogPrefix(trimUnicode(message)), FRONTEND_MESSAGE_MAX_CHARS);
    const trimmed = detail === null ? "" : trimUnicode(detail);
    const line =
        trimmed.length > 0
            ? `[frontend] ${body} | detail: ${logField(trimmed, Math.min(policy.detailCapChars, FRONTEND_DETAIL_MAX_CHARS))}`
            : `[frontend] ${body}`;
    if (!replayBudget(session, log)) return { ok: true, suppressed: true };
    log.write(level, line);
    return { ok: true };
}

/** `open_log_folder`: the logger's directory, opened (desktop) or reported (mobile). */
export async function openLogFolder(session: Session): Promise<Payload> {
    const platform = session.host.platform;
    const log = logger(session);
    const status = log.status();
    const dir = status.logDir;
    if (dir === null) return { ok: false, error: "log directory unavailable" };
    try {
        await platform?.createDirAll?.(dir);
    } catch (e) {
        return { ok: false, error: `create log dir failed: ${(e as Error).message}` };
    }
    if (isMobile(platform?.os ?? "linux"))
        return {
            ok: true,
            path: dir,
            file: status.logFile,
            opened: false,
            fileEnabled: logPolicy(log.current().verbosity).fileEnabled,
            loggingHealthy: status.loggingHealthy,
            lastError: status.lastError,
        };
    const opened = (await platform?.openPath?.(dir)) ?? {
        ok: false as const,
        error: "no file manager",
    };
    return opened.ok
        ? { ok: true, path: dir }
        : { ok: false, error: `open folder failed: ${opened.error}` };
}
