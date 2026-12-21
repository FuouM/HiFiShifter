/**
 * Port of the export commands of `commands/diagnostics_commands.rs`, `commands/diagnostics.rs`
 * and `commands/json_export.rs`: the layout, theme and vibrato-preset JSON exports, the
 * diagnostics output path and the diagnostics bundle.
 *
 * The bundle's settings snapshot is ported (pinned by `diagnostics-settings.json`). What
 * describes the running process (system info, the logger's policy and change log, the log
 * files) and the inference benchmark (stage F) come from `SessionHost.diagnostics`; without a
 * hook its entry says so instead. The archive is written uncompressed (`kernel/zipWriter.ts`).
 */

import {
    loadAutoBackupSettings,
    loadConfig,
    loadRecordingSettings,
    loadWindowState,
} from "../kernel/appConfig.ts";
import { PathOps } from "../kernel/host.ts";
import { formatStrftime, localNow } from "../kernel/strftime.ts";
import { writeZip, type ZipEntry } from "../kernel/zipWriter.ts";
import { encode, jsonToSer } from "../serde/codec.ts";
import { toJsonText, type Ser, type SerMap } from "../serde/ser.ts";
import type { DialogRequest } from "./dialogCommands.ts";
import type { Session } from "./session.ts";
import { configEnv } from "./settingsCommands.ts";

type Reply = Record<string, unknown>;

/** What only the host knows about the running app, for the diagnostics bundle. */
export interface HostDiagnostics {
    /** `build_system_info`: app, build, platform, runtime and model state (a JSON value). */
    systemInfo?(): unknown;
    /** `log_policy::diagnostics_json` (a JSON value). */
    logPolicy?(): unknown;
    /** `log_policy::diagnostics_changes_jsonl`. */
    policyChangesJsonl?(): string;
    /** `logging::flush_logs`, then `logging::log_files`: the log files to include. */
    logFiles?(): Promise<string[]>;
    /** The inference-device benchmark's `benchmark.json` text (stage F); rejects on failure. */
    benchmark?(): Promise<string>;
}

/** `file_types::HIFISHIFTER_JSON`. */
const HIFISHIFTER_JSON = { name: "HiFiShifter Data", extensions: ["json"] };
/** `file_types::DIAGNOSTICS_ZIP`. */
const DIAGNOSTICS_ZIP = { name: "Diagnostics Archive", extensions: ["zip"] };
/** `DIAGNOSTICS_LOG_SIZE_CAP`: a log file larger than this is left out of the bundle. */
export const DIAGNOSTICS_LOG_SIZE_CAP = 32 * 1024 * 1024;

function errorText(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
}

function map(entries: (readonly [string, Ser])[]): Ser {
    return { entries };
}

/** `serde_json::to_string_pretty` of a `serde_json::Value`. */
function pretty(node: Ser): string {
    return toJsonText(node, { pretty: true, asValue: true });
}

/** A JSON value from a host hook as serde_json reads it. */
function valueSer(value: unknown): Ser {
    return value === undefined ? null : jsonToSer(value);
}

// ─── JSON exports ─────────────────────────────────────────────────────────────────────────

/**
 * `json_export::export_json_file`: the save box, then the text written and revealed.
 * `{ ok, canceled: true }` on cancel, `{ ok, path }` once written, `{ ok: false, error }`.
 */
export async function exportJsonFile(
    session: Session,
    json: string,
    defaultFileName: string,
    title: string,
): Promise<Reply> {
    const req: DialogRequest = {
        filters: [HIFISHIFTER_JSON],
        title,
        fileName: defaultFileName,
    };
    const path = (await session.host.dialogs?.saveFile?.(req)) ?? null;
    if (path === null) return { ok: true, canceled: true };
    const fs = session.host.fs;
    const parent = new PathOps(fs.flavor).parent(path);
    if (parent !== null && parent !== "") {
        try {
            await fs.createDirAll?.(parent);
        } catch (err) {
            return { ok: false, error: `create directory failed: ${errorText(err)}` };
        }
    }
    try {
        await fs.writeFileAtomic(path, new TextEncoder().encode(json));
    } catch (err) {
        return { ok: false, error: `write failed: ${errorText(err)}` };
    }
    // Revealing the file is best-effort, as in Rust.
    await session.host.files?.revealItems?.([path]).catch(() => undefined);
    return { ok: true, path };
}

/** A user-given default file name, or `fallback` when it is blank. */
function fileNameOr(name: string, fallback: string): string {
    return name.trim() === "" ? fallback : name;
}

/** `export_layout_json`. */
export function exportLayoutJson(session: Session, json: string): Promise<Reply> {
    return exportJsonFile(session, json, "hifishifter-layout.json", "Export layout");
}

/** `export_theme_json`. */
export function exportThemeJson(
    session: Session,
    json: string,
    defaultFileName: string,
): Promise<Reply> {
    const name = fileNameOr(defaultFileName, "hifishifter-theme.json");
    return exportJsonFile(session, json, name, "Export theme");
}

/** `export_vibrato_presets_json`. */
export function exportVibratoPresetsJson(
    session: Session,
    json: string,
    defaultFileName: string,
): Promise<Reply> {
    const name = fileNameOr(defaultFileName, "hifishifter-vibrato-preset.json");
    return exportJsonFile(session, json, name, "Export vibrato preset");
}

// ─── diagnostics bundle ──────────────────────────────────────────────────────────────────

/** `pick_diagnostics_output_path`: the save box, with a time-stamped default name. */
export async function pickDiagnosticsOutputPath(
    session: Session,
    dialogTitle: string | null,
): Promise<Reply> {
    const stamp = formatStrftime("%Y%m%d-%H%M%S", localNow(session.now()));
    const req: DialogRequest = {
        filters: [DIAGNOSTICS_ZIP],
        fileName: `HiFiShifter-diagnostics-${stamp}.zip`,
    };
    const title = dialogTitle?.trim() ?? "";
    if (title !== "") req.title = title;
    const path = (await session.host.dialogs?.saveFile?.(req)) ?? null;
    return path === null ? { ok: false, canceled: true } : { ok: true, path };
}

/**
 * `build_settings_info` as `settings.json` holds it: the stored backend settings (`null`
 * without a config directory) and the frontend's (`null` when not given).
 */
export async function settingsInfoText(session: Session, frontend: unknown): Promise<string> {
    const env = configEnv(session);
    let backend: Ser = null;
    if (env !== null) {
        const cfg = await loadConfig(env);
        backend = map([
            ["ui", encode("UiSettings", cfg.ui)],
            ["export", encode("ExportSettings", cfg.export)],
            ["autoBackup", encode("AutoBackupSettings", await loadAutoBackupSettings(env))],
            ["recording", encode("RecordingSettings", await loadRecordingSettings(env))],
            ["window", encode("WindowState", await loadWindowState(env))],
        ]);
    }
    return pretty(
        map([
            ["backend", backend],
            ["frontend", frontend === null || frontend === undefined ? null : valueSer(frontend)],
        ]),
    );
}

const UNAVAILABLE = "not available from the TS backend";

/** `build_system_info`: the host's, with `generatedAt` from the session clock. */
function systemInfoText(session: Session): string {
    const generatedAt = formatStrftime("%Y-%m-%d %H:%M:%S%.3f", localNow(session.now()));
    const hook = session.host.diagnostics?.systemInfo;
    const info = hook === undefined ? { backend: "ts", note: UNAVAILABLE } : hook();
    const node = valueSer(info);
    if (node !== null && typeof node === "object" && !Array.isArray(node) && "entries" in node) {
        const entries = (node as SerMap).entries.filter(([k]) => k !== "generatedAt");
        return pretty(map([...entries, ["generatedAt", generatedAt]]));
    }
    return pretty(node);
}

async function logEntries(session: Session): Promise<ZipEntry[]> {
    const fs = session.host.fs;
    const ops = new PathOps(fs.flavor);
    const entries: ZipEntry[] = [];
    for (const path of (await session.host.diagnostics?.logFiles?.()) ?? []) {
        const name = ops.fileName(path);
        if (name === null) continue;
        const stat = await fs.stat(path);
        const size = stat?.size ?? 0;
        if (size > DIAGNOSTICS_LOG_SIZE_CAP) continue;
        const data = await fs.readRange(path, 0, size);
        if (data === null) continue;
        entries.push({ name: `logs/${name}`, data });
    }
    return entries;
}

async function benchmarkText(session: Session): Promise<string> {
    const run = session.host.diagnostics?.benchmark;
    if (run === undefined) return toJsonText(map([["error", UNAVAILABLE]]));
    try {
        return await run();
    } catch (err) {
        return toJsonText(map([["error", errorText(err)]]));
    }
}

/**
 * `export_diagnostics`: system info, the logger's policy and changes, the settings and the
 * log files, plus `benchmark.json` (whose failure is recorded, not fatal). Rust writes the
 * base bundle before the benchmark, so a crash in it keeps the logs; the bundle here is
 * written once, after it.
 */
export async function exportDiagnostics(
    session: Session,
    outputPath: string,
    frontendSettings: unknown,
): Promise<Reply> {
    const enc = new TextEncoder();
    const diag = session.host.diagnostics;
    try {
        const entries: ZipEntry[] = [
            { name: "system_info.json", data: enc.encode(systemInfoText(session)) },
            { name: "log_policy.json", data: enc.encode(pretty(valueSer(diag?.logPolicy?.()))) },
            { name: "policy_changes.jsonl", data: enc.encode(diag?.policyChangesJsonl?.() ?? "") },
            {
                name: "settings.json",
                data: enc.encode(await settingsInfoText(session, frontendSettings)),
            },
            ...(await logEntries(session)),
            { name: "benchmark.json", data: enc.encode(await benchmarkText(session)) },
        ];
        const zip = writeZip(entries, localNow(session.now()));
        await session.host.fs.writeFileAtomic(outputPath, zip);
    } catch (err) {
        return { ok: false, error: `create zip failed: ${errorText(err)}` };
    }
    await session.host.files?.revealItems?.([outputPath]).catch(() => undefined);
    return { ok: true, path: outputPath };
}
