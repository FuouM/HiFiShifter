/** Port of `project/format.rs`: the project file and its two wire formats. */

import { decode, encode } from "../../serde/codec.ts";
import type { ProjectFile } from "../../serde/kernelSchema.gen.ts";
import { toJsonText, toMsgpack } from "../../serde/ser.ts";
import { isWireObject, parseJsonWire, parseMsgpackWire, type Wire } from "../../serde/wire.ts";
import type { HostFs } from "../host.ts";
import { PathOps } from "../host.ts";
import { applyLoadMigrations } from "./migrate.ts";

/** `CURRENT_PROJECT_FILE_VERSION`. */
export const CURRENT_PROJECT_FILE_VERSION = 8;

const utf8 = new TextDecoder("utf-8", { fatal: true });

function tryParse(parse: () => Wire): Wire | undefined {
    try {
        return parse();
    } catch {
        return undefined;
    }
}

function versionOf(w: Wire | undefined): number | null {
    if (!isWireObject(w)) return null;
    const v = w.version;
    return typeof v === "number" && Number.isInteger(v) && v >= 0 ? v : null;
}

/** `read_project_file_version`: only the version field, MessagePack first. */
export function readProjectFileVersion(bytes: Uint8Array): number | null {
    const fromMsgpack = versionOf(tryParse(() => parseMsgpackWire(bytes)));
    if (fromMsgpack !== null) return fromMsgpack;
    return versionOf(tryParse(() => parseJsonWire(utf8.decode(bytes))));
}

/** `load_project_file`: MessagePack (v3+) first, then JSON (v1/v2), then load migrations. */
export function loadProjectFile(bytes: Uint8Array): ProjectFile {
    const msgpack = tryParse(() => parseMsgpackWire(bytes));
    if (msgpack !== undefined) {
        try {
            return applyLoadMigrations(decode("ProjectFile", msgpack) as ProjectFile);
        } catch {
            // Fall through to JSON, as the kernel does.
        }
    }
    let json: Wire;
    try {
        json = parseJsonWire(utf8.decode(bytes));
    } catch (err) {
        throw new Error(`无法解析工程文件: ${(err as Error).message}`, { cause: err });
    }
    try {
        return applyLoadMigrations(decode("ProjectFile", json) as ProjectFile);
    } catch (err) {
        throw new Error(`无法解析工程文件: ${(err as Error).message}`, { cause: err });
    }
}

/** `is_json_project_path`: a `.json` extension (any case). */
export function isJsonProjectPath(fs: HostFs, path: string): boolean {
    return new PathOps(fs.flavor).extension(path)?.toLowerCase() === "json";
}

/** `serialize_project_file_for_path`: compact JSON for `.json`, MessagePack otherwise. */
export function serializeProjectFileForPath(fs: HostFs, pf: ProjectFile, path: string): Uint8Array {
    const tree = encode("ProjectFile", pf);
    if (isJsonProjectPath(fs, path)) return new TextEncoder().encode(toJsonText(tree));
    return toMsgpack(tree);
}
