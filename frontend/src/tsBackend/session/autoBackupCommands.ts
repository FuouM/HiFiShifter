/**
 * Port of `run_timed_auto_backup` (`commands/project.rs`): resolve the backup path template
 * (`<ProjectFolder>`, `<ProjectName>`, strftime specifiers in local time) and write a project
 * snapshot there. The snapshot is the one a save writes, but the project's path, name, dirty
 * flag and attachments are left alone.
 */

import type { AutoBackupSettings } from "../serde/kernelSchema.gen.ts";
import { typeDefault } from "../serde/codec.ts";
import { fillTokens } from "../kernel/exportPlan.ts";
import { PathOps } from "../kernel/host.ts";
import { rustTrim } from "../kernel/interchange/rustText.ts";
import { serializeProjectFileForPath } from "../kernel/project/format.ts";
import { projectNameFromPath } from "../kernel/project/paths.ts";
import {
    applyTimeFormat,
    localNow,
    sanitizeFileNameSegment,
    type ZonedDateTime,
} from "../kernel/strftime.ts";
import { buildProjectFileSnapshot } from "./projectCommands.ts";
import type { Session } from "./session.ts";

type Reply = Record<string, unknown>;

/** `ErrorCode::TimedBackupPathResolvesToEmpty`. */
export const TIMED_BACKUP_PATH_EMPTY = "timed_backup_path_resolves_to_empty";

/** `resolve_project_folder`: the saved project's folder, else documents, else `.`. */
export function resolveProjectFolder(session: Session): string {
    const path = session.project.path;
    if (path !== null) {
        const parent = new PathOps(session.host.fs.flavor).parent(path);
        if (parent !== null) return parent;
    }
    return session.host.documentsDir ?? ".";
}

/** `resolve_project_name`: the saved file's stem, else the name, else `Untitled`; sanitized. */
export function resolveProjectName(session: Session): string {
    const path = session.project.path;
    if (path !== null) {
        const stem = rustTrim(new PathOps(session.host.fs.flavor).fileStem(path) ?? "");
        return sanitizeFileNameSegment(stem === "" ? "Untitled" : stem);
    }
    const name = rustTrim(session.project.name);
    return name === "" ? "Untitled" : sanitizeFileNameSegment(name);
}

/** `resolve_timed_backup_output_path`: `[path, format fallback used]`, or an error string. */
export function resolveTimedBackupOutputPath(
    session: Session,
    template: string,
    now: ZonedDateTime,
): { ok: true; path: string; fallback: boolean } | { ok: false; error: string } {
    const normalized =
        rustTrim(template) === ""
            ? (typeDefault("AutoBackupSettings") as AutoBackupSettings).timed_backup_path_template
            : rustTrim(template);
    const folder = resolveProjectFolder(session);
    const replaced = fillTokens(normalized, {
        ProjectFolder: folder,
        ProjectName: resolveProjectName(session),
    });
    const [formatted, fallback] = applyTimeFormat(replaced, now);
    // Rust panics in chrono's `Display` here (`%#z`); the task's join error is the reply.
    if (formatted === null)
        return { ok: false, error: "Failed to join auto backup task: time format panicked" };
    const trimmed = rustTrim(formatted);
    if (trimmed === "") return { ok: false, error: TIMED_BACKUP_PATH_EMPTY };
    const ops = new PathOps(session.host.fs.flavor);
    const path = ops.isAbsolute(trimmed) ? trimmed : ops.join(folder, trimmed);
    return { ok: true, path, fallback };
}

function errorText(err: unknown): string {
    return err instanceof Error ? err.message : String(err);
}

/** `run_timed_auto_backup`. */
export async function runTimedAutoBackup(session: Session, pathTemplate: string): Promise<Reply> {
    const resolved = resolveTimedBackupOutputPath(session, pathTemplate, localNow(session.now()));
    if (!resolved.ok) return { ok: false, error: resolved.error };
    const fs = session.host.fs;
    const ops = new PathOps(fs.flavor);
    let output = resolved.path;
    if (ops.extension(output) === null) output = ops.withExtension(output, "hshp");

    // `atomic_write_project_snapshot_to_path`.
    try {
        const pf = await buildProjectFileSnapshot(session, output, projectNameFromPath(fs, output));
        const bytes = serializeProjectFileForPath(fs, pf, output);
        const parent = ops.parent(output);
        if (parent !== null && parent !== "") {
            try {
                await fs.createDirAll?.(parent);
            } catch (err) {
                throw new Error(
                    `Failed to create backup directory ${JSON.stringify(parent)}: ${errorText(err)}`,
                    { cause: err },
                );
            }
        }
        await fs.writeFileAtomic(output, bytes);
    } catch (err) {
        return { ok: false, error: errorText(err) };
    }
    return { ok: true, path: output, formatFallbackApplied: resolved.fallback };
}
