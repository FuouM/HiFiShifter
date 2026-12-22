/**
 * Per-clip detail pass of the timeline canvas: header controls (knob, badges, labels,
 * name) and body details (fades, fade-corner handles, snap-offset triangle).
 */

import {
    CLIP_HEADER_LABEL_FONT_STYLE,
    ellipsizeClipNameToWidth,
    measureTextWidth,
} from "../timelineCanvasStyle.js";
import { midiChipBars, midiChipGeometry } from "../../kernel/interaction/clipMidiChip.js";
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
    darkMode: boolean,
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
    drawClipBodyDetails(ctx, item, darkMode);
}

/** 重叠区最后一遍只重绘 header，避免把 body 的淡变/吸附标记搬到 header 上层。 */
export function drawClipHeader(
    ctx: CanvasRenderingContext2D,
    item: PreparedClip,
    fontFamily: string,
): void {
    const { clip, style } = item;
    const { left: clipLeft, top: clipTop, width: clipWidth } = item;
    /*
     * 事实读数（F-5）的宽度**在这里量**：字符串由模型侧按宽度决定好（§8.3 的
     * 120 / 200 两档），绘制端只负责量它、排版、落笔。把它放进样式解析器意味着
     * 样式层要知道「片段里有哪些音符」，那是另一件事的输入。
     */
    const factsLabel = clip.midiFactsLabel ?? null;
    const factsWidth =
        factsLabel === null
            ? 0
            : measureTextWidth(factsLabel, CLIP_HEADER_LABEL_FONT_STYLE, fontFamily);
    const headerLayout = resolveClipHeaderLayout({
        clipWidthPx: clipWidth,
        trailingOverlapPx: item.trailingHeaderOverlapPx,
        leadingControlsWidth: style.leadingControlsWidth,
        showGainLabel: style.showGainLabel,
        showPlaybackRate: style.showPlaybackRate,
        gainLabelWidth: style.gainLabelWidth,
        rateLabelWidth: style.rateLabelWidth,
        showMidiFacts: factsLabel !== null,
        midiFactsWidth: factsWidth,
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

    /*
     * 三类徽标走同一个循环：静音 / 共振峰 / **身份**（`SRC` 或 `MIDI`）。
     *
     * 【为什么身份也在这一行】徽标是**状态**，不是按钮：它们都不接指针事件，
     * 只在 header 里回答"这条片段现在是什么"。把身份塞进控件条会让它看起来
     * 可点，塞进名字里会被截断。
     */
    for (const badge of [
        {
            visible: style.showMuteBadge,
            leftPx: style.muteBadgeOffsetX,
            widthPx: style.muteBadgeWidth,
            yPx: style.muteBadgeOffsetY,
            heightPx: style.muteBadgeHeight,
            radius: style.muteBadgeRadius,
            label: style.muteBadgeLabel,
            fillStyle: style.muteBadgeFill,
            strokeStyle: style.muteBadgeStroke,
            textFill: style.muteBadgeTextFill,
        },
        {
            visible: style.showFormantBadge,
            leftPx: style.formantBadgeOffsetX,
            widthPx: style.formantBadgeWidth,
            yPx: style.formantBadgeOffsetY,
            heightPx: style.formantBadgeHeight,
            radius: style.formantBadgeRadius,
            label: style.formantBadgeLabel,
            fillStyle: style.formantBadgeFill,
            strokeStyle: style.formantBadgeStroke,
            textFill: style.formantBadgeTextFill,
        },
    ]) {
        if (
            !badge.visible ||
            !isClipHeaderControlVisible(
                { leftPx: badge.leftPx, widthPx: badge.widthPx },
                headerLayout,
            )
        ) {
            continue;
        }
        const badgeX = clipLeft + badge.leftPx;
        const badgeY = clipTop + badge.yPx;
        ctx.beginPath();
        ctx.roundRect(badgeX, badgeY, badge.widthPx, badge.heightPx, badge.radius);
        ctx.fillStyle = badge.fillStyle;
        ctx.fill();
        ctx.strokeStyle = badge.strokeStyle;
        ctx.lineWidth = 1;
        ctx.stroke();
        ctx.fillStyle = badge.textFill;
        ctx.font = `bold 9px ${fontFamily}`;
        ctx.textBaseline = "middle";
        ctx.textAlign = "center";
        ctx.fillText(badge.label, badgeX + badge.widthPx / 2, badgeY + badge.heightPx / 2 + 0.5);
        ctx.textAlign = "start";
    }

    /*
     * MIDI 身份 chip（报告 4）：三段琴键 + 来源下划线 + 监听圆点。
     *
     * 【为什么不再是文字】它现在是**控件**：左键打开 MIDI 编辑器、右键出片段
     * 菜单。绘制与命中读同一份矩形（midiChipGeometry），因此「看到的」与
     * 「可点的」不会分叉。
     */
    if (style.showIdentityBadge) {
        const chip = midiChipGeometry(style);
        if (
            chip.visible &&
            isClipHeaderControlVisible({ leftPx: chip.x, widthPx: chip.width }, headerLayout)
        ) {
            const chipX = clipLeft + chip.x;
            const chipY = clipTop + chip.y;
            ctx.beginPath();
            ctx.roundRect(chipX, chipY, chip.width, chip.height, style.identityBadgeRadius);
            ctx.fillStyle = style.identityBadgeFill;
            ctx.fill();
            ctx.strokeStyle = style.identityBadgeStroke;
            ctx.lineWidth = 1;
            ctx.stroke();
            ctx.fillStyle = style.identityBadgeGlyph;
            for (const bar of midiChipBars(chip, style.identityBadgeKind)) {
                ctx.fillRect(clipLeft + bar.x, clipTop + bar.y, bar.width, bar.height);
            }
            // 来源：底部 2px 的 accent 下划线（与「普通 MIDI」在不看颜色时也能分开）。
            if (style.identityBadgeKind === "midiPitchSource") {
                ctx.fillRect(chipX + 2, chipY + chip.height - 3, chip.width - 4, 2);
            }
            // 监听开：右上角 3px 圆点。
            if (style.identityBadgeMonitor) {
                ctx.beginPath();
                ctx.arc(chipX + chip.width - 3.5, chipY + 3.5, 1.5, 0, Math.PI * 2);
                ctx.fill();
            }
        }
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

    /*
     * MIDI 事实读数：`C3–C5 · 128`。
     *
     * 【为什么用 0.75 的透明度而不是另取一个颜色】Canvas2D 读不到 `--qt-text-muted`
     * （那是一个 CSS 变量），而头部文字色已经是按主题算好的对比色；压到 75% 就是
     * 「同一行里更次要的那一段」，与 `x1 0 dB` 并排但不同档 —— 不需要第二份色值。
     */
    if (factsLabel !== null && headerLayout.midiFactsVisible) {
        ctx.save();
        ctx.beginPath();
        ctx.rect(clipLeft, clipTop, clipWidth, item.headerHeight);
        ctx.clip();
        ctx.fillStyle = style.textFill;
        ctx.globalAlpha = style.mutedAlpha * 0.75;
        ctx.font = CLIP_HEADER_LABEL_FONT_STYLE + " " + fontFamily;
        ctx.textBaseline = "middle";
        ctx.fillText(factsLabel, clipLeft + headerLayout.midiFactsLeftPx, clipTop + 9);
        ctx.restore();
        ctx.globalAlpha = style.mutedAlpha;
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
