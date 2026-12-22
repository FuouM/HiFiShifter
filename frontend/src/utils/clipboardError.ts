/**
 * Mapping of clipboard error codes to status-bar message i18n keys.
 * Matches on the first error-code token exactly; unknown codes return an empty string.
 * Design notes: docs/frontend/utils/clipboardError.md
 */
const CLIPBOARD_ERROR_CODE_KEYS: Record<string, string> = {
    timeline_clipboard_empty: "clipboard_error_empty",
    clipboard_empty: "clipboard_error_empty",
};

export function clipboardErrorKey(error: string): string {
    const code = error.split(/[;:\s]/, 1)[0] ?? "";
    return CLIPBOARD_ERROR_CODE_KEYS[code] ?? "";
}
