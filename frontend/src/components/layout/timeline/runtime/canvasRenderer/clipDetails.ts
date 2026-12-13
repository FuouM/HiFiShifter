/**
 * Per-clip detail pass of the timeline canvas: header controls (knob, badges, labels,
 * name) and body details (fades, fade-corner handles, snap-offset triangle).
 */

import { ellipsizeClipNameToWidth } from "../timelineCanvasStyle.js";
import {
    fadeCornerHandleBoxPx,
    isFadeCornerBandReachable,
    SNAP_OFFSET_HANDLE_SIZE_PX,
} from "../../constants.js";
import {
    isClipHeaderControlVisible,
    resolveClipHeaderLayout,
} from "../../kernel/interaction/clipHeaderLayout.js";
import { drawFadeCurveStroke } from "./fadeCurve.js";
import type { PreparedClip } from "./types.js";

/** 绘制无法合批的逐 clip 细节（旋钮 / 徽标 / 文字 / 淡变 / 吸附三角）。 */
export function drawClipDetails(
    ctx: CanvasRenderingContext2D,
    item: PreparedClip,
    fontFamily: string,
): void {
    // 后序 Clip 在自己的前导重叠区**仍显示 header**；只有前序 Clip 的尾部
    // 需要收边。因此绘制端不再用前导遮挡区隐藏控件。

    /*
     * 「等待宿主音频」占位：body 画斜纹底。
     *
     * 【为什么用纹样而不是文字】时间轴上的标记一律是**语言无关**的符号（见
     * `muteBadgeLabel: "M"`），本地化文案在 DOM 侧（提示条 + 悬停浮标）。纹样让
     * "没有内容"与"有内容但静音 / 负增益"一眼可分，又不随语系变化。
     *
     * 裁剪到 body 的圆角矩形：斜线不能溢到 header 或相邻 clip 上。
     */
    drawClipHeader(ctx, item, fontFamily);
    drawClipBodyDetails(ctx, item);
}

/** 重叠区最后一遍只重绘 header，避免把 body 的淡变/吸附标记搬到 header 上层。 */
export function drawClipHeader(
    ctx: CanvasRenderingContext2D,
    item: PreparedClip,
    fontFamily: string,
): void {
    const { clip, style } = item;
    const { left: clipLeft, top: clipTop, width: clipWidth } = item;
    const headerLayout = resolveClipHeaderLayout({
        clipWidthPx: clipWidth,
        trailingOverlapPx: item.trailingHeaderOverlapPx,
        leadingControlsWidth: style.leadingControlsWidth,
        showGainLabel: style.showGainLabel,
        showPlaybackRate: style.showPlaybackRate,
        gainLabelWidth: style.gainLabelWidth,
        rateLabelWidth: style.rateLabelWidth,
    });
    ctx.globalAlpha = style.mutedAlpha;

    if (
        style.showGainKnob &&
        isClipHeaderControlVisible(
            {
                leftPx: style.gainKnobCenterOffsetX - style.gainKnobRadius,
                widthPx: style.gainKnobRadius * 2,
            },
            headerLayout,
        )
    ) {
        const knobCenterX = clipLeft + style.gainKnobCenterOffsetX;
        const knobCenterY = clipTop + style.gainKnobCenterOffsetY;
        ctx.fillStyle = style.gainKnobFill;
        ctx.strokeStyle = style.gainKnobStroke;
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.arc(knobCenterX, knobCenterY, style.gainKnobRadius, 0, Math.PI * 2);
        ctx.fill();
        ctx.stroke();
        ctx.beginPath();
        ctx.fillStyle = style.gainKnobCoreFill;
        ctx.arc(knobCenterX, knobCenterY, 1.7, 0, Math.PI * 2);
        ctx.fill();
        const angle = ((style.gainKnobAngleDeg - 90) * Math.PI) / 180;
        const outerX = knobCenterX + Math.cos(angle) * (style.gainKnobRadius - 1.1);
        const outerY = knobCenterY + Math.sin(angle) * (style.gainKnobRadius - 1.1);
        const innerX = knobCenterX + Math.cos(angle) * 1.6;
        const innerY = knobCenterY + Math.sin(angle) * 1.6;
        ctx.beginPath();
        ctx.strokeStyle = style.gainKnobIndicator;
        ctx.lineWidth = 1.2;
        ctx.moveTo(innerX, innerY);
        ctx.lineTo(outerX, outerY);
        ctx.stroke();
    }

    if (
        style.showChainBadge &&
        isClipHeaderControlVisible(
            { leftPx: style.chainBadgeOffsetX, widthPx: style.chainBadgeWidth },
            headerLayout,
        )
    ) {
        const badgeX = clipLeft + style.chainBadgeOffsetX;
        const badgeY = clipTop + style.chainBadgeOffsetY;
        const badgeW = style.chainBadgeWidth;
        const badgeH = style.chainBadgeHeight;
        const badgeR = style.chainBadgeRadius;
        const badgeCx = badgeX + badgeW / 2;
        const badgeCy = badgeY + badgeH / 2;
        ctx.beginPath();
        ctx.roundRect(badgeX, badgeY, badgeW, badgeH, badgeR);
        ctx.fillStyle = style.chainBadgeFill;
        ctx.fill();
        ctx.strokeStyle = style.chainBadgeStroke;
        ctx.lineWidth = 1;
        ctx.stroke();
        ctx.strokeStyle = style.chainBadgeTextFill;
        ctx.lineWidth = 1.5;
        ctx.lineCap = "round";
        const leftCx = badgeCx - 3;
        const rightCx = badgeCx + 3;
        const linkR = 2.5;
        ctx.beginPath();
        ctx.ellipse(leftCx, badgeCy - 0.5, linkR, linkR * 0.7, 0, 0, Math.PI * 2);
        ctx.stroke();
        ctx.beginPath();
        ctx.ellipse(rightCx, badgeCy + 0.5, linkR, linkR * 0.7, 0, 0, Math.PI * 2);
        ctx.stroke();
        ctx.beginPath();
        ctx.moveTo(leftCx + linkR * 0.5, badgeCy - 1);
        ctx.lineTo(rightCx - linkR * 0.5, badgeCy);
        ctx.stroke();
        ctx.lineCap = "butt";
        if (item.isGroupDisabled) {
            ctx.beginPath();
            ctx.strokeStyle = style.chainBadgeStroke;
            ctx.lineWidth = 1.5;
            ctx.moveTo(badgeX + 3, badgeY + 2);
            ctx.lineTo(badgeX + badgeW - 3, badgeY + badgeH - 2);
            ctx.stroke();
        }
    }

    for (const [visible, leftPx, widthPx, yPx, label, fillStyle, strokeStyle, textFill] of [
        [
            style.showMuteBadge,
            style.muteBadgeOffsetX,
            style.muteBadgeWidth,
            style.muteBadgeOffsetY,
            style.muteBadgeLabel,
            style.muteBadgeFill,
            style.muteBadgeStroke,
            style.muteBadgeTextFill,
        ],
        [
            style.showFormantBadge,
            style.formantBadgeOffsetX,
            style.formantBadgeWidth,
            style.formantBadgeOffsetY,
            style.formantBadgeLabel,
            style.formantBadgeFill,
            style.formantBadgeStroke,
            style.formantBadgeTextFill,
        ],
    ] as const) {
        if (!visible || !isClipHeaderControlVisible({ leftPx, widthPx }, headerLayout)) {
            continue;
        }
        const heightPx =
            leftPx === style.muteBadgeOffsetX ? style.muteBadgeHeight : style.formantBadgeHeight;
        const radius =
            leftPx === style.muteBadgeOffsetX ? style.muteBadgeRadius : style.formantBadgeRadius;
        const badgeX = clipLeft + leftPx;
        const badgeY = clipTop + yPx;
        ctx.beginPath();
        ctx.roundRect(badgeX, badgeY, widthPx, heightPx, radius);
        ctx.fillStyle = fillStyle;
        ctx.fill();
        ctx.strokeStyle = strokeStyle;
        ctx.lineWidth = 1;
        ctx.stroke();
        ctx.fillStyle = textFill;
        ctx.font = `bold 9px ${fontFamily}`;
        ctx.textBaseline = "middle";
        ctx.textAlign = "center";
        ctx.fillText(label, badgeX + widthPx / 2, badgeY + heightPx / 2 + 0.5);
        ctx.textAlign = "start";
    }

    if (style.showGainLabel && headerLayout.gainLabelVisible) {
        ctx.fillStyle = style.textFill;
        ctx.font = `10px ${fontFamily}`;
        ctx.textBaseline = "middle";
        if (style.showPlaybackRate && headerLayout.rateLabelVisible) {
            ctx.fillText(
                style.playbackRateLabel,
                clipLeft + headerLayout.rateLabelLeftPx,
                clipTop + 9,
            );
        }
        ctx.fillText(style.gainLabel, clipLeft + headerLayout.gainLabelLeftPx, clipTop + 9);
    }

    if (!clip.isRenaming && style.showName && headerLayout.nameVisible) {
        const textStartX = clipLeft + headerLayout.nameLeftPx;
        const availableWidth = headerLayout.nameWidthPx;
        const name = ellipsizeClipNameToWidth(clip.name, availableWidth, fontFamily);
        if (name.length > 0) {
            ctx.save();
            ctx.beginPath();
            ctx.rect(textStartX, clipTop, availableWidth, item.headerHeight);
            ctx.clip();
            ctx.fillStyle = style.textFill;
            ctx.font = `12px ${fontFamily}`;
            ctx.textBaseline = "middle";
            ctx.fillText(name, textStartX, clipTop + 9);
            ctx.restore();
        }
    }
    ctx.globalAlpha = 1;
}

/** 绘制 body 级细节（淡变、渐变角、吸附三角）。 */
export function drawClipBodyDetails(ctx: CanvasRenderingContext2D, item: PreparedClip): void {
    const { clip, style } = item;
    const { left: clipLeft, top: clipTop, width: clipWidth, height: clipHeight } = item;
    const bodyTop = item.bodyTop;
    const bodyHeight = item.bodyHeight;
    const radius = item.radius;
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
