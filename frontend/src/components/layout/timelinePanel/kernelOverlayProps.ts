/**
 * Pure builders for the kernel view's overlay props (drag ghost, file drop preview,
 * new-track drop row): content-pixel geometry plus track-tinted backgrounds. No React.
 */

import { normalizedTrackColorCss } from "../timeline/runtime/timelineCanvasStyle";
import { NEW_TRACK_SENTINEL } from "../timeline/constants";

/** One dragged clip ghost (content px). */
export interface KernelGhostItem {
    key: string;
    leftPx: number;
    widthPx: number;
    trackId: string;
}

/** Ghost overlay prop: each item gets header/body backgrounds mixed with its track colour. */
export function buildKernelGhostProp(
    kernelGhost: readonly KernelGhostItem[] | null,
    tracks: ReadonlyArray<{ id: string; color?: string | null }>,
    darkMode: boolean,
    contentWidth: number,
    contentHeight: number,
) {
    return kernelGhost === null
        ? undefined
        : {
              // ghost 的轨道着色与真实 clip 同源（旧实现
              // 用 color-mix + 归一化轨道色）。
              items: kernelGhost.map((item) => {
                  const trackColor = tracks.find((t) => t.id === item.trackId)?.color || undefined;
                  const tint =
                      trackColor === undefined
                          ? null
                          : normalizedTrackColorCss(trackColor, darkMode);
                  return {
                      ...item,
                      headerBackground:
                          tint === null
                              ? "var(--qt-clip-bg)"
                              : `color-mix(in oklab, var(--qt-clip-bg) 40%, ${tint} 60%)`,
                      bodyBackground:
                          tint === null
                              ? "var(--qt-clip-bg)"
                              : `color-mix(in oklab, var(--qt-clip-bg) 45%, ${tint} 55%)`,
                  };
              }),
              contentWidth,
              contentHeight,
          };
}

/** File drop preview prop (a missing duration previews as one second). */
export function buildKernelDropPreviewProp(
    dropPreview: {
        trackId: string | null;
        fileName: string;
        startSec: number;
        durationSec: number;
    } | null,
    pxPerSec: number,
    contentWidth: number,
    contentHeight: number,
) {
    // 【不能因为 `trackId === null` 就不渲染】`null` 表示
    // 落在全部轨道之下（将新建轨道）：旧实现用
    // `rowTopForTrackId(null) = tracks.length × rowHeight`
    // 把预览画在**新轨道那一行**，用户能看到素材预览。
    // 面板这里曾直接传 `undefined`，于是拖到下方完全没有
    // 预览（`contentHeight` 已经为哨兵行留了高度，见
    // `useTimelineState` 的 `dropExtraRows`）。
    return dropPreview === null
        ? undefined
        : {
              leftPx: Math.max(0, dropPreview.startSec * pxPerSec),
              widthPx: Math.max(
                  1,
                  pxPerSec * (dropPreview.durationSec > 0 ? dropPreview.durationSec : 1),
              ),
              trackId: dropPreview.trackId,
              fileName: dropPreview.fileName,
              contentWidth,
              contentHeight,
          };
}

/** New-track drop row prop: clips currently parked on the new-track sentinel. */
export function buildNewTrackDropProp(
    dropToNewTrack: boolean,
    clips: ReadonlyArray<{ id: string; trackId: string; startSec: number; lengthSec: number }>,
    pxPerSec: number,
    contentWidth: number,
) {
    return dropToNewTrack
        ? {
              // 幽灵行里的 clip 取 Redux 里的乐观位置
              // （预览已把参与者写到哨兵轨上，含吸附结果）。
              items: clips
                  .filter((clip) => clip.trackId === NEW_TRACK_SENTINEL)
                  .map((clip) => ({
                      key: clip.id,
                      leftPx: Math.max(0, clip.startSec * pxPerSec),
                      widthPx: Math.max(1, clip.lengthSec * pxPerSec),
                  })),
              contentWidth,
          }
        : undefined;
}
