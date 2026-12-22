/**
 * Plain export-target logic for the export audio dialog: dialog value types, path
 * helpers and the per-root-track target groups (with the mute/empty exclusion rule).
 */
import type { TrackInfo } from "../../../features/session/sessionTypes";

export type ExportMode = "project" | "separated";
export type ExportRangeKind = "all" | "custom";
export type Mp3ModeKind = "cbr" | "vbr";

export type TargetKind = "root" | "sub";

/** Path-like text inputs that accept placeholder tokens. */
export type ExportInputKey =
    "projectOutputDir" | "projectFileName" | "separatedOutputDir" | "separatedNamePattern";

export interface TargetOption {
    id: string;
    kind: TargetKind;
    trackId: string;
    trackName: string;
    trackIndex: number;
    excludedByRule: boolean;
    label: string;
}

export interface TargetGroup {
    id: string;
    title: string;
    isGroup: boolean;
    options: TargetOption[];
}

export function normalizePathKey(input: string) {
    return input.trim().replace(/\\/g, "/").replace(/\/+/g, "/").toLowerCase();
}

/** 取文件路径的父目录（兼容 Windows `\` 与 POSIX `/`）；无目录分隔符时返回空串。 */
export function parentDirOfPath(filePath: string): string {
    const trimmed = filePath.replace(/[\\/]+$/, "");
    const idx = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
    return idx > 0 ? trimmed.slice(0, idx) : "";
}

/** 从导出结果收集实际写出的产物路径：分轨模式为多个文件，工程模式为单个文件。 */
export function collectExportPaths(result: {
    path?: string;
    tracks?: Array<{ path?: string; ok?: boolean }>;
}): string[] {
    const paths: string[] = [];
    if (Array.isArray(result.tracks)) {
        for (const track of result.tracks) {
            // 跳过被跳过 / 写入失败的目标（ok:false），它们没有可用产物。
            if (track?.ok === false) continue;
            if (typeof track?.path === "string" && track.path) paths.push(track.path);
        }
    }
    if (typeof result.path === "string" && result.path && !paths.includes(result.path)) {
        paths.push(result.path);
    }
    return paths;
}

export function buildTargetGroups(
    tracks: TrackInfo[],
    clips: { trackId: string; muted: boolean }[],
    mainSuffix: string,
    subSuffix: string,
): TargetGroup[] {
    if (tracks.length === 0) return [];

    const indexWidth = String(tracks.length).length;
    const indexMap = new Map<string, number>();
    const trackMap = new Map<string, TrackInfo>();
    const parentMap = new Map<string, string | null>();

    tracks.forEach((track, index) => {
        const trackIndex = index + 1;
        indexMap.set(track.id, trackIndex);
        trackMap.set(track.id, track);
        parentMap.set(track.id, track.parentId ?? null);
    });

    const rootTrackIds = tracks
        .filter((track) => (track.parentId ?? null) === null)
        .map((track) => track.id);

    // 预计算每个轨道是否包含片段以及是否包含未静音片段，以避免在 isTrackExcludedByRule 中反复遍历 clips。
    const trackClipStats = new Map<string, { hasAnyClip: boolean; hasAnyUnmutedClip: boolean }>();
    clips.forEach((clip) => {
        const existing = trackClipStats.get(clip.trackId) ?? {
            hasAnyClip: false,
            hasAnyUnmutedClip: false,
        };
        const updated = {
            hasAnyClip: true,
            hasAnyUnmutedClip: existing.hasAnyUnmutedClip || !clip.muted,
        };
        trackClipStats.set(clip.trackId, updated);
    });

    function isTrackExcludedByRule(trackId: string): boolean {
        const track = trackMap.get(trackId);
        if (!track) return true;
        if (track.muted) return true;

        const stats = trackClipStats.get(trackId);
        if (!stats) return true;
        if (!stats.hasAnyClip) return true;
        if (!stats.hasAnyUnmutedClip) return true;

        return false;
    }

    function resolveRootTrackId(trackId: string): string {
        let current = trackId;
        let safety = 0;
        while (safety < tracks.length + 2) {
            const parentId = parentMap.get(current) ?? null;
            if (!parentId) return current;
            current = parentId;
            safety += 1;
        }
        return trackId;
    }

    function formatTrackLabel(trackIndex: number, trackName: string, suffix: string): string {
        const indexText = String(trackIndex).padStart(indexWidth, "0");
        return `[${indexText}] ${trackName} ${suffix}`;
    }

    return rootTrackIds
        .map((rootTrackId) => {
            const rootTrack = trackMap.get(rootTrackId);
            if (!rootTrack) return null;
            const rootIndex = indexMap.get(rootTrackId) ?? 1;

            const childTracks = tracks.filter((track) => {
                if (track.id === rootTrackId) return false;
                return resolveRootTrackId(track.id) === rootTrackId;
            });
            const isGroup = childTracks.length > 0;
            const branchTracks = [rootTrack, ...childTracks];
            const rootSelfExcluded = isTrackExcludedByRule(rootTrack.id);
            const rootBranchExcluded = branchTracks.every((track) =>
                isTrackExcludedByRule(track.id),
            );

            const options: TargetOption[] = [];
            options.push({
                id: `root:${rootTrackId}`,
                kind: "root",
                trackId: rootTrackId,
                trackName: rootTrack.name,
                trackIndex: rootIndex,
                excludedByRule: isGroup ? rootBranchExcluded : rootSelfExcluded,
                label: isGroup
                    ? formatTrackLabel(rootIndex, rootTrack.name, mainSuffix)
                    : `[${String(rootIndex).padStart(indexWidth, "0")}] ${rootTrack.name}`,
            });

            if (isGroup) {
                options.push({
                    id: `sub:${rootTrackId}`,
                    kind: "sub",
                    trackId: rootTrackId,
                    trackName: rootTrack.name,
                    trackIndex: rootIndex,
                    excludedByRule: rootSelfExcluded,
                    label: formatTrackLabel(rootIndex, rootTrack.name, subSuffix),
                });
            }

            for (const track of childTracks) {
                const currentIndex = indexMap.get(track.id) ?? 1;
                options.push({
                    id: `sub:${track.id}`,
                    kind: "sub",
                    trackId: track.id,
                    trackName: track.name,
                    trackIndex: currentIndex,
                    excludedByRule: isTrackExcludedByRule(track.id),
                    label: formatTrackLabel(currentIndex, track.name, subSuffix),
                });
            }

            const rootTitleIndex = String(rootIndex).padStart(indexWidth, "0");
            return {
                id: rootTrackId,
                title: `[${rootTitleIndex}] ${rootTrack.name}`,
                isGroup,
                options,
            };
        })
        .filter((item): item is TargetGroup => Boolean(item));
}
