/**
 * Piano-roll kernel host: GL resource lifecycle.
 * Creates the canvases' programs / glyph surfaces into the host state, disposes them,
 * and rebuilds them after `webglcontextrestored`.
 */

import { createGlCanvas } from "../../../renderKernel/gl/glContext";
import { createPolylineProgram } from "../../../renderKernel/gl/polylineProgram";
import { createSdfBoxProgram } from "../../../renderKernel/gl/sdfBoxProgram";
import { createGlyphSurface, type GlyphSurface } from "./glyphSurface";
import type { PianoRollHostContext, PianoRollHostState } from "./pianoRollHostState";

/**
 * Create a glyph surface for one GL context at the current atlas dpr (null on failure).
 *
 * @param ctx host context.
 * @param gl target context.
 * @returns glyph surface or null.
 */
export function createSurfaceFor(
    ctx: PianoRollHostContext,
    gl: WebGL2RenderingContext,
): GlyphSurface | null {
    const glyphSurfaceFactory =
        ctx.args.glyphSurfaceFactory ??
        ((context: WebGL2RenderingContext, dpr: number) => createGlyphSurface(context, dpr));
    try {
        return glyphSurfaceFactory(gl, ctx.state.glyphAtlasDpr);
    } catch {
        return null;
    }
}

/**
 * Create every GL handle / program / glyph surface into the state (first mount).
 *
 * @param ctx host context.
 */
export function initGlResources(ctx: PianoRollHostContext): void {
    const { args } = ctx;
    const s = ctx.state;
    // ── GL 场景层（阶段 2）──────────────────────────────────────────
    //
    // 【职责】把**静态**图层（网格等）画到独立画布上：几何按内容坐标构建并常驻
    // GPU，滚动帧只更新 `u_viewOrigin`、播放帧不重绘几何。这正是阶段 2 的收益点。
    //
    // 【失败不抛错，只把句柄置空】WebGL2 不可用（老驱动 / 远程桌面 / 上下文数超限）
    // 是预期内的环境差异。任一步失败都只记原因并让这些 GL 图层**无人绘制**——面板侧
    // 的 `skip*` 恒为 true，已经没有 Canvas2D 备份可退（已知并接受的限制，
    // 见设计文档 §2.4）。这里仍不抛错：抛错会让整个面板崩掉，而"图层缺失"至少
    // 还能显示曲线与波形，且失败原因可经 `getGlStatus()` 读到。
    if (args.glSceneEnabled === true && args.glCanvas != null) {
        try {
            s.glHandle = createGlCanvas(args.glCanvas);
            if (s.glHandle === null) {
                s.glFailureReason = "WebGL2 unavailable";
            } else {
                s.glProgram = createSdfBoxProgram(s.glHandle.gl);
            }
        } catch (error) {
            s.glHandle = null;
            s.glProgram = null;
            s.glFailureReason = error instanceof Error ? error.message : String(error);
        }
    }

    // 键盘轴 GL 层（Task 4）：独立画布 + 独立 program / 实例缓冲。
    // 与主画布各自持有 program，是因为两者尺寸与绘制时机不同（轴列不随横向滚动），
    // 共用会引入"谁负责 resize"的耦合。
    if (args.glSceneEnabled === true && args.glAxisCanvas != null) {
        try {
            s.glAxisHandle = createGlCanvas(args.glAxisCanvas);
            if (s.glAxisHandle === null) {
                // 主画布可能已经成功；键盘单独失败时只跳过键盘，不影响网格。
                s.glAxisHandle = null;
            } else {
                s.glAxisProgram = createSdfBoxProgram(s.glAxisHandle.gl);
            }
        } catch {
            s.glAxisHandle = null;
            s.glAxisProgram = null;
        }
    }
    // 字形层：主画布与轴画布各有一套 program / rasterizer / atlas 上传页。
    // 轴文字只进轴 surface，块标签只进主 surface；共用一个 program 会把块标签
    // 提交到轴上下文（表现为轴列白色噪点、块内无标签）。
    s.mainGlyphSurface = s.glHandle !== null ? createSurfaceFor(ctx, s.glHandle.gl) : null;
    s.axisGlyphSurface = s.glAxisHandle !== null ? createSurfaceFor(ctx, s.glAxisHandle.gl) : null;

    // 曲线层（阶段 3）：复用**主 GL 画布**（网格/键盘之上），program 独立。
    // 与网格共用一个上下文是有意的：曲线与网格是同一张画布的先后绘制，
    // 共用上下文避免再多申请一个 WebGL context（上下文数量有上限）。
    if (s.glHandle !== null) {
        try {
            s.glCurveProgram = createPolylineProgram(s.glHandle.gl);
        } catch {
            s.glCurveProgram = null;
        }
    }

    // 选区块层：复用**主 GL 画布**，独立 program 与独立实例缓冲。
    //
    // 【为什么必须在这一层（这是一个真实缺陷的根因）】层序契约是「选区在曲线
    // **之下**」，但曲线迁上 GL 后选区块仍留在 Canvas2D 主画布，而主画布的 DOM
    // 顺序在 GL 场景画布**之后**——浏览器按"后画的在上"合成，层序被反转，8% 的
    // 蓝填充盖到了曲线上（用户报告：未被选中的参数线在选区内泛蓝）。
    //
    // 【为什么独立缓冲而不是塞进网格实例】网格几何按内容签名缓存（滚动零重建），
    // 选区每帧都变；塞进去会让"几何未变就 repaint"的优化把它冻住。
    if (s.glHandle !== null) {
        try {
            s.glSelectionProgram = createSdfBoxProgram(s.glHandle.gl);
        } catch {
            s.glSelectionProgram = null;
        }
    }

    // 参数块层：与选区块复用同一个 GL program / 画布，独立缓冲。
    // 层序放在选区块之后、曲线之前；块只画边框，不遮挡曲线。

    // 动态叠加层（Task 6）：独立画布 + program，位于曲线层之上。
    if (args.glSceneEnabled === true && args.glOverlayCanvas != null) {
        try {
            s.glOverlayHandle = createGlCanvas(args.glOverlayCanvas);
            if (s.glOverlayHandle === null) {
                s.glOverlayHandle = null;
            } else {
                s.glOverlayProgram = createSdfBoxProgram(s.glOverlayHandle.gl);
            }
        } catch {
            s.glOverlayHandle = null;
            s.glOverlayProgram = null;
        }
    }
}

// ── 上下文恢复：重建全部 GL 资源 ─────────────────────────────────
//
// 【为什么 invalidateFull 不够】`webglcontextrestored` 之后规范规定 context
// 等同新建 —— program / VAO / buffer / texture 句柄**全部失效**，旧实现的
// 恢复回调只作废重绘，用死句柄画出来的仍是空白（且永久如此，直到卸载）。
// 与 WaveformSurface 的正确姿势一致：恢复 = 释放旧资源 + 走与首次挂载相同
// 的创建路径 + 全量作废重绘。
//
// 【失效的不只是句柄】签名缓存的几何（`lastGridSignature` /
// `lastKeyboardSignature`）还留在**旧 program 的缓冲里**；新 program 是空的，
// 签名不变就不会重新上传 —— 表现为网格/键盘/文字永久缺失。恢复时把签名
// 缓存清零，强制下一帧全量重建。

/**
 * Dispose every GL program and glyph surface (handles stay; see `dispose()`).
 *
 * @param s host state.
 */
export function disposeGlResources(s: PianoRollHostState): void {
    s.glProgram?.dispose();
    s.glProgram = null;
    s.glAxisProgram?.dispose();
    s.glAxisProgram = null;
    s.mainGlyphSurface?.dispose();
    s.mainGlyphSurface = null;
    s.axisGlyphSurface?.dispose();
    s.axisGlyphSurface = null;
    s.glCurveProgram?.dispose();
    s.glCurveProgram = null;
    s.glSelectionProgram?.dispose();
    s.glSelectionProgram = null;
    s.glOverlayProgram?.dispose();
    s.glOverlayProgram = null;
}

/**
 * Rebuild every GL resource after a context restore and schedule a full frame.
 *
 * @param ctx host context.
 */
export function recreateGlResources(ctx: PianoRollHostContext): void {
    const s = ctx.state;
    disposeGlResources(s);
    if (s.glHandle !== null) {
        try {
            s.glProgram = createSdfBoxProgram(s.glHandle.gl);
            s.glCurveProgram = createPolylineProgram(s.glHandle.gl);
            s.glSelectionProgram = createSdfBoxProgram(s.glHandle.gl);
            s.mainGlyphSurface = createSurfaceFor(ctx, s.glHandle.gl);
        } catch (error) {
            s.glFailureReason = error instanceof Error ? error.message : String(error);
            s.glProgram = null;
            s.glCurveProgram = null;
            s.glSelectionProgram = null;
            s.mainGlyphSurface = null;
        }
    }
    if (s.glAxisHandle !== null) {
        try {
            s.glAxisProgram = createSdfBoxProgram(s.glAxisHandle.gl);
            s.axisGlyphSurface = createSurfaceFor(ctx, s.glAxisHandle.gl);
        } catch {
            s.glAxisProgram = null;
            s.axisGlyphSurface = null;
        }
    }
    if (s.glOverlayHandle !== null) {
        try {
            s.glOverlayProgram = createSdfBoxProgram(s.glOverlayHandle.gl);
        } catch {
            s.glOverlayProgram = null;
        }
    }
    // 新 program 的缓冲是空的：签名缓存与上传状态全部复位，下一帧
    // （恢复回调 → invalidateFull 调度的全量帧）重建几何与字形图集。
    s.lastGridSignature = "";
    s.lastKeyboardSignature = "";
    s.glTextQuads = [];
    s.glBlockTextQuads = [];
    s.glGeometryUploaded = false;
    s.glAxisGeometryUploaded = false;
    // 浏览器不会替我们重新调度一帧；全量作废是恢复后内容重现的唯一入口。
    ctx.invalidateFull();
}

/**
 * Register `recreateGlResources` on every live canvas handle's restore event.
 *
 * @param ctx host context.
 */
export function registerGlRestoreHandlers(ctx: PianoRollHostContext): void {
    const s = ctx.state;
    for (const handle of [s.glHandle, s.glAxisHandle, s.glOverlayHandle]) {
        if (handle !== null) {
            s.teardown.push(handle.onRestored(() => recreateGlResources(ctx)));
        }
    }
}
