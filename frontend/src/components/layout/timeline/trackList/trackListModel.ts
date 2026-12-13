/**
 * Pure model of the track header list: colour palette, level-meter maths and
 * aggregation, reorder/nest drop targeting and small DOM-target predicates. No React.
 */

import type { TrackInfo, TrackMeterInfo } from "../../../../features/session/sessionTypes";
import type { MessageKey } from "../../../../i18n/messages";

/** Color palette options shown when creating a new track.
 * 色值选取与归一化带（s 0.30-0.46、感知亮度 0.50-0.60）对齐：暖色系
 * （橙/黄/红）取更亮的原色，避免亮度归一化把它们抬成"洗白"的粉调；
 * 灰色为默认轨道色。 */
export const TRACK_COLOR_PALETTE_KEYS: { value: string; key: MessageKey }[] = [
    { value: "#74787e", key: "color_gray" },
    { value: "#4a8fd1", key: "color_blue" },
    { value: "#7b6bc4", key: "color_purple" },
    { value: "#43a875", key: "color_green" },
    { value: "#d68a52", key: "color_orange" },
    { value: "#d982a8", key: "color_pink" },
    { value: "#bb5fae", key: "color_magenta" },
    { value: "#d4bc55", key: "color_yellow" },
    { value: "#cf5252", key: "color_red" },
];
export const TRACK_METER_MIN_DB = -48;
export const TRACK_METER_MAX_DB = 3;
// 推子与 clip 增益共用同一个值域（见 `utils/gainDb`）。此前这里的上界是 12，
// 而混音侧按 4.0 线性（= +12.04 dB）钳制 —— 两处都写死，改一处就会分叉。
export const TRACK_GAIN_WHEEL_STEP_DB = 0.5;
export const TRACK_GAIN_WHEEL_FINE_STEP_DB = 0.1;
export const TRACK_GAIN_WHEEL_COMMIT_DEBOUNCE_MS = 120;

export function linearToDb(linear: number): number {
    if (!Number.isFinite(linear) || linear <= 1e-6) return -Infinity;
    return 20 * Math.log10(linear);
}

export function meterHeightPercent(linear: number): number {
    const db = linearToDb(linear);
    if (!Number.isFinite(db)) return 0;
    const normalized =
        (Math.min(TRACK_METER_MAX_DB, Math.max(TRACK_METER_MIN_DB, db)) - TRACK_METER_MIN_DB) /
        (TRACK_METER_MAX_DB - TRACK_METER_MIN_DB);
    return normalized * 100;
}

export function formatPeakLabel(maxPeakLinear: number, clipped: boolean): string {
    if (clipped || maxPeakLinear >= 1) {
        const overDb = linearToDb(Math.max(1, maxPeakLinear));
        return Number.isFinite(overDb) ? `+${Math.max(0, overDb).toFixed(1)}` : "+0.0";
    }
    const db = linearToDb(maxPeakLinear);
    if (!Number.isFinite(db)) return "-inf";
    return db.toFixed(1);
}

/** SoulWindow `.daw-meter` zone class: the fill takes the colour of the zone the peak is in. */
export function meterZoneClass(peakLinear: number, clipped: boolean): string {
    if (clipped || peakLinear >= 1) return "is-clip";
    const db = linearToDb(peakLinear);
    if (db >= -6) return "is-hot";
    if (db >= -18) return "is-warn";
    return "";
}

/** Post-group meter per track: each parent shows the max of itself and its children. */
export function aggregateTrackMeters(
    tracks: readonly TrackInfo[],
    trackMeters: Readonly<Record<string, TrackMeterInfo>>,
): Record<string, TrackMeterInfo> {
    const childrenByParent = new Map<string | null, string[]>();
    for (const tr of tracks) {
        const parentId = tr.parentId ?? null;
        const list = childrenByParent.get(parentId);
        if (list) {
            list.push(tr.id);
        } else {
            childrenByParent.set(parentId, [tr.id]);
        }
    }

    const cache = new Map<string, TrackMeterInfo>();
    const visiting = new Set<string>();

    const visit = (trackId: string): TrackMeterInfo => {
        const cached = cache.get(trackId);
        if (cached) return cached;

        if (visiting.has(trackId)) {
            return { peakLinear: 0, maxPeakLinear: 0, clipped: false };
        }
        visiting.add(trackId);

        const own = trackMeters[trackId] ?? {
            peakLinear: 0,
            maxPeakLinear: 0,
            clipped: false,
        };
        const merged: TrackMeterInfo = {
            peakLinear: own.peakLinear,
            maxPeakLinear: own.maxPeakLinear,
            clipped: own.clipped,
        };

        for (const childId of childrenByParent.get(trackId) ?? []) {
            const child = visit(childId);
            if (child.peakLinear > merged.peakLinear) merged.peakLinear = child.peakLinear;
            if (child.maxPeakLinear > merged.maxPeakLinear)
                merged.maxPeakLinear = child.maxPeakLinear;
            if (child.clipped) merged.clipped = true;
        }

        visiting.delete(trackId);
        cache.set(trackId, merged);
        return merged;
    };

    const out: Record<string, TrackMeterInfo> = {};
    for (const tr of tracks) {
        out[tr.id] = visit(tr.id);
    }
    return out;
}

/** Meter shown per track: child meters are divided back by their ancestors' gain. */
export function resolveTrackMeterDisplay(
    tracks: readonly TrackInfo[],
    aggregatedTrackMeters: Readonly<Record<string, TrackMeterInfo>>,
    backendTrackVolumeById: Readonly<Record<string, number>>,
    parentById: ReadonlyMap<string, string | null>,
): Record<string, TrackMeterInfo> {
    const out: Record<string, TrackMeterInfo> = {};
    for (const tr of tracks) {
        const postGroup = aggregatedTrackMeters[tr.id] ?? {
            peakLinear: 0,
            maxPeakLinear: 0,
            clipped: false,
        };

        let ancestorGain = 1;
        let cur = tr.parentId ?? null;
        let guard = 0;
        while (cur && guard++ < 2048) {
            ancestorGain *= backendTrackVolumeById[cur] ?? 1;
            cur = parentById.get(cur) ?? null;
        }

        if ((tr.parentId ?? null) == null || ancestorGain <= 1e-6) {
            out[tr.id] = postGroup;
            continue;
        }

        const peakLinear = Math.max(0, postGroup.peakLinear / ancestorGain);
        const maxPeakLinear = Math.max(0, postGroup.maxPeakLinear / ancestorGain);
        out[tr.id] = {
            peakLinear,
            maxPeakLinear,
            clipped: peakLinear >= 1 || maxPeakLinear >= 1,
        };
    }
    return out;
}

/** List container geometry: viewport rect origin and scroll offset (CSS px). */
export interface TrackListGeometry {
    top: number;
    left: number;
    scrollTop: number;
}

/** Where a dragged track header lands. */
export interface TrackDropSpec {
    parentTrackId: string | null;
    targetIndex: number;
    mode: "reorder" | "nest";
}

export function wouldCreateCycle(
    parentById: ReadonlyMap<string, string | null>,
    trackId: string,
    parentTrackId: string | null,
): boolean {
    let cur = parentTrackId;
    let guard = 0;
    while (cur && guard++ < 1000) {
        if (cur === trackId) return true;
        cur = parentById.get(cur) ?? null;
    }
    return false;
}

export function siblingsOf(tracks: readonly TrackInfo[], parentTrackId: string | null): string[] {
    const out: string[] = [];
    for (const tr of tracks) {
        if ((tr.parentId ?? null) === parentTrackId) out.push(tr.id);
    }
    return out;
}

export function trackAtClientY(
    tracks: readonly TrackInfo[],
    rowHeight: number,
    list: TrackListGeometry | null,
    clientY: number,
): {
    track: TrackInfo | null;
    yInRow: number;
    index: number;
} {
    if (!list) return { track: null, yInRow: 0, index: -1 };
    const y = clientY - list.top + list.scrollTop;
    const rawIdx = Math.floor(y / rowHeight);
    // 当鼠标在列表上方时，clamp 到第一个轨道（yInRow=0），使拖拽可以插入到顶部
    if (rawIdx < 0) {
        return { track: tracks[0] ?? null, yInRow: 0, index: 0 };
    }
    const yInRow = y - rawIdx * rowHeight;
    if (rawIdx >= tracks.length) return { track: null, yInRow, index: rawIdx };
    return { track: tracks[rawIdx] ?? null, yInRow, index: rawIdx };
}

export function computeDropSpec(args: {
    tracks: readonly TrackInfo[];
    parentById: ReadonlyMap<string, string | null>;
    rowHeight: number;
    list: TrackListGeometry | null;
    draggingTrackId: string;
    clientX: number;
    clientY: number;
    copyMode?: boolean;
}): TrackDropSpec {
    const { tracks, parentById, rowHeight, list, draggingTrackId, clientX, clientY } = args;
    const copyMode = args.copyMode ?? false;
    const bounds = list;

    // 复制模式下源轨道原地不动、仍在列表中，因此同级列表不做剔除，
    // 插入索引直接对应可见行缝；后端“先克隆（紧贴源）再移动到
    // target_index”的组合会把它映射到完全相同的位置。

    // 当鼠标在列表容器上方时，直接插入到顶层第一个位置。
    if (bounds && clientY < bounds.top && tracks.length > 0) {
        return {
            parentTrackId: null,
            targetIndex: 0,
            mode: "reorder",
        };
    }

    const { track: over, yInRow } = trackAtClientY(tracks, rowHeight, list, clientY);

    // Dropping outside -> append as root.
    if (!over) {
        const roots = copyMode
            ? siblingsOf(tracks, null)
            : siblingsOf(tracks, null).filter((id) => id !== draggingTrackId);
        return {
            parentTrackId: null,
            targetIndex: roots.length,
            mode: "reorder",
        };
    }

    const overIndent = Math.max(0, (over.depth ?? 0) * 16);
    const localX = bounds ? clientX - bounds.left : clientX;
    const nest = over.id !== draggingTrackId && localX > 24 + overIndent + 40;

    if (nest) {
        const parentTrackId = over.id;
        // 复制模式不存在自嵌套环（克隆尚未入树），无需环检测。
        if (!copyMode && wouldCreateCycle(parentById, draggingTrackId, parentTrackId)) {
            const roots = siblingsOf(tracks, null).filter((id) => id !== draggingTrackId);
            return {
                parentTrackId: null,
                targetIndex: roots.length,
                mode: "reorder",
            };
        }
        const children = copyMode
            ? siblingsOf(tracks, parentTrackId)
            : siblingsOf(tracks, parentTrackId).filter((id) => id !== draggingTrackId);
        return {
            parentTrackId,
            targetIndex: children.length,
            mode: "nest",
        };
    }

    let parentTrackId = over.parentId ?? null;
    if (!copyMode && wouldCreateCycle(parentById, draggingTrackId, parentTrackId)) {
        parentTrackId = null;
    }

    if (over.id === draggingTrackId && !copyMode) {
        const siblingsIncl = siblingsOf(tracks, parentTrackId);
        const indexSelf = Math.max(0, siblingsIncl.indexOf(draggingTrackId));
        return { parentTrackId, targetIndex: indexSelf, mode: "reorder" };
    }

    const siblings = copyMode
        ? siblingsOf(tracks, parentTrackId)
        : siblingsOf(tracks, parentTrackId).filter((id) => id !== draggingTrackId);
    const baseIndex = Math.max(0, siblings.indexOf(over.id));
    // 使用 35% 边缘区域：上 35% 插入到上方，下 35% 插入到下方，中间 30% 保持不动
    const edgeZone = rowHeight * 0.35;
    const insertAfter = yInRow > rowHeight - edgeZone;
    const insertBefore = yInRow < edgeZone;

    if (copyMode) {
        // 复制模式：每次放置都产生一个克隆。落在目标行上缘 → 插到它前面；
        // 中间与下缘 → 插到它后面（含源轨道自身行，即“复制到源下方”）。
        return {
            parentTrackId,
            targetIndex: Math.min(siblings.length, baseIndex + (insertBefore ? 0 : 1)),
            mode: "reorder",
        };
    }

    // 如果鼠标在中间区域，保持原位不触发重排。
    if (!insertAfter && !insertBefore) {
        const siblingsIncl = siblingsOf(tracks, parentTrackId);
        const indexSelf = Math.max(0, siblingsIncl.indexOf(draggingTrackId));
        // 如果不在同一层级，则追加到末尾。
        const targetIndex = indexSelf >= 0 ? indexSelf : siblings.length;
        return { parentTrackId, targetIndex, mode: "reorder" };
    }
    const targetIndex = Math.min(siblings.length, baseIndex + (insertAfter ? 1 : 0));
    return { parentTrackId, targetIndex, mode: "reorder" };
}

export function isEditableTarget(target: EventTarget | null) {
    const el = target as HTMLElement | null;
    if (!el) return false;
    const tag = (el.tagName ?? "").toLowerCase();
    if (tag === "input" || tag === "textarea" || tag === "select") return true;
    if (el.isContentEditable) return true;
    if (el.closest?.('input,textarea,select,[contenteditable="true"]')) return true;
    return false;
}

export function isArrowNavigationKey(key: string): boolean {
    return key === "arrowup" || key === "arrowdown" || key === "arrowleft" || key === "arrowright";
}
