/**
 * Port of the pure parts of the kernel's logging policy: `log_policy::LogVerbosity` (levels,
 * parse, the level -> policy matrix) and the `logfile` line helpers (`log_field`,
 * `strip_prefix`). Where logs go, rotation and the persisted setting stay with the host.
 */

export type LogVerbosity = "off" | "low" | "medium" | "high";

export const LOG_VERBOSITIES: readonly LogVerbosity[] = ["off", "low", "medium", "high"];

/** `log_policy::POLICY_VERSION`. */
export const LOG_POLICY_VERSION = 1;

export interface LogPolicy {
    verbosity: LogVerbosity;
    fileEnabled: boolean;
    frontendAccept: { error: boolean; warn: boolean; info: boolean; debug: boolean };
    detailCapChars: number;
    maxSingleLineChars: number;
    maxFileBytes: number;
    maxFiles: number;
}

/** `LogVerbosity::parse`: trimmed, ASCII case-insensitive. */
export function parseLogVerbosity(value: string): LogVerbosity | null {
    const wanted = value.trim().replace(/[A-Z]/g, (c) => c.toLowerCase());
    return LOG_VERBOSITIES.find((level) => level === wanted) ?? null;
}

/** `LogVerbosity::policy`: the only level -> policy mapping. */
export function logPolicy(verbosity: LogVerbosity): LogPolicy {
    const [maxFileBytes, maxFiles, detailCapChars] =
        verbosity === "off"
            ? [0, 0, 0]
            : verbosity === "low"
              ? [8 * 1024 * 1024, 3, 1000]
              : verbosity === "medium"
                ? [8 * 1024 * 1024, 3, 2000]
                : [8 * 1024 * 1024, 5, 4000];
    const enabled = verbosity !== "off";
    return {
        verbosity,
        fileEnabled: enabled,
        frontendAccept: {
            error: enabled,
            warn: enabled && verbosity !== "low",
            info: verbosity === "medium" || verbosity === "high",
            debug: verbosity === "high",
        },
        detailCapChars,
        maxSingleLineChars: enabled ? 4096 : 0,
        maxFileBytes,
        maxFiles,
    };
}

/** Rust `char::is_control` (general category Cc). */
const isControl = (ch: string): boolean => /^\p{Cc}$/u.test(ch);

/**
 * `logfile::log_field`: one line, at most `maxChars` characters (code points), newlines and
 * tabs escaped, other control characters dropped (no forged log lines).
 */
export function logField(text: string, maxChars: number): string {
    let out = "";
    let index = 0;
    for (const ch of text) {
        if (index >= maxChars) return `${out}…(truncated)`;
        index += 1;
        if (ch === "\n") out += "\\n";
        else if (ch === "\r") out += "\\r";
        else if (ch === "\t") out += "\\t";
        else if (!isControl(ch)) out += ch;
    }
    return out;
}

/** `YYYY-MM-DD HH:MM:SS` at the start (shape only). */
function looksLikeTimestamp(text: string): boolean {
    return /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}/.test(text);
}

const isLevelTag = (text: string): boolean =>
    ["TRACE", "DEBUG", "INFO", "WARN", "ERROR"].includes(text);

const isTargetTag = (text: string): boolean => /^[A-Za-z0-9_:.-]+$/.test(text);

/** Rust `str::trim_start` (Unicode whitespace). */
const trimStart = (s: string): string => s.replace(/^\s+/u, "");

/**
 * `logfile::strip_prefix`: drops our own `[timestamp] [LEVEL] target: ` prefix from a line the
 * frontend already formatted; anything else is kept verbatim.
 */
export function stripLogPrefix(line: string): string {
    let rest = trimStart(line);
    if (!rest.startsWith("[")) return rest;
    const close = rest.indexOf("]", 1);
    if (close < 0) return rest;
    if (!looksLikeTimestamp(rest.slice(1, close))) return rest;
    rest = trimStart(rest.slice(close + 1));
    if (rest.startsWith("[")) {
        const levelClose = rest.indexOf("]", 1);
        if (levelClose >= 0 && isLevelTag(rest.slice(1, levelClose).trim())) {
            rest = trimStart(rest.slice(levelClose + 1));
            const sep = rest.indexOf(": ");
            if (sep >= 0 && isTargetTag(rest.slice(0, sep))) rest = trimStart(rest.slice(sep + 2));
        }
    }
    return rest;
}
