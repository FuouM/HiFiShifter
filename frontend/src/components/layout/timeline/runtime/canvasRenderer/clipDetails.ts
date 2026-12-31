/**
 * Per-clip body detail pass of the timeline canvas: fades, fade-corner handles, snap-offset
 * triangle and the "waiting for host audio" hatch. Header content is drawn elsewhere, by
 * `timelineClipHeaderRenderer`, because it follows the viewport on every scroll frame.
 */

import {
    fadeCornerHandleBoxPx,
    isFadeCornerBandReachable,
    SNAP_OFFSET_HANDLE_SIZE_PX,
} from "../../constants.js";
import { drawFadeCurveStroke } from "./fadeCurve.js";
import type { PreparedClip } from "./types.js";

/**
 * 「等待宿主音频」占位：body 画 8px 斜纹底。
 *
 * 【为什么必须有】注释在这里声称了它很多轮，实现却一直没画 —— 于是
 * "宿主还没把音频给我"与"这条片段本来就是空的"在画面上**完全一样**。
 * 斜纹是 DAW 里"这里应该有东西但没有"的通用符号，而且语言无关（时间轴上的
 * 标记一律如此，见 `muteBadgeLabel: "M" `）。
 *
 * 裁剪到 body 的圆角矩形：斜线不能溢到 header 或相邻 clip 上。
 */
function drawAudioPlaceholderHatch(
    ctx: CanvasRenderingContext2D,
    item: PreparedClip,
    darkMode: boolean,
): void {
    const { clip, style } = item;
    if (clip.audioPlaceholder !== true) return;
    const { left: clipLeft, width: clipWidth } = item;
    const bodyTop = item.bodyTop;
    const bodyHeight = item.bodyHeight;
    const radius = item.radius;
    if (!(bodyHeight > 0) || !(clipWidth > 0)) return;
    ctx.save();
    ctx.beginPath();
    ctx.roundRect(clipLeft, bodyTop, clipWidth, bodyHeight, [0, 0, 0, radius]);
    ctx.clip();
    ctx.globalAlpha = style.mutedAlpha;
    ctx.strokeStyle = darkMode ? "rgba(255, 255, 255, 0.10)" : "rgba(0, 0, 0, 0.08)";
    ctx.lineWidth = 1;
    const step = 8;
    for (let offset = -bodyHeight; offset < clipWidth; offset += step) {
        ctx.beginPath();
        ctx.moveTo(clipLeft + offset, bodyTop + bodyHeight);
        ctx.lineTo(clipLeft + offset + bodyHeight, bodyTop);
        ctx.stroke();
    }
    ctx.restore();
}

/** 绘制 body 级细节（斜纹占位、淡变、渐变角、吸附三角）。 */
export function drawClipBodyDetails(
    ctx: CanvasRenderingContext2D,
    item: PreparedClip,
    darkMode: boolean,
): void {
    const { clip, style } = item;
    const { left: clipLeft, top: clipTop, width: clipWidth, height: clipHeight } = item;
    const bodyTop = item.bodyTop;
    const bodyHeight = item.bodyHeight;
    const radius = item.radius;
    drawAudioPlaceholderHatch(ctx, item, darkMode);
    ctx.globalAlpha = style.mutedAlpha;

    // ── 淡入淡出 ────────────────────────────────────────────
    // 压暗区：原实现依赖外层圆角裁剪来收住下方两角，这里改用每角独立
    // 半径，等价且无需遮罩。
    if (clip.fadeInPx > 0) {
        const fadeW = Math.min(clipWidth, clip.fadeInPx);
        ctx.fillStyle = "rgba(0, 0, 0, 0.32)";
        ctx.beginPath();
        ctx.roundRect(clipLeft, bodyTop, fadeW, bodyHeight, [0, 0, 0, radius]);
        ctx.fill();
        ctx.strokeStyle = "rgba(255, 255, 255, 0.65)";
        ctx.lineWidth = 1.2;
        drawFadeCurveStroke(ctx, {
            leftPx: clipLeft,
            topPx: bodyTop,
            widthPx: fadeW,
            heightPx: bodyHeight,
            shape: clip.fadeInShape,
            dir: clip.fadeInDir,
            mode: "in",
            hostFades: clip.hostFades,
        });
    }
    if (clip.fadeOutPx > 0) {
        const fadeW = Math.min(clipWidth, clip.fadeOutPx);
        const fadeX = clipLeft + clipWidth - fadeW;
        ctx.fillStyle = "rgba(0, 0, 0, 0.32)";
        ctx.beginPath();
        ctx.roundRect(fadeX, bodyTop, fadeW, bodyHeight, [0, 0, radius, 0]);
        ctx.fill();
        ctx.strokeStyle = "rgba(255, 255, 255, 0.65)";
        ctx.lineWidth = 1.2;
        drawFadeCurveStroke(ctx, {
            leftPx: fadeX,
            topPx: bodyTop,
            widthPx: fadeW,
            heightPx: bodyHeight,
            shape: clip.fadeOutShape,
            dir: clip.fadeOutDir,
            mode: "out",
            hostFades: clip.hostFades,
        });
    }

    // ── 渐变角手柄角标 ──────────────────────────────────────
    // 只在该侧**还没有淡变**时画：已有淡变的那一侧由包络线本身充当提示，
    // 两侧都画会在 clip 上堆两套图形。
    //
    // 这是"看到的 = 可点的"的落点 —— 渐变角命中区是本仓唯一完全隐形的可点区，
    // 而它正是 Issue 141 里被误触的那一块。角标的外接矩形由
    // `fadeCornerHandleBoxPx` 给出，与 `hitTest` 的横帽带同源（契约测试逐行高
    // 比对包含关系），因此不存在"画在这里、能点的在那里"的漂移。
    //
    // `isFadeCornerBandReachable` 再挡掉"画了却点不到"的两种情形：吸附偏移
    // 手柄带盖住横帽（矮 clip），或淡出横帽被淡入横帽的判定范围吞掉（窄 clip）。
    if (clipWidth >= 12 && clipHeight >= 14) {
        for (const side of ["in", "out"] as const) {
            if (side === "in" ? clip.fadeInPx > 0 : clip.fadeOutPx > 0) continue;
            if (
                !isFadeCornerBandReachable({
                    side,
                    clipWidthPx: clipWidth,
                    clipHeightPx: clipHeight,
                    headerHeightPx: item.headerHeight,
                    bodyHeightPx: bodyHeight,
                })
            ) {
                continue;
            }
            const box = fadeCornerHandleBoxPx({
                side,
                clipWidthPx: clipWidth,
                bodyTopPx: item.headerHeight,
                bodyHeightPx: bodyHeight,
            });
            const handleLeft = clipLeft + box.left;
            const handleTop = clipTop + box.top;
            const handleRight = handleLeft + box.width;
            const handleBottom = handleTop + box.height;
            // 直角贴在该侧的 clip 边缘与 body 顶边上（淡入 ◤ / 淡出 ◥）。
            ctx.beginPath();
            ctx.moveTo(handleLeft, handleTop);
            ctx.lineTo(handleRight, handleTop);
            ctx.lineTo(side === "in" ? handleLeft : handleRight, handleBottom);
            ctx.closePath();
            ctx.fillStyle = style.fadeHandleFill;
            ctx.fill();
            ctx.strokeStyle = style.fadeHandleStroke;
            ctx.lineWidth = 1;
            ctx.stroke();
        }
    }

    // ── SnapOffset（吸附偏移）三角标记 ────────────────────────
    // 左下角等腰直角三角形（直角在左下，◣）。**左侧竖直边严格对齐
    // 偏移位置**（与波形内橙色竖虚线同 x）—— 不做宽度回退钳制；
    // 三角靠近/越过 Clip 末尾的部分按 Clip 矩形裁剪。
    if (clipWidth >= 12 && clipHeight >= 14) {
        const offsetPx = Math.max(0, Number(clip.snapOffsetPx) || 0);
        const triX = clipLeft + offsetPx;
        const triYBottom = clipTop + clipHeight;
        const size = SNAP_OFFSET_HANDLE_SIZE_PX;
        const triRight = triX + size;
        const clipRight = clipLeft + clipWidth;
        ctx.globalAlpha *= offsetPx > 1e-9 ? 0.95 : 0.55;
        // 三角整体落在 Clip 内（常态：吸附偏移靠近开头）时**不需要裁剪**。
        // 原实现无条件 `ctx.clip()` 一次，等于给每个可见 clip 都加一次
        // 遮罩——本画布最大的单项开销，在全览缩放下是 400 次/帧。
        // 只有三角真的越过 Clip 右缘时才退回裁剪路径（极罕见）。
        const needsClip = triRight > clipRight;
        if (needsClip) {
            ctx.save();
            ctx.beginPath();
            ctx.rect(clipLeft, clipTop, clipWidth, clipHeight);
            ctx.clip();
        }
        ctx.beginPath();
        ctx.moveTo(triX, triYBottom - size);
        ctx.lineTo(triX, triYBottom);
        ctx.lineTo(triRight, triYBottom);
        ctx.closePath();
        ctx.fillStyle = style.snapOffsetTriFill;
        ctx.fill();
        ctx.strokeStyle = style.snapOffsetTriStroke;
        ctx.lineWidth = 1;
        ctx.stroke();
        if (needsClip) ctx.restore();
    }

    ctx.globalAlpha = 1;
}
