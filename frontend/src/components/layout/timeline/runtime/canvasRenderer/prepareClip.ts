/**
 * Pure per-clip preparation for the timeline canvas: geometry, visual style and the
 * batched fill/stroke rectangles. Issues no draw calls.
 */

import { buildTimelineClipVisualStyle, CLIP_CORNER_RADIUS_PX } from "../timelineCanvasStyle.js";
import type { GlClipBodySink } from "../timelineClipGlRenderer.js";
import type { FillOp, PreparedClip, StrokeOp, TimelineCanvasClip } from "./types.js";

/** Lookup: does a clip's right edge touch the left edge of another clip on the same track? */
export type AdjacentRightLookup = (trackId: string, rightEdgePx: number) => boolean;

/**
 * 同轨 clip 的左缘集合：用于判定"本 clip 右缘是否紧贴另一个 clip"
 * （相邻 clip 间画泳道底色分隔缝，见下方绘制）—— 避免把两个相连的
 * clip 误认成连续的一块。leftPx 来自同一投影函数，紧贴时可能引入
 * 亚像素误差，因此按 0.5px 容差匹配。
 */
export function buildAdjacentRightLookup(
    clips: readonly Pick<TimelineCanvasClip, "trackId" | "leftPx">[],
): AdjacentRightLookup {
    const sameTrackClipLefts = new Map<string, number[]>();
    for (const c of clips) {
        let list = sameTrackClipLefts.get(c.trackId);
        if (!list) sameTrackClipLefts.set(c.trackId, (list = []));
        list.push(c.leftPx);
    }
    for (const list of sameTrackClipLefts.values()) list.sort((a, b) => a - b);
    return (trackId: string, rightEdgePx: number): boolean => {
        const list = sameTrackClipLefts.get(trackId);
        if (!list) return false;
        // 二分查找首个 >= rightEdgePx - 0.5 的左缘。
        let lo = 0;
        let hi = list.length;
        while (lo < hi) {
            const mid = (lo + hi) >> 1;
            if (list[mid] < rightEdgePx - 0.5) lo = mid + 1;
            else hi = mid;
        }
        return lo < list.length && Math.abs(list[lo] - rightEdgePx) <= 0.5;
    };
}

/** Frame-level inputs of `prepareClip`. */
export interface PrepareClipArgs {
    fontFamily: string;
    darkMode: boolean;
    activeGroupIds?: Set<string>;
    disabledGroupIds?: string[];
    glBodies?: GlClipBodySink | null;
    groupOutlineOverGl?: boolean;
    /** Seam color between touching clips (lane background). */
    seamColor: string;
    hasAdjacentRight: AdjacentRightLookup;
}

/**
 * 计算一个 clip 的几何、样式与合批矩形。
 *
 * 只做计算，不产生任何绘制调用。
 */
export function prepareClip(clip: TimelineCanvasClip, args: PrepareClipArgs): PreparedClip {
    const { fontFamily, darkMode, seamColor, hasAdjacentRight } = args;
    const clipLeft = clip.leftPx;
    const clipTop = clip.topPx;
    const clipWidth = Math.max(1, clip.widthPx);
    const clipHeight = Math.max(1, clip.heightPx);
    const headerHeight = Math.max(1, Math.min(clip.heightPx, clip.headerHeightPx));
    const bodyTop = clipTop + headerHeight;
    const bodyHeight = Math.max(1, clipHeight - headerHeight);
    const isGroupActive = clip.groupId != null && args.activeGroupIds?.has(clip.groupId) === true;
    const isGroupDisabled =
        clip.groupId != null && (args.disabledGroupIds?.includes(clip.groupId) ?? false);
    const style = buildTimelineClipVisualStyle({
        widthPx: clipWidth,
        trackColor: clip.trackColor,
        selected: clip.selected,
        muted: clip.muted,
        gain: clip.gain,
        playbackRate: clip.playbackRate,
        name: clip.name,
        fontFamily,
        contentKind: clip.contentKind,
        identityKind: clip.previewIdentityKind ?? null,
        midiPreviewEnabled: clip.midiPreviewEnabled === true,
        groupId: clip.groupId,
        isGroupActive,
        isGroupDisabled,
        darkMode,
    });
    // 圆角半径按 Clip 实际尺寸收敛：极短 / 极矮的 Clip 不能把圆角画爆。
    const radius = Math.max(0, Math.min(CLIP_CORNER_RADIUS_PX, clipWidth / 2, clipHeight / 2));
    // 前导重叠区（被同轨前一个 clip 压住的部分）宽度。
    const leadingOverlapPx = Math.max(0, Math.min(clipWidth - 1, clip.leadingOverlapPx ?? 0));
    const coveredUntilPx = Math.max(
        0,
        Math.min(clipWidth - 1, clip.coveredUntilPx ?? clip.leadingOverlapPx ?? 0),
    );
    const trailingHeaderOverlapPx = Math.max(
        0,
        Math.min(clipWidth - 1, clip.trailingHeaderOverlapPx ?? 0),
    );
    const baseAlpha = style.mutedAlpha;

    const fills: FillOp[] = [];
    const visibleHeaderWidth = Math.max(0, clipWidth - trailingHeaderOverlapPx);
    const overlapForBodyPx = Math.max(leadingOverlapPx, coveredUntilPx);
    if (overlapForBodyPx > 0.5) {
        // header 在重叠区完整显示：后一个 Clip 的 header 不能被自己的
        // 前导重叠字段压暗。body 仍保留半透，让下层波形/色块透出。
        fills.push({
            style: style.headerFill,
            alpha: baseAlpha,
            x: clipLeft,
            y: clipTop,
            w: visibleHeaderWidth,
            h: headerHeight,
            radii: [radius, radius, 0, 0],
        });
        fills.push({
            style: style.bodyFill,
            alpha: baseAlpha * 0.55,
            x: clipLeft,
            y: bodyTop,
            w: overlapForBodyPx,
            h: bodyHeight,
            radii: [0, 0, 0, radius],
        });
        fills.push({
            style: style.bodyFill,
            alpha: baseAlpha,
            x: clipLeft + overlapForBodyPx,
            y: bodyTop,
            w: clipWidth - overlapForBodyPx,
            h: bodyHeight,
            radii: [0, 0, radius, 0],
        });
    } else {
        // header 只有上方两角是圆的；body 只有下方两角是圆的。
        fills.push({
            style: style.headerFill,
            alpha: baseAlpha,
            x: clipLeft,
            y: clipTop,
            w: visibleHeaderWidth,
            h: headerHeight,
            radii: [radius, radius, 0, 0],
        });
        fills.push({
            style: style.bodyFill,
            alpha: baseAlpha,
            x: clipLeft,
            y: bodyTop,
            w: clipWidth,
            h: bodyHeight,
            radii: [0, 0, radius, radius],
        });
    }

    // header/body 分隔线：一条细深线，把控件条与音频体的分界画实。
    // 它落在 headerHeight 上，远在圆角弧线之下，因此整宽可见、无需收角。
    //
    // 色调分工（Issue 141）：控件条整体亮度**背离文字色**一档 —— 深色主题里比
    // body 暗、浅色主题里比 body 亮。深线因此总能在**较亮的那一侧**留下可见的
    // 边界：深色主题靠 body 侧可见，浅色主题靠 header 侧可见。深色主题需要更大
    // 的 alpha，因为那里的 header 本身已经很暗。
    fills.push({
        style: darkMode ? "rgba(0, 0, 0, 0.38)" : "rgba(0, 0, 0, 0.22)",
        alpha: baseAlpha,
        x: clipLeft,
        y: clipTop + headerHeight,
        w: clipWidth,
        h: 1,
        radii: [0, 0, 0, 0],
    });

    // 相邻 clip 分隔缝：右缘紧贴下一个同轨 clip 时，在两块之间画一条
    // 泳道底色竖线。原实现画在 [right-0.5, right+0.5]，但右半边会被
    // 下一个 clip 覆盖，实际可见的只有左半边——这里直接只画可见的那
    // 0.5px，使其落在自身矩形内，从而**不参与跨 clip 的遮挡关系**，
    // 合批时才安全。
    const hasSeam = hasAdjacentRight(clip.trackId, clipLeft + clipWidth);
    if (hasSeam) {
        fills.push({
            style: seamColor,
            alpha: baseAlpha,
            x: clipLeft + clipWidth - 0.5,
            y: clipTop,
            w: 0.5,
            h: clipHeight,
            radii: [0, 0, 0, 0],
        });
    }

    const strokes: StrokeOp[] = [];
    // 编组激活 = 深金描边 + 外圈（编组语义，非选中语义）。
    if (isGroupActive) {
        strokes.push({
            style: "rgba(146, 104, 10, 0.8)",
            lineWidth: 1,
            x: clipLeft + 0.5,
            y: clipTop + 0.5,
            w: Math.max(0, clipWidth - 1),
            h: Math.max(0, clipHeight - 1),
            radii: [radius, radius, radius, radius],
        });
        strokes.push({
            style: "rgba(146, 104, 10, 0.8)",
            lineWidth: 1,
            x: clipLeft - 1.5,
            y: clipTop - 1.5,
            w: Math.max(0, clipWidth + 3),
            h: Math.max(0, clipHeight + 3),
            radii: [0, 0, 0, 0],
        });
    }
    // 描边：选中 = 白色 2px；未选中 = 淡收边 1px。
    strokes.push({
        style: style.borderStroke,
        lineWidth: style.borderLineWidth,
        x: clipLeft + 0.5,
        y: clipTop + 0.5,
        w: Math.max(0, clipWidth - 1),
        h: Math.max(0, clipHeight - 1),
        radii: [radius, radius, radius, radius],
    });
    // 悬停提示环：1px 深色、画在矩形**外侧**（旧实现的
    // `boxShadow: 0 0 0 1px rgba(0, 0, 0, 0.35)` 是向外扩散 1px）。
    // `hovered` 已排除编组内的 clip（见模型侧说明）。
    if (clip.hovered === true) {
        strokes.push({
            style: "rgba(0, 0, 0, 0.35)",
            lineWidth: 1,
            x: clipLeft - 0.5,
            y: clipTop - 0.5,
            w: clipWidth,
            h: clipHeight,
            radii: [radius, radius, radius, radius],
        });
    }

    return {
        clip,
        style,
        left: clipLeft,
        top: clipTop,
        width: clipWidth,
        height: clipHeight,
        headerHeight,
        bodyTop,
        bodyHeight,
        radius,
        leadingOverlapPx,
        coveredUntilPx,
        trailingHeaderOverlapPx,
        isGroupActive,
        isGroupDisabled,
        hasSeam,
        // 编组激活的 clip 默认退回 Canvas2D（外圈描边超出 GL 的单矩形模型）；
        // 细节层在波形之上时改用「只补描边」模式，块面仍由 GL 承担（见
        // `groupOutlineOverGl` 的说明）。
        useGl: args.glBodies != null && (!isGroupActive || args.groupOutlineOverGl === true),
        fills,
        strokes,
        // 屏障：前导重叠会盖住前一个 clip；编组外圈描边会伸出自身矩形
        // 2px 盖住邻居。二者都必须先提交此前已排入的批次。
        barrier: clip.hasOverlap === true || overlapForBodyPx > 0.5 || isGroupActive,
    };
}
