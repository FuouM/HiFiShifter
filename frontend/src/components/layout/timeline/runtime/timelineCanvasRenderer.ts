/**
 * Clip detail layer (Canvas2D) renderer, drawing in content coordinates.
 * Rule: content that goes above the block faces uses the "last pass" pattern; no time↔pixel conversion here.
 * Design notes: docs/frontend/components/layout/timeline/runtime/timelineCanvasRenderer.md
 */
import {
    resolveFontFamily,
    resolveThemeColor,
    timelineLaneBackgroundCss,
} from "./timelineCanvasStyle.js";
import {
    midiChannelMutedFill,
    midiChannelPaint,
} from "../../../../features/midiEditor/channelIdentity.js";
import { MIDI_PREVIEW_ALPHA } from "../../../../features/midiEditor/midiPreviewAlpha.js";
import { deviceSpan } from "../../../../utils/devicePixelRect.js";
import {
    buildClipBodyInstance,
    buildGuideInstance,
    CLIP_INSTANCE_FLOATS,
} from "./timelineClipGlRenderer.js";
import { drawLoopMarkers } from "../../../../utils/loopRender.js";
import { drawClipDetails, drawClipHeader } from "./canvasRenderer/clipDetails.js";
import {
    buildAdjacentRightLookup,
    prepareClip,
    type PrepareClipArgs,
} from "./canvasRenderer/prepareClip.js";
import type { DrawTimelineCanvasArgs, PreparedClip } from "./canvasRenderer/types.js";

export {
    sampleFadeCurveSegments,
    type FadeCurveSampleSegment,
} from "./canvasRenderer/fadeCurve.js";
export type { DrawTimelineCanvasArgs, TimelineCanvasClip } from "./canvasRenderer/types.js";

/**
 * GL 实例数据的模块级复用缓冲。
 *
 * 【为什么放在函数外】`drawTimelineCanvas` 每帧（拖拽时更频繁）被调用一次；
 * 缓冲若声明在函数体内，每次调用都会 `new Float32Array(0)` 起步、按需再分配
 * 一次 `needed * 2`，注释里的"跨帧复用/稳态零分配"根本不成立——稳态下每帧
 * 都产生一个待回收的大数组。渲染是同步的、`glBodies.render` 在 `flushBatch`
 * 内完成上传，之后缓冲即可被下一帧覆盖，因此模块级单例是安全的。
 */
let glInstanceBuffer = new Float32Array(0);

export function drawTimelineCanvas(
    ctx: CanvasRenderingContext2D,
    args: DrawTimelineCanvasArgs,
): void {
    const fontFamily = args.fontFamily || resolveFontFamily();
    // Clip 前景方向随主题（深色主题 = 暗色块 + 浅色前景）。
    // 优先用 React 侧显式传入的 darkMode（保证切主题当帧即重绘），
    // 未传时回退读 DOM（兼容旧调用方）。
    const darkMode =
        args.darkMode ??
        (typeof document !== "undefined" && document.documentElement.dataset.theme === "dark");
    // 行分界线颜色：Canvas2D 路径与 GL 路径共用（GL 路径在 flushBatch 里
    // 把它写进实例的 border 色槽）。
    const guideBorderColor = resolveThemeColor("--qt-border", "rgba(148, 163, 184, 0.22)");

    // 全物理清屏：与 rasterize 同契约（round(css*dpr)），CSS 尺寸清屏在
    // 向上取整时会在画布底部遗留 0~0.5 物理行的永久残影。
    const clearDpr = window.devicePixelRatio || 1;
    ctx.save();
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, Math.round(args.width * clearDpr), Math.round(args.height * clearDpr));
    ctx.restore();

    // 轨道横向分界线由 sticky 画布统一绘制：工程末尾之后的空白区也要有
    // 同样的分界线，且滚动/缩放时与 Clip 体同帧同步。
    // 行分界线（内容坐标 y + 线高）。Canvas2D 路径直接画；GL 路径把它作为
    // 「平面矩形」实例交给 glBodies，与 clip 同一次 draw call 绘制。
    const guideLines: Array<{ y: number; h: number }> = [];
    if (args.rowGuides && args.rowGuides.rowCount > 0) {
        const { startTrackIndex, rowCount, rowHeight, contentBottomPx } = args.rowGuides;
        const viewportLeft = Number.isFinite(args.viewportLeft) ? (args.viewportLeft as number) : 0;
        const viewportTopPx = Number.isFinite(args.viewportTopPx)
            ? (args.viewportTopPx as number)
            : 0;
        const bottomPx = Number.isFinite(contentBottomPx)
            ? (contentBottomPx as number)
            : Number.POSITIVE_INFINITY;
        // 主题色走进程级缓存（见 timelineCanvasStyle.resolveThemeColor）：
        // 这里每帧都会执行，裸调 getComputedStyle 会触发强制样式重算。
        const borderColor = guideBorderColor;
        const dpr = window.devicePixelRatio || 1;
        // GL 模式：行分界线作为「平面矩形」实例交给 glBodies，与 clip 同一次
        // draw call 绘制，且排在 clip 实例**之前**——保持「线在下、clip 在上」
        // 的原层叠顺序（Canvas2D 路径里分界线先画、clip 后画会盖住它）。
        // 这样也修掉了 2D canvas 位于 GL canvas 之上导致的 0.5px 压线差异。
        if (args.glBodies) {
            for (let index = 1; index <= rowCount; index += 1) {
                const rawY = (startTrackIndex + index) * rowHeight;
                if (rawY < viewportTopPx - 1 || rawY > viewportTopPx + args.height + 2) continue;
                if (rawY > bottomPx + 1e-6) continue;
                guideLines.push({
                    y: (Math.round(rawY * dpr) - 0.5) / dpr,
                    h: 1 / dpr,
                });
            }
        } else {
            ctx.save();
            ctx.strokeStyle = borderColor;
            // 行分界线对齐设备像素：分数 DPR 下 1px CSS 线会被抗锯齿拆成
            // 1~2 物理像素的渐变线，粗细随落点相位漂移。
            ctx.lineWidth = 1 / dpr;
            for (let index = 1; index <= rowCount; index += 1) {
                const rawY = (startTrackIndex + index) * rowHeight;
                if (rawY < viewportTopPx - 1 || rawY > viewportTopPx + args.height + 2) continue;
                if (rawY > bottomPx + 1e-6) continue;
                const y = (Math.round(rawY * dpr) - 0.5) / dpr;
                ctx.beginPath();
                ctx.moveTo(viewportLeft, y);
                ctx.lineTo(viewportLeft + args.width, y);
                ctx.stroke();
            }
            ctx.restore();
        }
    }

    // Same-track adjacency for seams between touching clips (see buildAdjacentRightLookup).
    const hasAdjacentRight = buildAdjacentRightLookup(args.clips);

    // ══════════════════════════════════════════════════════════════════
    // Clip 绘制：准备 → 合批提交
    //
    // 【为什么改】原实现对每个 clip 做一次 `ctx.clip()`（圆角矩形遮罩）。
    // 遮罩是 Canvas2D 里最贵的操作之一——它要为后续所有绘制建立裁剪层，
    // 400 个 clip 即 400 次，粗估 4~8 ms/帧，是本画布最大的单项开销。
    //
    // 【为什么可以去掉 clip()】圆角矩形只在**四角**有弧线。header 的下边
    // 与 body 的上边都落在弧线之外（headerHeight 远大于半径），body 的下边
    // 才受下方两角影响。因此改用「每角独立半径」的 roundRect 分别填充
    // header / body，结果与「整体裁剪 + 平涂矩形」逐像素等价。
    //
    // 【为什么能合批】同一批里的 clip 彼此不遮挡：填充与描边都严格落在各自
    // 矩形内（相邻分隔缝已收窄到不越界，见下），因此组内绘制顺序无关。
    // 会遮挡前面 clip 的 clip（前导重叠、编组外圈描边）作为**屏障**先提交
    // 当前批次，z 序由此严格保持。
    // ══════════════════════════════════════════════════════════════════

    /** 相邻 clip 分隔缝颜色（泳道底色）。取自样式模块，与视觉门禁的合成底色同源。 */
    const seamColor = timelineLaneBackgroundCss(darkMode);

    const prepareArgs: PrepareClipArgs = {
        fontFamily,
        darkMode,
        activeGroupIds: args.activeGroupIds,
        disabledGroupIds: args.disabledGroupIds,
        glBodies: args.glBodies,
        groupOutlineOverGl: args.groupOutlineOverGl,
        seamColor,
        hasAdjacentRight,
    };

    // ── 合批提交 ────────────────────────────────────────────────
    // 同一批内的 clip 互不遮挡 ⇒ 按「样式」分组累积进 Path2D，最后每种样式
    // 只发一次 fill / stroke。样式种类由轨道色数与选中态决定，通常是个位数，
    // 因此绘制调用数从「clip 数 × 每 clip 操作数」塌缩到「样式数 × 2」。
    interface FillGroup {
        style: string;
        alpha: number;
        path: Path2D;
    }
    interface StrokeGroup {
        style: string;
        lineWidth: number;
        path: Path2D;
    }

    const pending: PreparedClip[] = [];

    // GL 实例缓冲见模块级 `glInstanceBuffer`：容量按需倍增、跨帧复用（稳态零分配）。
    function flushBatch(): void {
        if (pending.length === 0) return;

        // ── GL 路径：块面走实例化渲染 ────────────────────────────
        // 走 GL 的 clip 不再进入下方的 Path2D 合批（两种途径画同一块面
        // 会叠色）。退回 Canvas2D 的只有编组激活的 clip（数量很少）。
        // 细节层（旋钮 / 徽标 / 文字…）无论哪条路径都照旧逐 clip 画在本
        // canvas 上——它位于 GL canvas **之上**，所以块面先画、细节后画
        // 的顺序天然成立。
        const glBodies = args.glBodies ?? null;
        let canvasItems = pending;
        if (glBodies !== null) {
            let glClipCount = 0;
            for (const item of pending) {
                if (item.useGl) glClipCount += 1;
            }
            const guideCount = guideLines.length;
            const totalCount = glClipCount + guideCount;
            if (totalCount > 0) {
                const needed = totalCount * CLIP_INSTANCE_FLOATS;
                if (glInstanceBuffer.length < needed) {
                    glInstanceBuffer = new Float32Array(needed * 2);
                }
                let index = 0;
                // 分界线排在 clip 实例**之前**：同一 draw call 内后画的盖住
                // 先画的，与 Canvas2D 路径「先画线、后画 clip」的层叠一致。
                for (const guide of guideLines) {
                    buildGuideInstance(
                        glInstanceBuffer,
                        index,
                        args.viewportLeft ?? 0,
                        guide.y,
                        args.width,
                        guide.h,
                        guideBorderColor,
                    );
                    index += 1;
                }
                for (const item of pending) {
                    if (!item.useGl) continue;
                    buildClipBodyInstance(
                        glInstanceBuffer,
                        index,
                        item.clip,
                        item.style,
                        item.hasSeam ? seamColor : null,
                    );
                    index += 1;
                }
                glBodies.render(
                    glInstanceBuffer,
                    totalCount,
                    args.width,
                    args.height,
                    window.devicePixelRatio || 1,
                    args.originXPx ?? 0,
                    args.originYPx ?? 0,
                );
            }
            canvasItems = pending.filter((item) => !item.useGl);
        }

        const fillGroups = new Map<string, FillGroup>();
        const strokeGroups = new Map<string, StrokeGroup>();

        for (const item of canvasItems) {
            for (const op of item.fills) {
                if (op.w <= 0 || op.h <= 0) continue;
                const key = `${op.style}|${op.alpha}`;
                let group = fillGroups.get(key);
                if (group === undefined) {
                    group = { style: op.style, alpha: op.alpha, path: new Path2D() };
                    fillGroups.set(key, group);
                }
                group.path.roundRect(op.x, op.y, op.w, op.h, op.radii);
            }
            for (const op of item.strokes) {
                if (op.w <= 0 || op.h <= 0) continue;
                const key = `${op.style}|${op.lineWidth}`;
                let group = strokeGroups.get(key);
                if (group === undefined) {
                    group = { style: op.style, lineWidth: op.lineWidth, path: new Path2D() };
                    strokeGroups.set(key, group);
                }
                group.path.roundRect(op.x, op.y, op.w, op.h, op.radii);
            }
        }

        for (const group of fillGroups.values()) {
            ctx.globalAlpha = group.alpha;
            ctx.fillStyle = group.style;
            ctx.fill(group.path);
        }
        for (const group of strokeGroups.values()) {
            ctx.globalAlpha = 1;
            ctx.strokeStyle = group.style;
            ctx.lineWidth = group.lineWidth;
            ctx.stroke(group.path);
        }
        ctx.globalAlpha = 1;

        // 细节层必须在本批次的填充与描边**之后**逐 clip 绘制。
        for (const item of pending) drawClipDetails(ctx, item, fontFamily, darkMode);

        pending.length = 0;
    }

    /**
     * 静音检测预览的红色覆盖矩形（内容坐标），在**所有** clip 绘制完成后统一落笔。
     *
     * 【为什么单独一遍】红色层必须压在全部块面之上。重叠区里后一个 clip 的块面
     * 可能属于**后续批次**（`barrier` 由前导重叠 / 半透块面触发），若在各 clip 的
     * 细节阶段就画，先画的会被后画的块面盖掉——实测表现为「只有一部分静音区可见」。
     */
    const silenceOverlays: Array<{
        left: number;
        top: number;
        width: number;
        height: number;
    }> = [];
    /** 多 Take lane 分界线（同样在最后一遍落笔，避免被后续批次的块面盖掉）。 */
    const takeLaneSeparators: Array<{ left: number; top: number; width: number }> = [];
    /**
     * MIDI / 音高参考块的音高折线与 "▽" 回绕标记（同样在**最后一遍**落笔）。
     *
     * 【为什么单独一遍】与静音红色覆盖同理：重叠区里后一个 clip 的块面可能属于
     * **后续批次**，在本 clip 的细节阶段就画会被盖掉。折线又必须压在**本 clip
     * 的 body 色块之上**，因此只能等全部块面提交后统一画。
     *
     * 【数据来源】模型侧 `midiPitchCurvePx`（数学来自随内核改造成为孤儿的
     * `components/waveform/MidiPitchTrackCanvas.tsx`，已搬进 `features/midiEditor/pitchCurve.ts`）。
     * 该组件唯一的挂载点 `TrackLane` 被删除后，MIDI clip 的 body 因此变成空白
     * ——这是本次修复的功能回归点。
     */
    const midiPitchCurves: Array<{
        points: Array<{ x: number; y: number }>;
        color: string;
        alpha: number;
        /** 该 clip 的 body 矩形（内容坐标），用于**逐条**裁剪。 */
        clip: { left: number; top: number; width: number; height: number };
    }> = [];
    /** MIDI Take 的音符预览（块或密度带；最后一遍画，避免被后续块面盖住）。 */
    const midiNotePreviews: Array<{
        preview: import("../../../../features/midiEditor/midiNotePreview").MidiNotePreview;
        muted: boolean;
        /** 多 Take lane 的非活跃档（整块 body 预览恒为 false）。 */
        inactive: boolean;
        clip: { left: number; top: number; width: number; height: number };
    }> = [];
    /** 回绕标记：颜色 + 位置（相对 clip 左缘）+ 所属区域（body 或某条 lane）。 */
    const midiLoopMarkers: Array<{
        xs: number[];
        color: string;
        /** 标记贴附区域的上缘（内容坐标 y）：body 顶或某条 lane 的顶。 */
        top: number;
        height: number;
        /** 所属 clip 的左右缘（内容坐标）：标记水平方向按 clip 裁剪。 */
        left: number;
        right: number;
        /** 非活跃 lane：与音符预览同一档压暗。 */
        alpha: number;
    }> = [];

    /**
     * 重叠区 header 需要在所有块面提交后重绘。
     *
     * 后一个 Clip 的 header 属于重叠区上层；但它的块面与细节批可能被前一个
     * Clip 的后续批次盖住，因此 header 背景和内容必须最后统一落笔。
     */
    const overlapHeaderItems: PreparedClip[] = [];
    const outlineItems: PreparedClip[] = [];

    for (const clip of args.clips) {
        const item = prepareClip(clip, prepareArgs);
        if (clip.hasOverlap || item.trailingHeaderOverlapPx > 0.5 || item.leadingOverlapPx > 0.5) {
            overlapHeaderItems.push(item);
        }
        if (
            args.groupOutlineOverGl === true &&
            item.useGl &&
            (clip.selected || clip.hovered || item.isGroupActive)
        ) {
            outlineItems.push(item);
        }
        if (item.barrier) flushBatch();
        pending.push(item);
        if (clip.silenceSpansPx !== undefined) {
            for (const span of clip.silenceSpansPx) {
                silenceOverlays.push({
                    left: item.left + span.leftPx,
                    top: item.bodyTop,
                    width: span.widthPx,
                    height: item.bodyHeight,
                });
            }
        }
        if (clip.takeLaneSeparatorOffsetsPx !== undefined) {
            for (const offset of clip.takeLaneSeparatorOffsetsPx) {
                takeLaneSeparators.push({
                    left: item.left,
                    top: item.bodyTop + offset,
                    width: item.width,
                });
            }
        }
        // MIDI 音高折线：点坐标相对 clip 左缘 / body 顶部，绘制时加回原点。
        // 与静音覆盖一样，**逐条**记录裁剪矩形（一次全局裁剪只能覆盖一个 clip）。
        const pushPitchCurve = (
            points: Array<{ x: number; y: number }> | undefined,
            color: string | undefined,
            top: number,
            height: number,
            inactive: boolean,
        ): void => {
            if (points === undefined || points.length < 2) return;
            const baseAlpha = clip.muted ? 0.4 : 0.85;
            midiPitchCurves.push({
                points,
                color: color ?? "rgba(34, 211, 238, 0.78)",
                // 与搬迁前 MidiPitchTrackCanvas 同一透明度语义：静音整体压暗。
                alpha: inactive ? baseAlpha * MIDI_PREVIEW_ALPHA.takeLaneInactive : baseAlpha,
                clip: {
                    left: item.left,
                    top,
                    width: item.width,
                    height,
                },
            });
        };
        pushPitchCurve(
            clip.midiPitchCurvePx,
            clip.midiPitchStroke,
            item.bodyTop,
            item.bodyHeight,
            false,
        );
        for (const lane of clip.midiTakePreviewLanes ?? []) {
            pushPitchCurve(
                lane.pitchCurvePx,
                lane.pitchStroke,
                item.bodyTop + lane.topPx,
                lane.heightPx,
                lane.inactive,
            );
        }
        const pushNotePreview = (
            preview:
                | import("../../../../features/midiEditor/midiNotePreview").MidiNotePreview
                | undefined,
            top: number,
            height: number,
            inactive: boolean,
        ): void => {
            if (preview === undefined) return;
            const empty =
                preview.mode === "blocks"
                    ? preview.blocks.length === 0
                    : preview.mode === "grid"
                      ? preview.runs.length === 0
                      : preview.columns.length === 0;
            if (empty) return;
            midiNotePreviews.push({
                preview,
                muted: clip.muted,
                inactive,
                clip: {
                    left: item.left,
                    top,
                    width: item.width,
                    height,
                },
            });
        };
        pushNotePreview(clip.midiNotePreviewPx, item.bodyTop, item.bodyHeight, false);
        for (const lane of clip.midiTakePreviewLanes ?? []) {
            pushNotePreview(
                lane.notePreview,
                item.bodyTop + lane.topPx,
                lane.heightPx,
                lane.inactive,
            );
        }
        if (clip.midiLoopMarkerOffsetsPx !== undefined) {
            midiLoopMarkers.push({
                xs: clip.midiLoopMarkerOffsetsPx,
                color: clip.midiPitchStroke ?? "rgba(34, 211, 238, 0.78)",
                top: item.bodyTop,
                height: item.bodyHeight,
                left: item.left,
                right: item.left + item.width,
                alpha: 1,
            });
        }
        /*
         * **逐 lane 的循环节标记**。
         *
         * 展开全部 Take 时 body 级标记被模型层抑制（否则三角横跨所有 lane），
         * 每条 lane 自己带一份 `loopMarkersPx`：它按**这条 Take** 的窗口 / 速率 /
         * Loop 算出来，因此"MIDI A 循环 1 秒、MIDI B 不循环"能同时正确显示。
         */
        for (const lane of clip.midiTakePreviewLanes ?? []) {
            if (lane.loopMarkersPx === undefined || lane.loopMarkersPx.length === 0) continue;
            midiLoopMarkers.push({
                xs: lane.loopMarkersPx,
                color: lane.pitchStroke ?? "rgba(34, 211, 238, 0.78)",
                top: item.bodyTop + lane.topPx,
                height: lane.heightPx,
                left: item.left,
                right: item.left + item.width,
                alpha: lane.inactive ? MIDI_PREVIEW_ALPHA.takeLaneInactive : 1,
            });
        }
    }
    flushBatch();

    /*
     * 重叠区 header 最后重绘：后一个 Clip 的 header 必须展示在重叠区上方。
     * 只按“后序 Clip”自身范围裁剪，前序 Clip 的尾部文字已由共享布局收边。
     * 每个 Clip 只在自己的可见 header 段内落笔：后序 Clip 覆盖前序尾部时，
     * 前序 Clip 的 header 不会越过重叠起点。
     */
    // 主体按长度叠放，header 独立沿用时间顺序：后开始的片段占重叠区。
    overlapHeaderItems.sort((a, b) => {
        const byStart = a.left - b.left;
        if (Math.abs(byStart) > 1e-9) return byStart;
        return a.clip.id < b.clip.id ? -1 : a.clip.id > b.clip.id ? 1 : 0;
    });
    for (const item of overlapHeaderItems) {
        const { style } = item;
        const visibleHeaderWidth = Math.max(0, item.width - item.trailingHeaderOverlapPx);
        if (visibleHeaderWidth <= 0) continue;
        ctx.save();
        ctx.beginPath();
        ctx.roundRect(item.left, item.top, visibleHeaderWidth, item.headerHeight, [
            item.radius,
            item.radius,
            0,
            0,
        ]);
        ctx.clip();
        ctx.globalAlpha = style.mutedAlpha;
        ctx.fillStyle = style.headerFill;
        ctx.fillRect(item.left, item.top, visibleHeaderWidth, item.headerHeight);
        ctx.globalAlpha = 1;
        drawClipHeader(ctx, item, fontFamily);
        ctx.restore();
    }
    if (silenceOverlays.length > 0) {
        // 与旧实现 `ClipItem` 的红色覆盖层同源：半透明红，覆盖 clip 的 body 区
        // （不含 header，避免盖住名称 / 徽标等可交互标记）。
        ctx.save();
        ctx.globalAlpha = 1;
        ctx.fillStyle = "rgba(239, 68, 68, 0.3)";
        for (const rect of silenceOverlays) {
            ctx.fillRect(rect.left, rect.top, rect.width, rect.height);
        }
        ctx.restore();
    }

    if (takeLaneSeparators.length > 0) {
        // 多 Take lane 分界线：亮色块上一律深色分线（白线在彩色块上看不见），
        // 与旧实现 `ClipItem` 的分隔线同源。首条 lane 的顶边即 header 边界，
        // 已由模型侧 `slice(1)` 排除。
        ctx.save();
        ctx.globalAlpha = 1;
        ctx.fillStyle = "rgba(0, 0, 0, 0.18)";
        for (const line of takeLaneSeparators) {
            ctx.fillRect(line.left, line.top, line.width, 1);
        }
        ctx.restore();
    }

    // ── MIDI Take 的音符预览（块 / 密度带）────────────────────────────
    if (midiNotePreviews.length > 0) {
        /*
         * 【颜色只表达身份，音高只由 y 表达】填充色来自**唯一**的通道身份板
         * （features/midiEditor/channelIdentity），与卷帘、参数编辑器 overlay、
         * 通道矩阵逐色相同。
         *
         * 【不再用力度改 alpha】力度已经在编辑器的力度行里表达；时间轴预览的
         * 职责是"这里有哪些音符、分别是哪个通道"。
         */
        const midiDpr = window.devicePixelRatio || 1;
        const theme = darkMode ? "dark" : "light";
        const mutedFill = midiChannelMutedFill(theme);
        // 不透明度只来自 `MIDI_PREVIEW_ALPHA`（D-19）：三个表面共用一套数字，
        // 否则同一条片段在时间轴 / 参数编辑器 / 卷帘上浓淡不一致。
        const alpha = MIDI_PREVIEW_ALPHA;
        ctx.save();
        for (const entry of midiNotePreviews) {
            ctx.save();
            ctx.beginPath();
            ctx.rect(entry.clip.left, entry.clip.top, entry.clip.width, entry.clip.height);
            ctx.clip();
            // 非活跃 lane 与波形面的 inactive take 同一意图：退到背景里。
            const laneDim = entry.inactive ? alpha.takeLaneInactive : 1;
            ctx.globalAlpha = (entry.muted ? alpha.muted : alpha.timeline) * laneDim;
            if (entry.preview.mode === "grid") {
                /*
                 * 占用栅格：每一行是音高，每一段 run 是该行连续被占用的列。
                 * 颜色仍按 run 的主导通道；只有整段都静音时才用 muted 灰。
                 */
                for (const run of entry.preview.runs) {
                    const paint = midiChannelPaint(run.channel, theme, "preview");
                    const span = deviceSpan(entry.clip.left + run.leftPx, run.widthPx, midiDpr);
                    const vertical = deviceSpan(entry.clip.top + run.topPx, run.heightPx, midiDpr);
                    ctx.globalAlpha =
                        (entry.muted
                            ? alpha.muted
                            : run.muted
                              ? alpha.muted
                              : alpha.timeline * alpha.run) * laneDim;
                    ctx.fillStyle = run.muted ? mutedFill : paint.fill;
                    ctx.fillRect(span.left, vertical.left, span.width, vertical.width);
                }
                ctx.restore();
                continue;
            }
            if (entry.preview.mode === "profile") {
                /*
                 * 极窄片段：p10–p90 半透明带 + p50 实线。它们仍然回答"音符在
                 * 哪些音高/什么时候出现"，而不是"这一段有多密"。
                 */
                for (const column of entry.preview.columns) {
                    const paint = midiChannelPaint(column.channel, theme, "preview");
                    const span = deviceSpan(
                        entry.clip.left + column.leftPx,
                        column.widthPx,
                        midiDpr,
                    );
                    const band = deviceSpan(
                        entry.clip.top + column.topPx,
                        column.heightPx,
                        midiDpr,
                    );
                    ctx.globalAlpha =
                        (entry.muted
                            ? alpha.muted
                            : column.muted
                              ? alpha.muted
                              : alpha.timeline * alpha.profileBand) * laneDim;
                    ctx.fillStyle = column.muted ? mutedFill : paint.fill;
                    ctx.fillRect(span.left, band.left, span.width, band.width);
                    const center = deviceSpan(entry.clip.top + column.centerPx, 1, midiDpr);
                    ctx.globalAlpha =
                        (entry.muted
                            ? alpha.muted
                            : column.muted
                              ? alpha.muted
                              : alpha.timeline * alpha.profileLine) * laneDim;
                    ctx.fillStyle = column.muted ? mutedFill : paint.fill;
                    ctx.fillRect(span.left, center.left, span.width, center.width);
                }
                ctx.restore();
                continue;
            }
            /*
             * 逐枚块：**只有填充，没有描边**。
             *
             * 【为什么删掉那条 1 物理像素的描边】它描的是块的边界，而 Canvas2D 的
             * 描边以路径为**中心线** —— 于是块四周各被撑出半个物理像素，且它只在
             * `取整后高度 >= 3` 时生效：同一条片段在 100% 与 150% 缩放下"有边"的行数
             * 不同，屏幕上就是"有的块有边、有的没有"。这正是用户报告的
             * "按住 Alt 拖动时一排粗细不均的线"里最后那半个像素。
             *
             * 【为什么也不用 roundRect】块高在低缩放下只有 1–2 物理像素，圆角半径
             * `min(2, w/2, h/2)` 会在"有圆角"与"没有圆角"之间跳；而且每条块一次
             * 路径分配，2048 枚就是 2048 次。行缝（`ROW_GAP_PHYSICAL_PX`）已经给出
             * 了块之间的分界，不需要再画一圈边。
             */
            for (const note of entry.preview.blocks) {
                const paint = midiChannelPaint(note.channel, theme, "preview");
                ctx.globalAlpha =
                    (entry.muted ? alpha.muted : note.muted ? alpha.muted : alpha.timeline) *
                    laneDim;
                ctx.fillStyle = note.muted ? mutedFill : paint.fill;
                const span = deviceSpan(entry.clip.left + note.leftPx, note.widthPx, midiDpr);
                const vertical = deviceSpan(entry.clip.top + note.topPx, note.heightPx, midiDpr);
                ctx.fillRect(span.left, vertical.left, span.width, vertical.width);
            }
            ctx.restore();
        }
        ctx.restore();
    }

    // ── MIDI / 音高参考块的音高折线 ──────────────────────────────────
    // 【为什么在最后一遍】折线要压在**本 clip 的 body 色块**之上，而重叠区里
    // 靠后的 clip 块面可能属于后续批次（见 `barrier`）；在细节阶段逐 clip 画
    // 会被那些块面盖掉（与静音红色覆盖是同一个坑）。此处所有块面已提交完毕，
    // 折线因此一定可见。
    if (midiPitchCurves.length > 0) {
        ctx.save();
        ctx.lineJoin = "round";
        ctx.lineCap = "round";
        ctx.lineWidth = 1.5;
        for (const curve of midiPitchCurves) {
            // **逐条**裁剪：多个 clip 的折线在同一遍落笔，一次全局 clip 只能
            // 覆盖其中一个（其余折线会溢出到相邻行）。
            ctx.save();
            ctx.beginPath();
            ctx.rect(curve.clip.left, curve.clip.top, curve.clip.width, curve.clip.height);
            ctx.clip();
            ctx.beginPath();
            ctx.globalAlpha = curve.alpha;
            ctx.strokeStyle = curve.color;
            let penDown = false;
            for (const point of curve.points) {
                // 点坐标相对 clip 左缘 / body 顶部，绘制时把原点加回去。
                const x = curve.clip.left + point.x;
                const y = curve.clip.top + point.y;
                // NaN 的 y = 断点（该处无音符）：抬起画笔，另起子路径。
                // 若连成一条线，音符之间的静音会被画成不存在的斜线。
                if (Number.isNaN(y)) {
                    penDown = false;
                    continue;
                }
                if (!penDown) {
                    ctx.moveTo(x, y);
                    penDown = true;
                } else {
                    ctx.lineTo(x, y);
                }
            }
            ctx.stroke();
            ctx.restore();
        }
        ctx.restore();
    }

    // ── Loop 回绕 / 媒体边界 "▽" 标记 ────────────────────────────────
    // 复用 `loopRender.drawLoopMarkers`（与波形分段边界同一套锚点数学，
    // 见 `features/midiEditor/pitchCurve.resolveClipLoopMarkerOffsetsSec`）。标记位置已由模型
    // 侧投影为相对 clip 左缘的像素，这里把原点平移到 body 左上角后再调用——
    // 该函数以 (0,0) 为区域左上角、向下画三角。
    if (midiLoopMarkers.length > 0) {
        ctx.save();
        for (const marker of midiLoopMarkers) {
            if (marker.xs.length === 0) continue;
            ctx.save();
            ctx.beginPath();
            // 水平方向裁到 clip 本体（垂直方向本就落在 body 内）。
            ctx.rect(marker.left, marker.top, marker.right - marker.left, marker.height);
            ctx.clip();
            ctx.translate(marker.left, marker.top);
            // 标记本身不随 muted 压暗（与搬迁前 `MidiPitchTrackCanvas` 一致），
            // 但**非活跃 lane** 的标记要跟着那条 lane 一起退后 —— 否则一排里只有
            // 三角是满亮的，看起来像"这三条都在响"。
            ctx.globalAlpha = marker.alpha;
            drawLoopMarkers(ctx, marker.xs, marker.height, marker.color);
            ctx.restore();
        }
        ctx.restore();
    }

    // GL 描边位于波形之下，选中/悬停的边框须在细节层最后补画。
    for (const item of outlineItems) {
        ctx.save();
        ctx.globalAlpha = 1;
        if (item.trailingHeaderOverlapPx > 0.5) {
            // 主体边框保留整段；header 边框不能穿过后一个片段的控件条。
            ctx.beginPath();
            ctx.rect(item.left - 2, item.bodyTop, item.width + 4, item.bodyHeight + 2);
            ctx.rect(
                item.left - 2,
                item.top - 2,
                Math.max(0, item.width - item.trailingHeaderOverlapPx) + 2,
                item.headerHeight + 2,
            );
            ctx.clip();
        }
        for (const op of item.strokes) {
            if (op.w <= 0 || op.h <= 0) continue;
            ctx.strokeStyle = op.style;
            ctx.lineWidth = op.lineWidth;
            ctx.beginPath();
            ctx.roundRect(op.x, op.y, op.w, op.h, op.radii);
            ctx.stroke();
        }
        ctx.restore();
    }
}
