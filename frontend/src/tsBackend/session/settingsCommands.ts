/**
 * Port of the settings commands: `get_ui_settings` / `save_ui_settings` and the frontend-prefs
 * KV commands (src-tauri `commands/ui_settings.rs`), `get_auto_backup_settings` /
 * `save_auto_backup_settings` (`commands/project.rs`) and `get_recording_settings` /
 * `save_recording_settings` (`commands/recording.rs`).
 *
 * The store is `app_config.json` in `host.configDir`; without one the commands behave as the
 * Rust app does without a config dir (defaults, nothing persisted). Reading or saving the UI
 * settings pushes them into `session.settings` (`ui_settings_apply::apply`). What `apply` does
 * beyond that (ONNX sessions, render caches, background rendering, the metronome click table)
 * belongs to the DSP stage.
 */

import {
    loadAutoBackupSettings,
    loadConfig,
    loadRecordingSettings,
    mergeSettingsPatch,
    normalizeForCommands,
    normalizedAutoBackup,
    normalizedRecording,
    updateConfig,
    updateFrontendPrefs,
    type ConfigStoreEnv,
} from "../kernel/appConfig.ts";
import { PathOps } from "../kernel/host.ts";
import { unvoicedFillFromName } from "../kernel/pitchBridge.ts";
import { decode, SerdeError, typeDefault } from "../serde/codec.ts";
import { toIpcValue } from "../serde/ipcValue.ts";
import type {
    AutoBackupSettings,
    RecordingSettings,
    UiSettings,
} from "../serde/kernelSchema.gen.ts";
import type { Wire } from "../serde/wire.ts";
import {
    requireBool,
    requireNumber,
    requireString,
    requireStrings,
    type CommandArgs,
} from "./args.ts";
import type { MetronomeSettings, Session } from "./session.ts";

export function configEnv(session: Session): ConfigStoreEnv | null {
    const dir = session.host.configDir;
    if (dir === undefined) return null;
    return { fs: session.host.fs, paths: new PathOps(session.host.fs.flavor), dir };
}

/** `ui_settings_apply::apply`, as far as the session reads the settings. */
export function applyUiSettings(session: Session, ui: UiSettings): void {
    const policy = ui.channel_import_policy;
    const ripple = ui.ripple_mode === "track" || ui.ripple_mode === "all" ? ui.ripple_mode : "off";
    Object.assign(session.settings, {
        saveUndoHistoryByDefault: ui.save_undo_history_by_default,
        defaultStretchAlgorithm: ui.default_stretch_algorithm,
        defaultHifiganMelStretch: ui.default_hifigan_mel_stretch,
        loopNewClipsDefault: ui.loop_new_clips,
        rippleMode: ui.ripple_enabled === true ? ripple : "off",
        lockParamLines: ui.lock_param_lines,
        syncEditsAcrossTakes: ui.sync_edits_across_takes,
        splitTransition: {
            enabled: ui.split_transition_enabled,
            mode: ui.split_transition_mode,
            durationUnit: ui.split_transition_duration_unit,
            durationSec: ui.split_transition_duration_sec,
            durationPercent: ui.split_transition_duration_percent,
            curve: ui.split_transition_curve,
            overlapCrossfade: ui.split_transition_overlap_crossfade,
            autoCrossfade: ui.auto_crossfade,
        },
        reaperMidiImportPitchSource: ui.timeline_snap.reaper_midi_import_pitch_source,
        unvoicedPitchPolicy: unvoicedFillFromName(ui.unvoiced_pitch_policy),
        channelImportPolicy: {
            mode: policy.mode,
            windowSec: policy.window_sec,
            windowCount: policy.window_count,
            tolerance: policy.tolerance,
            monoTargetMode: policy.mono_target_mode,
            toleranceVersion: policy.tolerance_version,
        },
        swingPercent: ui.timeline_snap.swing_enabled ? ui.timeline_snap.swing_percent : 0,
        metronome: metronomeSettings(
            ui.metronome_enabled,
            ui.metronome_gain,
            ui.metronome_mode,
            ui.metronome_accent,
            ui.metronome_sound,
        ),
    });
}

/** The metronome fields as `set_metronome` stores them: gain clamped, unknown names mapped. */
function metronomeSettings(
    enabled: boolean,
    gain: number,
    mode: string,
    accent: boolean,
    sound: string,
): MetronomeSettings {
    return {
        enabled,
        gain: Math.min(Math.max(gain, 0), 1),
        mode: mode === "beat" || mode === "bar" ? mode : "grid",
        accent,
        sound: sound === "woodblock" || sound === "beep" ? sound : "click",
    };
}

/**
 * `set_metronome` (`commands/playback.rs`): updates the in-process settings cache, not the
 * stored settings, and hands the result to the engine.
 */
export function setMetronome(session: Session, args: CommandArgs): { ok: true } {
    const metronome = metronomeSettings(
        requireBool(args, "enabled"),
        requireNumber(args, "gain"),
        requireString(args, "mode"),
        requireBool(args, "accent"),
        requireString(args, "sound"),
    );
    session.settings.metronome = metronome;
    session.host.onMetronomeChanged?.(metronome);
    return { ok: true };
}

/** `get_ui_settings`: the stored settings, normalized and applied. */
export async function getUiSettings(session: Session): Promise<unknown> {
    const env = configEnv(session);
    const settings =
        env === null ? (typeDefault("UiSettings") as UiSettings) : (await loadConfig(env)).ui;
    normalizeForCommands(settings);
    applyUiSettings(session, settings);
    return toIpcValue("UiSettings", settings);
}

/** The patch merged over `current` at JSON level, decoded (else `current`) and normalized. */
function mergedSettings(current: UiSettings, patch: unknown): UiSettings {
    const base = toIpcValue("UiSettings", current, true);
    let merged: UiSettings;
    try {
        merged = decode("UiSettings", mergeSettingsPatch(base, patch) as Wire) as UiSettings;
    } catch (e) {
        if (!(e instanceof SerdeError)) throw e;
        merged = structuredClone(current);
    }
    normalizeForCommands(merged);
    return merged;
}

/** `save_ui_settings`: merges a partial patch inside the store's read-modify-write. */
export async function saveUiSettings(session: Session, args: CommandArgs): Promise<unknown> {
    const patch = args?.settings ?? null;
    const env = configEnv(session);
    const settings =
        env === null
            ? mergedSettings(typeDefault("UiSettings") as UiSettings, patch)
            : await updateConfig(env, (cfg) => {
                  cfg.ui = mergedSettings(cfg.ui, patch);
                  return cfg.ui;
              });
    applyUiSettings(session, settings);
    return { ok: true };
}

// ── Frontend prefs ───────────────────────────────────────────────────────────────────────

function requireStringMap(args: CommandArgs, key: string): Record<string, string> {
    const v = args?.[key];
    if (
        typeof v !== "object" ||
        v === null ||
        Array.isArray(v) ||
        !Object.values(v).every((x) => typeof x === "string")
    )
        throw new Error(`invalid args: \`${key}\` must be a map of strings`);
    return v as Record<string, string>;
}

const sortedPrefs = (prefs: Record<string, string>) =>
    toIpcValue("AppConfig", { ...(typeDefault("AppConfig") as object), frontend_prefs: prefs }) as {
        frontend_prefs: Record<string, string>;
    };

/** `ui_kv_dump`: every stored pref (empty without a config dir). */
export async function uiKvDump(session: Session): Promise<unknown> {
    const env = configEnv(session);
    if (env === null) return {};
    return sortedPrefs((await loadConfig(env)).frontend_prefs).frontend_prefs;
}

/** `ui_kv_put`: overwrites the given keys; the full snapshot after the write. */
export async function uiKvPut(session: Session, args: CommandArgs): Promise<unknown> {
    const patch = requireStringMap(args, "patch");
    const env = configEnv(session);
    if (env === null) return {};
    const prefs = await updateFrontendPrefs(env, (p) => Object.assign(p, patch));
    return sortedPrefs(prefs).frontend_prefs;
}

/** `ui_kv_delete`: removes the given keys; the full snapshot after the write. */
export async function uiKvDelete(session: Session, args: CommandArgs): Promise<unknown> {
    const keys = requireStrings(args, "keys");
    const env = configEnv(session);
    if (env === null) return {};
    const prefs = await updateFrontendPrefs(env, (p) => {
        for (const key of keys) delete p[key];
    });
    return sortedPrefs(prefs).frontend_prefs;
}

// ── Auto-backup and recording settings ───────────────────────────────────────────────────

function decodeArg<T>(args: CommandArgs, key: string, type: string): T {
    try {
        return decode(type, (args?.[key] ?? null) as Wire) as T;
    } catch (e) {
        if (e instanceof SerdeError)
            throw new Error(`invalid args: \`${key}\`: ${e.message}`, { cause: e });
        throw e;
    }
}

/** `get_auto_backup_settings`. */
export async function getAutoBackupSettings(session: Session): Promise<unknown> {
    const env = configEnv(session);
    const settings =
        env === null
            ? (typeDefault("AutoBackupSettings") as AutoBackupSettings)
            : await loadAutoBackupSettings(env);
    return toIpcValue("AutoBackupSettings", settings);
}

/** `save_auto_backup_settings`: `{ ok, settings }` with the normalized value. */
export async function saveAutoBackupSettings(
    session: Session,
    args: CommandArgs,
): Promise<unknown> {
    const normalized = normalizedAutoBackup(
        decodeArg<AutoBackupSettings>(args, "settings", "AutoBackupSettings"),
    );
    const env = configEnv(session);
    if (env !== null) {
        await updateConfig(env, (cfg) => {
            cfg.auto_backup = normalizedAutoBackup(normalized);
        });
    }
    return { ok: true, settings: toIpcValue("AutoBackupSettings", normalized, true) };
}

/** `get_recording_settings`. */
export async function getRecordingSettings(session: Session): Promise<unknown> {
    const env = configEnv(session);
    const settings =
        env === null
            ? (typeDefault("RecordingSettings") as RecordingSettings)
            : await loadRecordingSettings(env);
    return toIpcValue("RecordingSettings", settings);
}

/** `save_recording_settings`: `{ ok, settings }` with the normalized value. */
export async function saveRecordingSettings(session: Session, args: CommandArgs): Promise<unknown> {
    const normalized = normalizedRecording(
        decodeArg<RecordingSettings>(args, "settings", "RecordingSettings"),
    );
    const env = configEnv(session);
    if (env !== null) {
        await updateConfig(env, (cfg) => {
            cfg.recording = normalizedRecording(normalized);
        });
    }
    return { ok: true, settings: toIpcValue("RecordingSettings", normalized, true) };
}
