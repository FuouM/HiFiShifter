/**
 * Port of `app_config.json` persistence (`config/store.rs`) and the settings normalizers it
 * and the settings commands use (`config/ui_settings.rs`, `config/settings/*.rs`,
 * `editor/settings.rs`).
 *
 * Values are the decoded kernel types (snake_case fields, as `codec.decode` gives them). The
 * Rust store serializes its read-modify-write with an in-process mutex plus a file lock on
 * `app_config.json.lock`; a JS host has one thread, so a promise chain stands in for the mutex
 * and the cross-process lock is the host's business.
 */

import { decode, encode, typeDefault } from "../serde/codec.ts";
import type {
    AppConfig,
    AutoBackupSettings,
    ChannelImportPolicy,
    MidiEditorSettings,
    RecordingSettings,
    RenderCacheSettings,
    TimelineSnapSettings,
    UiSettings,
    WindowState,
} from "../serde/kernelSchema.gen.ts";
import { toJsonText } from "../serde/ser.ts";
import { parseJsonWire, type Wire } from "../serde/wire.ts";
import { readWholeFile, type HostFs, type HostFsWrite, type PathOps } from "./host.ts";

const f32 = Math.fround;
const clamp = (v: number, lo: number, hi: number) => Math.min(Math.max(v, lo), hi);

// ── Normalizers ──────────────────────────────────────────────────────────────────────────

const GRIDS = new Set([
    "1/1",
    "1/2",
    "1/4",
    "1/8",
    "1/16",
    "1/32",
    "1/64",
    "1/1d",
    "1/2d",
    "1/4d",
    "1/8d",
    "1/16d",
    "1/32d",
    "1/64d",
    "1/1t",
    "1/2t",
    "1/4t",
    "1/8t",
    "1/16t",
    "1/32t",
    "1/64t",
]);

/** `TimelineSnapSettings::valid_grid`. */
export function validGrid(raw: string): boolean {
    return GRIDS.has(raw);
}

/** `TimelineSnapSettings::normalize`. */
export function normalizeTimelineSnap(s: TimelineSnapSettings): void {
    s.grid_min_spacing_px = clamp(s.grid_min_spacing_px, 2, 200);
    s.swing_percent = clamp(s.swing_percent, 0, 100);
    s.snap_distance_px = clamp(s.snap_distance_px, 0, 200);
    s.snap_spacing_min_px = clamp(s.snap_spacing_min_px, 2, 200);
    s.snap_track_distance = clamp(s.snap_track_distance, 0, 32);
    if (!validGrid(s.snap_spacing)) s.snap_spacing = "1/4";
    if (!validGrid(s.selection_multiple)) s.selection_multiple = "1/4";
    // Legacy migration: "midi_take" => no source; anything else => source.
    if (s.legacy_reaper_midi_import_role !== null) {
        s.reaper_midi_import_pitch_source = s.legacy_reaper_midi_import_role !== "midi_take";
        s.legacy_reaper_midi_import_role = null;
    }
}

/** `MidiEditorSettings::normalize`. */
export function normalizeMidiEditor(s: MidiEditorSettings): void {
    if (!validGrid(s.grid)) s.grid = "1/16";
    if (!validGrid(s.note_length)) s.note_length = "1/16";
    if (!Number.isFinite(s.swing_percent)) s.swing_percent = 0;
    s.swing_percent = clamp(s.swing_percent, 0, 100);
    s.default_velocity = Math.min(s.default_velocity, 127);
    s.default_channel = Math.min(s.default_channel, 15);
    if (!["none", "channel", "length", "both"].includes(s.note_labels)) {
        s.note_labels = (typeDefault("MidiEditorSettings") as MidiEditorSettings).note_labels;
    }
    s.last_audible_channels = Math.min(s.last_audible_channels, 0xffff);
    s.visible_channels = Math.min(s.visible_channels, 0xffff);
}

const DEFAULT_UI = () => typeDefault("UiSettings") as UiSettings;

/** Recent command ids kept by `UiSettings::normalize_command_palette_recent`. */
const COMMAND_PALETTE_RECENT_MAX = 8;

/**
 * `UiSettings::normalize_split_transition`: the entry point of the whole `UiSettings`
 * normalization (despite its name).
 */
export function normalizeUiSettings(s: UiSettings): void {
    const d = DEFAULT_UI();
    if (!["fade", "overlap"].includes(s.split_transition_mode)) {
        s.split_transition_mode = d.split_transition_mode;
    }
    s.split_transition_duration_sec = Number.isFinite(s.split_transition_duration_sec)
        ? clamp(s.split_transition_duration_sec, 0.001, 10)
        : d.split_transition_duration_sec;
    if (!["seconds", "percent"].includes(s.split_transition_duration_unit)) {
        s.split_transition_duration_unit = d.split_transition_duration_unit;
    }
    s.split_transition_duration_percent = Number.isFinite(s.split_transition_duration_percent)
        ? clamp(s.split_transition_duration_percent, 0.01, 100)
        : d.split_transition_duration_percent;
    s.split_transition_curve = splitCurve(s.split_transition_curve, d.split_transition_curve);
    if (!["auto", "always"].includes(s.split_transition_overlap_crossfade)) {
        s.split_transition_overlap_crossfade = d.split_transition_overlap_crossfade;
    }
    normalizeTimeDisplay(s);
    const placements = ["auto", "toolbar", "statusBar", "trackHeader", "hidden"];
    if (s.playhead_time_placement !== null && !placements.includes(s.playhead_time_placement)) {
        s.playhead_time_placement = null;
    }
    normalizeTimelineSnap(s.timeline_snap);
    normalizeMidiEditor(s.midi_editor);
    // Ripple: migrate the old three-valued mode; a hand-broken config never turns ripple on.
    const legacyScope = s.ripple_mode === "track" || s.ripple_mode === "all" ? s.ripple_mode : null;
    s.ripple_enabled =
        s.ripple_enabled === null ? legacyScope !== null : s.ripple_enabled && legacyScope !== null;
    s.ripple_mode = legacyScope ?? d.ripple_mode;
    if (!["scroll", "page"].includes(s.auto_scroll_mode)) s.auto_scroll_mode = d.auto_scroll_mode;
    s.command_palette_recent = [...new Set(s.command_palette_recent)]
        .filter((id) => id.length > 0)
        .slice(0, COMMAND_PALETTE_RECENT_MAX);
    if (!["auto", "legacy"].includes(s.pitch_midi_export_segmentation_mode))
        s.pitch_midi_export_segmentation_mode = d.pitch_midi_export_segmentation_mode;
    s.pitch_midi_export_output_path = s.pitch_midi_export_output_path?.trim() || null;
}

function splitCurve(curve: string, fallback: string): string {
    switch (curve) {
        case "keep":
        case "linear":
        case "convexSlight":
        case "lateSlight":
        case "convexSharp":
        case "lateSharp":
        case "sSlight":
        case "sSharp":
            return curve;
        case "exponential":
            return "lateSlight";
        case "logarithmic":
            return "convexSlight";
        case "sine":
        case "scurve":
            return "sSlight";
        default:
            return fallback;
    }
}

/** `UiSettings::normalize_time_display`. */
export function normalizeTimeDisplay(s: UiSettings): void {
    const d = DEFAULT_UI();
    const units = ["barBeats", "barDivisions", "seconds", "clock"];
    if (!units.includes(s.primary_time_unit)) s.primary_time_unit = d.primary_time_unit;
    if (s.secondary_time_unit !== "none" && !units.includes(s.secondary_time_unit)) {
        s.secondary_time_unit = d.secondary_time_unit;
    }
    s.ruler_label_spacing_px = clamp(s.ruler_label_spacing_px, 40, 320);
}

/** `RenderCacheSettings::normalized`. */
export function normalizedRenderCache(r: RenderCacheSettings): RenderCacheSettings {
    const d = typeDefault("RenderCacheSettings") as RenderCacheSettings;
    const s = structuredClone(r);
    s.max_size_mb = Math.min(s.max_size_mb, 1024 * 1024);
    s.max_age_days = Math.min(s.max_age_days, 3650);
    if (!Number.isFinite(s.min_clip_secs)) s.min_clip_secs = d.min_clip_secs;
    s.min_clip_secs = clamp(s.min_clip_secs, 0, 60);
    s.min_entry_kb = Math.min(s.min_entry_kb, 64 * 1024);
    s.max_entry_mb = Math.min(s.max_entry_mb, 64 * 1024);
    s.min_free_disk_mb = Math.min(s.min_free_disk_mb, 1024 * 1024);
    if (!["immediate", "onExit", "manual"].includes(s.write_mode)) s.write_mode = d.write_mode;
    if (!["system", "custom"].includes(s.location)) s.location = d.location;
    const dir = s.custom_dir === null ? "" : rustTrim(s.custom_dir);
    s.custom_dir = dir === "" ? null : dir;
    return s;
}

/** `ChannelImportPolicy::normalized` (snake_case; `channelPolicy.normalizePolicy` is camel). */
export function normalizedChannelImportPolicy(p: ChannelImportPolicy): ChannelImportPolicy {
    const d = typeDefault("ChannelImportPolicy") as ChannelImportPolicy;
    return {
        mode: ["smart", "alwaysMono", "off"].includes(p.mode) ? p.mode : d.mode,
        window_sec: Number.isFinite(p.window_sec) ? clamp(p.window_sec, 0.05, 5) : d.window_sec,
        window_count: Math.min(p.window_count, 256),
        tolerance: Number.isFinite(p.tolerance) ? clamp(p.tolerance, 0, 1) : d.tolerance,
        mono_target_mode:
            p.mono_target_mode >= 2 && p.mono_target_mode <= 4
                ? p.mono_target_mode
                : d.mono_target_mode,
        tolerance_version: p.tolerance_version,
    };
}

/** The normalization `get_ui_settings` / `save_ui_settings` apply to every settings value. */
export function normalizeForCommands(s: UiSettings): void {
    normalizeUiSettings(s);
    normalizeTimeDisplay(s);
    s.render_cache = normalizedRenderCache(s.render_cache);
    s.channel_import_policy = normalizedChannelImportPolicy(s.channel_import_policy);
}

/** `AutoBackupSettings::normalized`. */
export function normalizedAutoBackup(s: AutoBackupSettings): AutoBackupSettings {
    const template = rustTrim(s.timed_backup_path_template);
    return {
        save_on_save_enabled: s.save_on_save_enabled,
        timed_backup_enabled: s.timed_backup_enabled,
        timed_backup_interval_sec: clamp(s.timed_backup_interval_sec, 1, 86_400),
        timed_backup_path_template:
            template === ""
                ? (typeDefault("AutoBackupSettings") as AutoBackupSettings)
                      .timed_backup_path_template
                : template,
    };
}

/** Rust `str::trim`: Unicode White_Space (JS `trim` also strips U+FEFF and keeps U+0085). */
const RUST_WS = "[\\t-\\r \\u0085\\u00A0\\u1680\\u2000-\\u200A\\u2028\\u2029\\u202F\\u205F\\u3000]";
const RUST_TRIM = new RegExp(`^${RUST_WS}+|${RUST_WS}+$`, "g");
export function rustTrim(s: string): string {
    return s.replace(RUST_TRIM, "");
}

/** `RecordingSettings::normalized`. */
export function normalizedRecording(s: RecordingSettings): RecordingSettings {
    const d = typeDefault("RecordingSettings") as RecordingSettings;
    const orDefault = (v: string, fallback: string) => {
        const t = rustTrim(v);
        return t === "" ? fallback : t;
    };
    const sourceDevice = orDefault(s.source_device, d.source_device);
    const mode = rustTrim(s.capture_mode);
    const captureMode =
        mode === "loopback" || mode === "application"
            ? mode
            : sourceDevice.startsWith("loopback:")
              ? "loopback"
              : d.capture_mode;
    let loopbackDevice = rustTrim(s.loopback_device);
    if (loopbackDevice === "") {
        loopbackDevice = sourceDevice.startsWith("loopback:")
            ? rustTrim(sourceDevice.slice("loopback:".length))
            : d.loopback_device;
    }
    return {
        source_device: sourceDevice,
        capture_mode: captureMode,
        loopback_device: loopbackDevice,
        capture_app_id: rustTrim(s.capture_app_id),
        capture_app_name: rustTrim(s.capture_app_name),
        capture_app_process: rustTrim(s.capture_app_process),
        sample_rate:
            s.sample_rate >= 8_000 && s.sample_rate <= 192_000 ? s.sample_rate : d.sample_rate,
        bit_depth: s.bit_depth === 16 || s.bit_depth === 32 ? s.bit_depth : 24,
        channels: s.channels === 1 ? 1 : 2,
        input_gain_db: clamp(s.input_gain_db, -24, 24),
        monitor_enabled: s.monitor_enabled,
        monitor_gain_db: clamp(s.monitor_gain_db, -24, 24),
        countdown_sec: clamp(s.countdown_sec, 0, 10),
        auto_normalize: s.auto_normalize,
        auto_stop_at_selection_end: s.auto_stop_at_selection_end,
        path_template: orDefault(s.path_template, d.path_template),
    };
}

// ── Patch merge (`editor::settings::merge`) ──────────────────────────────────────────────

/** Top-level keys merged one level deep. */
export const DEEP_MERGE_KEYS = [
    "timelineSnap",
    "renderCache",
    "channelImportPolicy",
    "notebook",
    "dock",
    "dockPlugin",
    "dockMobile",
    "pluginMusicalContext",
    "search",
    "penInput",
    "mcp",
];

type JsonObject = Record<string, unknown>;
const isObject = (v: unknown): v is JsonObject =>
    typeof v === "object" && v !== null && !Array.isArray(v);

/** `editor::settings::merge`: a partial UI-settings patch over the current settings value. */
export function mergeSettingsPatch(base: unknown, patch: unknown): unknown {
    if (!isObject(base) || !isObject(patch)) return base;
    const out: JsonObject = { ...base };
    for (const [key, value] of Object.entries(patch)) {
        const current = out[key];
        if (DEEP_MERGE_KEYS.includes(key) && isObject(current)) {
            out[key] = isObject(value) ? { ...current, ...value } : current;
        } else {
            out[key] = value;
        }
    }
    return out;
}

// ── Store ────────────────────────────────────────────────────────────────────────────────

const CHANNEL_TOLERANCE_VERSION = 1;
const LEGACY_DEFAULT_TOLERANCE = f32(1e-3);
const F32_EPSILON = 2 ** -23;
const RENDER_CACHE_POLICY_VERSION = 2;
const LEGACY_DEFAULT_MIN_CLIP_SECS = 0.5;

/** `AppConfig::migrated`: migrations at the read boundary (idempotent). */
function migrated(cfg: AppConfig): AppConfig {
    const rc = cfg.ui.render_cache;
    if (rc.policy_version < RENDER_CACHE_POLICY_VERSION) {
        if (Math.abs(rc.min_clip_secs - LEGACY_DEFAULT_MIN_CLIP_SECS) < Number.EPSILON) {
            rc.min_clip_secs = (
                typeDefault("RenderCacheSettings") as RenderCacheSettings
            ).min_clip_secs;
        }
        rc.policy_version = RENDER_CACHE_POLICY_VERSION;
    }
    const cp = cfg.ui.channel_import_policy;
    if (cp.tolerance_version < CHANNEL_TOLERANCE_VERSION) {
        if (Math.abs(f32(cp.tolerance - LEGACY_DEFAULT_TOLERANCE)) < F32_EPSILON) {
            cp.tolerance = (typeDefault("ChannelImportPolicy") as ChannelImportPolicy).tolerance;
        }
        cp.tolerance_version = CHANNEL_TOLERANCE_VERSION;
    }
    return cfg;
}

/** Where the store lives and the file access it needs. */
export interface ConfigStoreEnv {
    fs: HostFs & HostFsWrite;
    paths: PathOps;
    dir: string;
}

const utf8 = new TextDecoder("utf-8", { fatal: true });

async function readConfigText(env: ConfigStoreEnv, name: string): Promise<string | null> {
    const bytes = await readWholeFile(env.fs, env.paths.join(env.dir, name));
    if (bytes === null) return null;
    try {
        return utf8.decode(bytes);
    } catch {
        return null;
    }
}

function parseConfig(text: string): AppConfig | null {
    try {
        return decode("AppConfig", parseJsonWire(text) as Wire) as AppConfig;
    } catch {
        return null;
    }
}

/** `load_config`: a parse failure falls back to `.bak`, then to the defaults. */
export async function loadConfig(env: ConfigStoreEnv): Promise<AppConfig> {
    const text = await readConfigText(env, "app_config.json");
    if (text === null) return typeDefault("AppConfig") as AppConfig;
    const cfg = parseConfig(text);
    if (cfg !== null) return migrated(cfg);
    const bak = await readConfigText(env, "app_config.json.bak");
    const fallback = bak === null ? null : parseConfig(bak);
    return fallback !== null ? migrated(fallback) : (typeDefault("AppConfig") as AppConfig);
}

/** `save_config`: pretty JSON written atomically, plus the `.bak` copy. */
export async function saveConfig(env: ConfigStoreEnv, cfg: AppConfig): Promise<void> {
    const data = new TextEncoder().encode(toJsonText(encode("AppConfig", cfg), { pretty: true }));
    try {
        await env.fs.writeFileAtomic(env.paths.join(env.dir, "app_config.json"), data);
    } catch {
        return;
    }
    try {
        await env.fs.writeFileAtomic(env.paths.join(env.dir, "app_config.json.bak"), data);
    } catch {
        // The backup copy is best-effort, as in Rust.
    }
}

let configWrite: Promise<unknown> = Promise.resolve();

/** `update_config`: one serialized read-modify-write; returns what `update` returns. */
export function updateConfig<T>(env: ConfigStoreEnv, update: (cfg: AppConfig) => T): Promise<T> {
    const run = configWrite.then(async () => {
        const cfg = await loadConfig(env);
        const result = update(cfg);
        await saveConfig(env, cfg);
        return result;
    });
    configWrite = run.catch(() => undefined);
    return run;
}

/** `load_auto_backup_settings`. */
export async function loadAutoBackupSettings(env: ConfigStoreEnv): Promise<AutoBackupSettings> {
    return normalizedAutoBackup((await loadConfig(env)).auto_backup);
}

/** `load_recording_settings`. */
export async function loadRecordingSettings(env: ConfigStoreEnv): Promise<RecordingSettings> {
    return normalizedRecording((await loadConfig(env)).recording);
}

/** `save_frontend_prefs` / `delete_frontend_prefs`: the prefs snapshot after the change. */
export function updateFrontendPrefs(
    env: ConfigStoreEnv,
    change: (prefs: Record<string, string>) => void,
): Promise<Record<string, string>> {
    return updateConfig(env, (cfg) => {
        change(cfg.frontend_prefs);
        return { ...cfg.frontend_prefs };
    });
}

const MIN_WINDOW_WIDTH = 200;
const MIN_WINDOW_HEIGHT = 160;
/** Sentinels such as -32768 mark unusable positions. */
const INVALID_COORD_MIN = -32000;
const MAX_COORD_ABS = 1_000_000;

/** `sanitize_window_state`: sizes out of range and sentinel or absurd coordinates dropped. */
export function sanitizeWindowState(ws: WindowState): WindowState {
    const out = { ...ws };
    const size = (v: number | null, min: number) =>
        v !== null && (!Number.isFinite(v) || v < min || v > 100_000) ? null : v;
    const coord = (v: number | null) =>
        v !== null && (v <= INVALID_COORD_MIN || Math.abs(v) > MAX_COORD_ABS) ? null : v;
    out.width = size(out.width, MIN_WINDOW_WIDTH);
    out.height = size(out.height, MIN_WINDOW_HEIGHT);
    out.x = coord(out.x);
    out.y = coord(out.y);
    return out;
}

/** `load_window_state`. */
export async function loadWindowState(env: ConfigStoreEnv): Promise<WindowState> {
    return sanitizeWindowState((await loadConfig(env)).window);
}
