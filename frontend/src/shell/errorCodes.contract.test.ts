// Contract: every backend error code the frontend matches on exists in the backend's
// ErrorCode enum (hifishifter_kernel::error_code). The golden list is written from that enum and
// pinned by the kernel test `error_codes_match_the_golden_list`, so a renamed or removed code
// fails one side or the other.
import { readFileSync } from "node:fs";
import { expect, test } from "vitest";

import { errorCodeKey } from "./statusMessages";

const GOLDEN_PATH = "../backend/hifishifter-kernel/tests/fixtures/error-codes.txt";

function backendCodes(): Set<string> {
    return new Set(
        readFileSync(GOLDEN_PATH, "utf8")
            .split(/\r?\n/)
            .map((line) => line.trim())
            .filter((line) => line.length > 0 && !line.startsWith("#")),
    );
}

/** Codes that are not ErrorCode members on purpose, with the reason. */
const NOT_KERNEL_CODES: Record<string, string> = {
    import_audio_failed: "frontend-synthesized (audio import fulfilled with ok=false)",
    import_audio_stalled: "frontend-synthesized (pending import never claimed by the host)",
    clipboard_not_found: "hifishifter-clipboard VsClipboardError::code (below the kernel)",
    clipboard_invalid_format: "hifishifter-clipboard VsClipboardError::code (below the kernel)",
    clipboard_scope_unsupported: "plugin editor (vocalshifter_paste.rs)",
};

/** Backend codes the frontend compares directly (outside errorCodeKey). */
const DIRECTLY_MATCHED = [
    "export_cancelled",
    "format_extension_mismatch",
    "midi_pitch_source_stale",
    "midi_smf_empty",
    "quick_export_file_name_required",
    "quick_export_output_dir_required",
    "source_missing",
];

test("the golden list is sorted, unique snake_case", () => {
    const lines = [...backendCodes()];
    expect(lines).toEqual([...lines].sort());
    for (const code of lines) {
        expect(code).toMatch(/^[a-z0-9]+(_[a-z0-9]+)*$/);
    }
});

test("every backend code in errorCodeKey is a kernel ErrorCode", () => {
    const codes = backendCodes();
    const machineKeys = Object.keys(errorCodeKey).filter((key) => /^[a-z0-9_]+$/.test(key));
    const missing = machineKeys.filter((key) => !codes.has(key) && !(key in NOT_KERNEL_CODES));
    expect(missing).toEqual([]);
});

test("codes the frontend compares directly are kernel ErrorCodes", () => {
    const codes = backendCodes();
    expect(DIRECTLY_MATCHED.filter((code) => !codes.has(code))).toEqual([]);
});
