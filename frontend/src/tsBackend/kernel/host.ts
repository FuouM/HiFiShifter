/**
 * What the kernel port needs from the machine it runs on: file metadata, file bytes and the
 * path rules of the platform. The Rust kernel calls `std::fs` and `std::path` directly; the TS
 * backend receives a `HostFs` instead (Tauri, browser or in-memory for tests).
 */

import type { ReadAudioWindows } from "./stereoDetect.ts";
import type { AudioHeader, WavInfo } from "./wavHeader.ts";

export type PathFlavor = "posix" | "windows";

export interface FileStat {
    size: number;
    /** Modification time, whole Unix seconds. */
    mtimeSec: number | null;
}

/** One entry of `std::fs::read_dir` (`file_type()` of the entry, links not followed). */
export interface DirEntry {
    name: string;
    isDir: boolean;
    isFile: boolean;
    /**
     * `folder_scan::is_hidden_entry` beyond the leading dot: the Windows hidden or system
     * attribute (`true` = always hide, as for system files). Absent: the dot rule alone.
     */
    hidden?: boolean;
    /** `metadata.len()`, when the host read the metadata. */
    size?: number;
    /** Modification time in Unix seconds with the fraction (`as_secs_f64`). */
    modifiedSec?: number;
}

export interface HostFs {
    readonly flavor: PathFlavor;
    /** Current directory (absolute), for relative project paths. */
    cwd(): string;
    exists(path: string): Promise<boolean>;
    isFile(path: string): Promise<boolean>;
    stat(path: string): Promise<FileStat | null>;
    /** Up to `length` bytes from `offset`; `null` if the file can't be read. */
    readRange(path: string, offset: number, length: number): Promise<Uint8Array | null>;
    /**
     * `try_read_audio_header_only`: sample rate, length and channels from the media header
     * (no decode); `null` when the file can't be probed.
     */
    audioHeader?(path: string): Promise<AudioHeader | null>;
    /**
     * `try_read_wav_info`: the header and a `previewPoints`-peak waveform preview (hound for
     * `.wav`, else the media probe); `null` when the file can't be read.
     */
    audioInfo?(path: string, previewPoints: number): Promise<WavInfo | null>;
    /**
     * `media::visit_media_audio_windows{,_by_seek}`: decoded PCM windows of a non-WAV
     * container, for fake-stereo detection (`stereoDetect.ts`). Without it such sources stay
     * undecided.
     */
    readAudioWindows?: ReadAudioWindows;
    /** Channel count from the audio header (`try_read_audio_header_only`), if known. */
    audioChannels?(path: string): Promise<number | null>;
    /** `app_paths::remap_legacy_app_path`: an old app-data path moved by a layout migration. */
    remapLegacyAppPath?(path: string): Promise<string | null>;
    /** `std::fs::read_dir`: the entries of a directory, `null` when it can't be listed. */
    readDir?(path: string): Promise<DirEntry[] | null>;
    /**
     * `Path::canonicalize`: the one spelling of a directory (links resolved), `null` when it
     * can't be resolved. Absent: paths are taken as they are (no links to loop through).
     */
    canonicalize?(path: string): Promise<string | null>;
}

/** What saving needs on top of reading: whole files in and out. */
export interface HostFsWrite {
    /**
     * Writes `bytes` to `path` so that a crash leaves either the old file or the new one (the
     * kernel writes a `.tmp_save` file, syncs it and renames it over the target).
     */
    writeFileAtomic(path: string, bytes: Uint8Array): Promise<void>;
    /** `std::fs::create_dir_all`; rejects when the directory can't be made. */
    createDirAll?(path: string): Promise<void>;
    /** `std::fs::remove_file`; rejects when the file can't be removed. */
    deleteFile?(path: string): Promise<void>;
}

/** The whole file, or `null` when it can't be read. */
export async function readWholeFile(fs: HostFs, path: string): Promise<Uint8Array | null> {
    const stat = await fs.stat(path);
    if (stat === null) return null;
    return fs.readRange(path, 0, stat.size);
}

// ── std::path, per flavor ────────────────────────────────────────────────────────────────

/** Path operations with Rust `std::path` semantics for one platform. */
export class PathOps {
    readonly flavor: PathFlavor;
    readonly sep: string;

    constructor(flavor: PathFlavor) {
        this.flavor = flavor;
        this.sep = flavor === "windows" ? "\\" : "/";
    }

    private isSep(c: string): boolean {
        return c === "/" || (this.flavor === "windows" && c === "\\");
    }

    /** Windows prefix (`C:`, `\\server\share`); empty on POSIX. */
    private prefix(p: string): string {
        if (this.flavor !== "windows") return "";
        const unc = /^[\\/]{2}[^\\/]+[\\/][^\\/]+/.exec(p);
        if (unc) return unc[0];
        const drive = /^[A-Za-z]:/.exec(p);
        return drive ? drive[0] : "";
    }

    isAbsolute(p: string): boolean {
        if (this.flavor === "posix") return p.startsWith("/");
        const prefix = this.prefix(p);
        if (prefix.startsWith("\\\\") || prefix.startsWith("//")) return true;
        return prefix.length > 0 && p.length > prefix.length && this.isSep(p[prefix.length]);
    }

    /**
     * `Path::components`: prefix, root, then the normal parts; `.` only as the first part,
     * repeated separators collapsed. `..` stays a part.
     */
    components(p: string): string[] {
        const prefix = this.prefix(p);
        let rest = p.slice(prefix.length);
        const out: string[] = [];
        if (prefix) out.push(prefix);
        if (rest.length > 0 && this.isSep(rest[0])) {
            out.push(this.sep);
            rest = rest.slice(1);
        }
        const parts = rest.split(this.flavor === "windows" ? /[\\/]/ : "/");
        parts.forEach((part, idx) => {
            if (part === "") return;
            if (part === "." && !(idx === 0 && out.length === 0)) return;
            out.push(part);
        });
        return out;
    }

    /**
     * Whether `components(p)[index]` is a `Component::Normal` (not a prefix, root, `.` or
     * `..`).
     */
    isNormalComponent(c: string, index: number): boolean {
        if (c === "." || c === ".." || c === this.sep) return false;
        if (index === 0 && this.flavor === "windows" && this.prefix(c) === c) return false;
        return true;
    }

    /** `Path::parent`: `""` for a single relative part, `null` for a root or prefix. */
    parent(p: string): string | null {
        const prefix = this.prefix(p);
        let end = p.length;
        while (end > prefix.length && this.isSep(p[end - 1])) end--;
        if (end === prefix.length) return null; // "", "/", "C:", "C:\\"
        let cut = end;
        while (cut > prefix.length && !this.isSep(p[cut - 1])) cut--;
        if (cut === prefix.length) return prefix; // "a" -> "", "C:a" -> "C:"
        let head = cut;
        while (head > prefix.length && this.isSep(p[head - 1])) head--;
        return head === prefix.length ? p.slice(0, prefix.length + 1) : p.slice(0, head);
    }

    /** `Path::join`: an absolute (or prefixed) `child` replaces `base`. */
    join(base: string, child: string): string {
        if (this.isAbsolute(child) || (this.flavor === "windows" && this.prefix(child)))
            return child;
        if (base === "") return child;
        return this.isSep(base[base.length - 1]) ? `${base}${child}` : `${base}${this.sep}${child}`;
    }

    /** `Path::file_name`: the last normal component (`null` for `..`, a root or prefix). */
    fileName(p: string): string | null {
        const comps = this.components(p);
        const name = comps[comps.length - 1];
        if (
            name === undefined ||
            name === this.sep ||
            name === "." ||
            name === ".." ||
            name === this.prefix(p)
        )
            return null;
        return name;
    }

    /** `Path::file_stem`. */
    fileStem(p: string): string | null {
        const comps = this.components(p);
        const name = comps[comps.length - 1];
        if (name === undefined || name === this.sep || name === ".." || name === this.prefix(p))
            return null;
        const dot = name.lastIndexOf(".");
        return dot <= 0 ? name : name.slice(0, dot);
    }

    /** `Path::extension`. */
    extension(p: string): string | null {
        const comps = this.components(p);
        const name = comps[comps.length - 1];
        if (name === undefined || name === ".." || name === this.sep) return null;
        const dot = name.lastIndexOf(".");
        return dot <= 0 ? null : name.slice(dot + 1);
    }

    /** `Path::with_extension`: the file name's extension replaced (removed when `ext` is ""). */
    withExtension(p: string, ext: string): string {
        let end = p.length;
        while (end > 0 && this.isSep(p[end - 1])) end--;
        const base = p.slice(0, end);
        const stem = this.fileStem(base);
        const comps = this.components(base);
        const name = comps[comps.length - 1];
        if (stem === null || name === undefined) return p;
        const head = base.slice(0, base.length - name.length);
        return ext.length > 0 ? `${head}${stem}.${ext}` : `${head}${stem}`;
    }

    /** `Path::strip_prefix` (component-wise), as a `/`-free relative path or `null`. */
    stripPrefix(p: string, base: string): string | null {
        const pc = this.components(p);
        const bc = this.components(base);
        if (bc.length > pc.length) return null;
        for (let i = 0; i < bc.length; i++) if (pc[i] !== bc[i]) return null;
        return pc.slice(bc.length).join(this.sep);
    }
}
