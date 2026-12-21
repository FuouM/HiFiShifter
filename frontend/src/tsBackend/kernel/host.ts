/**
 * What the kernel port needs from the machine it runs on: file metadata, file bytes and the
 * path rules of the platform. The Rust kernel calls `std::fs` and `std::path` directly; the TS
 * backend receives a `HostFs` instead (Tauri, browser or in-memory for tests).
 */

export type PathFlavor = "posix" | "windows";

export interface FileStat {
    size: number;
    /** Modification time, whole Unix seconds. */
    mtimeSec: number | null;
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
    /** Channel count from the audio header (`try_read_audio_header_only`), if known. */
    audioChannels?(path: string): Promise<number | null>;
    /** `app_paths::remap_legacy_app_path`: an old app-data path moved by a layout migration. */
    remapLegacyAppPath?(path: string): Promise<string | null>;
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

    /** `Path::strip_prefix` (component-wise), as a `/`-free relative path or `null`. */
    stripPrefix(p: string, base: string): string | null {
        const pc = this.components(p);
        const bc = this.components(base);
        if (bc.length > pc.length) return null;
        for (let i = 0; i < bc.length; i++) if (pc[i] !== bc[i]) return null;
        return pc.slice(bc.length).join(this.sep);
    }
}
