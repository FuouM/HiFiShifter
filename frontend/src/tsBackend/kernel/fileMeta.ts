/** Port of the file-metadata helpers of `audio_utils.rs` and `state/payload.rs`. */

import type { Clip } from "../serde/kernelSchema.gen.ts";
import { activeTake } from "./clip.ts";
import type { HostFs } from "./host.ts";
import { applyTakeToClip } from "./take.ts";

const FNV_OFFSET = 14695981039346656037n;
const FNV_PRIME = 1099511628211n;
const MASK64 = (1n << 64n) - 1n;
const HEAD_TAIL_BYTES = 64 * 1024;

function fnv(h: bigint, data: Uint8Array): bigint {
    for (const b of data) h = ((h ^ BigInt(b)) * FNV_PRIME) & MASK64;
    return h;
}

/**
 * `compute_file_fingerprint`: FNV-1a 64 over the file length (little endian) and the first
 * and last 64 KB (the whole file when it is at most 128 KB).
 */
export async function computeFileFingerprint(fs: HostFs, path: string): Promise<bigint | null> {
    const stat = await fs.stat(path);
    if (stat === null) return null;
    const len = new Uint8Array(8);
    new DataView(len.buffer).setBigUint64(0, BigInt(stat.size), true);
    let h = fnv(FNV_OFFSET, len);
    if (stat.size <= HEAD_TAIL_BYTES * 2) {
        const all = await fs.readRange(path, 0, stat.size);
        if (all === null) return null;
        return fnv(h, all);
    }
    const head = await fs.readRange(path, 0, HEAD_TAIL_BYTES);
    const tail = await fs.readRange(path, stat.size - HEAD_TAIL_BYTES, HEAD_TAIL_BYTES);
    if (head === null || tail === null) return null;
    h = fnv(h, head);
    return fnv(h, tail);
}

/**
 * `TimelineState::populate_clip_file_metadata`: size, mtime and fingerprint from disk for
 * each take (a persisted fingerprint wins), channels backfilled from the header.
 */
export async function populateClipFileMetadata(fs: HostFs, clip: Clip): Promise<void> {
    for (const take of clip.takes) {
        const sourcePath = take.source_path;
        if (sourcePath === null || !(await fs.exists(sourcePath))) continue;
        const stat = await fs.stat(sourcePath);
        if (stat !== null) {
            take.source_file_size = stat.size;
            take.source_file_mtime = stat.mtimeSec;
        }
        if (take.source_file_fingerprint === null) {
            const fp = await computeFileFingerprint(fs, sourcePath);
            if (fp !== null) take.source_file_fingerprint = fp;
        }
        if (take.source_channels === null && fs.audioChannels) {
            const channels = await fs.audioChannels(sourcePath);
            if (channels !== null && channels > 0) take.source_channels = channels;
        }
    }
    applyTakeToClip(structuredClone(activeTake(clip)), clip);
}
