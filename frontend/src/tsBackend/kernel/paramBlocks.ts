/** Port of the parts of `param_blocks/mod.rs` the session layer needs. */

import { encode } from "../serde/codec.ts";
import type {
    Clip,
    ParamBlockEditSet,
    TimelineState,
    TrackParamsState,
} from "../serde/kernelSchema.gen.ts";
import { MANUAL_DEFAULTS } from "../serde/manualCodecs.ts";
import { toJsonText } from "../serde/ser.ts";
import { blake3Hex } from "./blake3.ts";
import { resolvedContentIdentity } from "./clip.ts";

/**
 * `pitch_analysis::cache::content_generation`: per-content generation, bumped when a source
 * is re-published (0 until then). The registry is per process in Rust, per session here.
 */
const contentGenerations = new Map<string, number>();

export function contentGeneration(token: string): number {
    return contentGenerations.get(token) ?? 0;
}

/** `bump_content_generation` (for the analysis port; tests reset it with `clear`). */
export function bumpContentGeneration(token: string): number {
    const next = contentGeneration(token) + 1;
    contentGenerations.set(token, next);
    return next;
}

export function clearContentGenerations(): void {
    contentGenerations.clear();
}

function u64le(v: number | bigint): Uint8Array {
    const out = new Uint8Array(8);
    new DataView(out.buffer).setBigUint64(0, BigInt.asUintN(64, BigInt(v)), true);
    return out;
}

function u32le(v: number): Uint8Array {
    const out = new Uint8Array(4);
    new DataView(out.buffer).setUint32(0, v >>> 0, true);
    return out;
}

/** `source_digest`: the source-side key a take's syllable analysis is valid for. */
export function sourceDigest(clip: Clip, framePeriodMs: number): string {
    const text = new TextEncoder();
    const parts: Uint8Array[] = [text.encode("take_syllable_v2_content_identity")];
    const identity = resolvedContentIdentity(clip);
    if (identity !== null) {
        parts.push(text.encode(identity.token));
        parts.push(u64le(contentGeneration(identity.token)));
    } else {
        parts.push(text.encode(clip.source_path ?? ""));
        parts.push(u64le(clip.source_file_fingerprint ?? 0n));
    }
    parts.push(u64le(clip.source_file_size ?? 0));
    parts.push(u64le(clip.source_file_mtime ?? 0));
    parts.push(u64le(clip.duration_frames ?? 0));
    parts.push(u32le(clip.source_sample_rate ?? 0));
    // `(x * 1000.0).round() as u32`: Rust rounds half away from zero and saturates.
    const scaled = Math.max(framePeriodMs, 0.1) * 1000;
    const rounded = Math.sign(scaled) * Math.round(Math.abs(scaled));
    parts.push(u32le(Math.min(Math.max(rounded, 0), 0xffffffff)));
    const total = parts.reduce((n, p) => n + p.length, 0);
    const bytes = new Uint8Array(total);
    let offset = 0;
    for (const p of parts) {
        bytes.set(p, offset);
        offset += p.length;
    }
    return blake3Hex(bytes);
}

/** `TrackParamsState::is_empty_project_data`. */
export function isEmptyProjectData(p: TrackParamsState): boolean {
    return (
        p.pitch_orig.length === 0 &&
        p.pitch_edit.length === 0 &&
        !p.pitch_edit_user_modified &&
        p.tension_orig.length === 0 &&
        p.tension_edit.length === 0 &&
        Object.keys(p.extra_curves).length === 0 &&
        Object.keys(p.extra_params).length === 0 &&
        p.param_block_edits.blocks.length === 0
    );
}

/**
 * `timeline_equal_except_blocks`: equal once every block edit set and block view is removed
 * (compared as `serde_json::Value`, as the kernel does).
 */
export function timelineEqualExceptBlocks(left: TimelineState, right: TimelineState): boolean {
    const strip = (tl: TimelineState): string => {
        const copy = structuredClone(tl);
        for (const [root, params] of Object.entries(copy.params_by_root_track)) {
            params.param_block_edits = MANUAL_DEFAULTS.ParamBlockEditSet() as ParamBlockEditSet;
            params.param_block_view = null;
            if (isEmptyProjectData(params)) delete copy.params_by_root_track[root];
        }
        return toJsonText(encode("TimelineState", copy), { asValue: true });
    };
    return strip(left) === strip(right);
}
