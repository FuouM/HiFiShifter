/**
 * Piano-roll kernel host: typed mutable state and shared context.
 * Owns every value the host factory used to keep in closure variables (viewport size,
 * GL handles / instance buffers, frame flags, DOM write dedup keys, thumb-drag state)
 * plus the small pure helpers the extracted host modules share.
 */

import { readDevicePixelRatio } from "../../../../../utils/devicePixelLine";
import type { GlCanvasHandle } from "../../../renderKernel/gl/glContext";
import type { PolylineProgram } from "../../../renderKernel/gl/polylineProgram";
import type { SdfBoxProgram } from "../../../renderKernel/gl/sdfBoxProgram";
import type { GlyphQuad } from "../../../renderKernel/gl/glyphQuads";
import {
    createPlayheadElementWriter,
    type PlayheadElementWriter,
} from "../../../renderKernel/playheadElements";
import type { ScrollKernel } from "../../../renderKernel/scrollKernel";
import { PIANO_ROLL_VERTICAL_SCROLL_RANGE_PX } from "../scroll/verticalValueScroll";
import { TICK_WINDOW_LAG_PX } from "../../../timeline/runtime/tickWindow";
import type { ParamBlockSeamGeometry } from "../../paramBlockSeam";
import {
    createCaptureBandFrontierGate,
    type CaptureBandFrontierGate,
} from "../../../../../features/capture/captureRange";
import type { GlyphSurface } from "./glyphSurface";
import type { PianoRollKernelData } from "./pianoRollKernelData";
import type { PianoRollKernelHostArgs } from "./pianoRollKernelHostTypes";

/**
 * 水平滚动向 React 量化提交的步长（CSS px）。
 *
 * 标尺的**刻度范围**由 React 按当前视口计算，只写内容层 transform 会让刻度停留在
 * 初始视口。量化提交保证 React 不进滚动热路径。
 *
 * 【与时间轴共用同一常量】本值同时是"刻度窗口必须吸收的滞后上界"：React 侧的
 * scrollLeft 最多落后内核真值一个步长，而窗口缓冲（`tickWindow.tickWindowBufferPx`）
 * 必须覆盖它。参数编辑器与时间轴消费同一份刻度源（`buildTimelineTicks`），因此
 * 两处的提交步长不能各自取值 —— 各自写死时这个约束没有任何地方表达。
 */
export const SCROLL_COMMIT_STEP_PX = TICK_WINDOW_LAG_PX;

/**
 * 判断数值是否值得写入 DOM（跨过容差）。
 *
 * 特殊说明：用**取反**写法是刻意的——`previous` 为 NaN（从未写入）时
 * `Math.abs(next - NaN) <= eps` 恒为 false，若正着写会得到「无需写入」，
 * 表现为标尺在第一次交互前完全不动。取反让 NaN 稳定走「需要写入」分支
 * （与时间轴宿主同一写法）。
 *
 * @param next 本次要写入的值。
 * @param previous 上一次写入的值（NaN = 从未写入）。
 * @param epsilon 视为「无变化」的最大差值。
 * @returns 需要写入时为 true。
 */
export function shouldWrite(next: number, previous: number, epsilon = 0.01): boolean {
    return !(Math.abs(next - previous) <= epsilon);
}

/** One parameter block's frame geometry (same source as the pixels; read by hit tests). */
export interface ParamBlockHitRect {
    id: string;
    startSec: number;
    endSec: number;
    topPx: number;
    heightPx: number;
    averageValue: number;
    selected?: boolean;
    hovered?: boolean;
    centerYPx: number;
}

/** Mutable host state (formerly the factory's closure variables). */
export interface PianoRollHostState {
    /** 待释放的资源（倒序执行；幂等由 `disposed` 保证）。 */
    readonly teardown: Array<() => void>;
    disposed: boolean;

    // ── 尺寸量测 ────────────────────────────────────────────────────
    // 量测值必须 O(1) 读取且**不触发布局**：内核的写入路径每次都会读视口高，
    // 直接读 clientHeight 会强制样式重算（见 ScrollKernelOptions 的注入契约）。
    viewportWidthPx: number;
    viewportHeightPx: number;
    /** 键盘轴宽度（CSS px）。 */
    readonly axisWidthPx: number;

    // ── GL 场景层（阶段 2）──────────────────────────────────────────
    glHandle: GlCanvasHandle | null;
    glProgram: SdfBoxProgram | null;
    glFailureReason: string | null;
    glAxisHandle: GlCanvasHandle | null;
    glAxisProgram: SdfBoxProgram | null;
    /**
     * 建当前字形图集时使用的 dpr。
     *
     * 字形位图与物理像素一一对应（`glyphRasterizer` 的显式契约：dpr 变化后必须整体
     * 重建，否则旧图集会被采样成模糊字形）。绘制路径每帧比对本值，变化时重建两套
     * surface，避免轴文字与块标签出现半恢复状态。
     */
    glyphAtlasDpr: number;
    mainGlyphSurface: GlyphSurface | null;
    axisGlyphSurface: GlyphSurface | null;
    /** 本帧待绘制的轴文字四边形。 */
    glTextQuads: GlyphQuad[];
    glCurveProgram: PolylineProgram | null;
    glSelectionProgram: SdfBoxProgram | null;
    /** 选区块实例缓冲（每帧按当前选区全量重建）。 */
    glSelectionInstances: Float32Array;
    /** 本帧选区块的实例数（0 表示没有选区）。 */
    glSelectionUploadedCount: number;
    glBlockInstances: Float32Array;
    glBlockUploadedCount: number;
    /** 本帧块的实际纵向几何（与像素同源，供命中测试读取）。 */
    blockHitRects: ParamBlockHitRect[];
    /** Seam geometry of this frame; same source as the drawn scene. */
    blockSeamLayouts: ParamBlockSeamGeometry[];
    /** Hover seam key set without a React spec rebuild. */
    hoveredSeamKey: string | null;
    /** Monotonic gate of the capture-band frontier (one per host). */
    readonly captureBandGate: CaptureBandFrontierGate;
    /** 块层文字四边形；块边框与文字共用同一个 GL 画布。 */
    glBlockTextQuads: GlyphQuad[];
    glOverlayHandle: GlCanvasHandle | null;
    glOverlayProgram: SdfBoxProgram | null;
    /** 叠加层实例缓冲与上传状态。 */
    glOverlayInstances: Float32Array;
    glOverlayUploadedCount: number;
    /** 键盘轴实例缓冲与上传状态。 */
    glAxisInstances: Float32Array;
    glAxisUploadedCount: number;
    glAxisGeometryUploaded: boolean;
    lastKeyboardSignature: string;
    /** GL 实例缓冲（跨帧复用，容量按需增长）。 */
    glInstances: Float32Array;
    /** 当前已上传到 GPU 的实例数。 */
    glUploadedCount: number;
    /** 几何是否已上传（false 时下一帧走 `render` 全量上传）。 */
    glGeometryUploaded: boolean;
    /** 上一次构建几何用的**内容签名**（变化才重建，见 `gridGeometrySignature`）。 */
    lastGridSignature: string;
    /**
     * 本帧是否**只需要**叠加层。由 `invalidatePlayhead()` 置位、`draw()` 读取后立即复位。
     */
    playheadOnlyFrame: boolean;
    /**
     * 最近一次请求是否要求**完整**重绘（`invalidateFull` 置位、`draw()` 读取后复位）。
     *
     * 【为什么需要这个闩锁】`playheadOnlyFrame` 是单布尔、后写者胜：播放期间共享视觉
     * 时钟（`useVisualPlayhead` 的模块级 rAF）每帧调用 `invalidatePlayhead()`，而它
     * 在每次 tick **末尾**才重新注册下一帧的 rAF —— 于是"帧间到达的完整失效"（曲线
     * 数据到位、选区变化、切换参数、主题 / DPR 变化）注册得更晚，却在时钟 tick
     * **之前**执行：`invalidateFull()` 先清位、时钟 tick 再置位，随后本帧绘制按
     * "只画叠加层"消费掉这个标记 —— 完整失效被静默丢弃，且没有任何机制重发：GL
     * 各层（网格 / 键盘 / 选区带 / 参数块 / 曲线）在播放停止前一直显示旧内容。
     * 闩锁让完整失效**存活**过后续的 playhead-only 请求：draw 按
     * `playheadOnlyFrame && !fullFramePending` 判定，时钟的置位降级不了完整帧。
     */
    fullFramePending: boolean;

    // ── 帧循环 ──────────────────────────────────────────────────────
    /** thumb 几何去重 key（只有极少数组合需要写 DOM）。 */
    lastHThumbKey: string;
    lastVThumbKey: string;
    /** 上一次写入标尺内容层的平移量（NaN = 从未写入）。 */
    lastRulerTranslateX: number;
    /**
     * 播放头元素（标尺竖线 + 倒三角）的写入器。
     *
     * 【为什么不是两个 `lastX` 变量】去重键必须是「元素身份 + 位置」：只用位置会漏掉
     * "元素在播放头静止时被重建"，新元素停在静态位置（左缘）不动 —— 即用户报告的
     * "倒三角停在工程起始处"。详见 `createPlayheadElementWriter`。
     */
    readonly playheadWriter: PlayheadElementWriter;
    /** 上一次量化提交给 React 的水平滚动位置（NaN = 从未提交）。 */
    lastCommittedScrollLeft: number;
    /** 上一次逐帧上报给面板的竖向位置（NaN = 从未上报）。 */
    lastFrameScrollTop: number;

    // ── 输入：自绘滚动条（拖 thumb / 点轨道翻页）──────────────────────
    dragAxis: "x" | "y" | null;
    dragStartPointer: number;
    dragStartScroll: number;
    // 发起拖拽的指针 id：window 级 move/up 会收到**所有**指针的事件，
    // 拖拽途中落下的第二指针（掌压触摸等）不得驱动 / 终止本次拖拽。
    dragPointerId: number | null;
}

/** Everything the extracted host modules need: args, data mirror, scroll kernel, state. */
export interface PianoRollHostContext {
    readonly args: PianoRollKernelHostArgs;
    readonly data: () => PianoRollKernelData;
    readonly scroll: ScrollKernel;
    readonly state: PianoRollHostState;
    /** Full invalidation (every layer redraws next frame); see `invalidateFull` in the host. */
    readonly invalidateFull: () => void;
    /** Commit a frame synchronously (`loop.flush()`). */
    readonly flush: () => void;
}

/**
 * Resolve the keyboard axis width: the injected value when finite and positive, else 56
 * (the value of `AXIS_W`).
 *
 * @param raw injected `axisWidthPx`.
 * @returns axis width (CSS px).
 */
export function resolveAxisWidthPx(raw: number | undefined): number {
    return Number.isFinite(raw) && (raw as number) > 0 ? (raw as number) : 56;
}

/**
 * Create the initial host state: measures the container once, every GL handle starts null
 * (see `initGlResources`).
 *
 * @param args host args.
 * @returns fresh state.
 */
export function createPianoRollHostState(args: PianoRollKernelHostArgs): PianoRollHostState {
    const { container } = args;
    return {
        teardown: [],
        disposed: false,
        viewportWidthPx: Math.max(1, container.clientWidth || 1),
        viewportHeightPx: Math.max(1, container.clientHeight || 1),
        axisWidthPx: resolveAxisWidthPx(args.axisWidthPx),
        glHandle: null,
        glProgram: null,
        glFailureReason: null,
        glAxisHandle: null,
        glAxisProgram: null,
        glyphAtlasDpr: readDevicePixelRatio(),
        mainGlyphSurface: null,
        axisGlyphSurface: null,
        glTextQuads: [],
        glCurveProgram: null,
        glSelectionProgram: null,
        glSelectionInstances: new Float32Array(0),
        glSelectionUploadedCount: 0,
        glBlockInstances: new Float32Array(0),
        glBlockUploadedCount: 0,
        blockHitRects: [],
        blockSeamLayouts: [],
        hoveredSeamKey: null,
        captureBandGate: createCaptureBandFrontierGate(),
        glBlockTextQuads: [],
        glOverlayHandle: null,
        glOverlayProgram: null,
        glOverlayInstances: new Float32Array(0),
        glOverlayUploadedCount: 0,
        glAxisInstances: new Float32Array(0),
        glAxisUploadedCount: 0,
        glAxisGeometryUploaded: false,
        lastKeyboardSignature: "",
        glInstances: new Float32Array(0),
        glUploadedCount: 0,
        glGeometryUploaded: false,
        lastGridSignature: "",
        playheadOnlyFrame: false,
        fullFramePending: false,
        lastHThumbKey: "",
        lastVThumbKey: "",
        lastRulerTranslateX: Number.NaN,
        playheadWriter: createPlayheadElementWriter(),
        lastCommittedScrollLeft: Number.NaN,
        lastFrameScrollTop: Number.NaN,
        dragAxis: null,
        dragStartPointer: 0,
        dragStartScroll: 0,
        dragPointerId: null,
    };
}

/**
 * Re-measure the container into the state (used by the resize / visibility / reattach paths).
 *
 * @param state host state.
 * @param container measured element.
 */
export function measureViewport(state: PianoRollHostState, container: HTMLElement): void {
    state.viewportWidthPx = Math.max(1, container.clientWidth || 1);
    state.viewportHeightPx = Math.max(1, container.clientHeight || 1);
}

/**
 * 登记一个事件监听并在 `dispose()` 时摘除。
 *
 * 【为什么要统一登记】宿主最典型的泄漏是「加了 window 监听却忘了摘」，卸载后
 * 仍持有回调并继续写 DOM。把 add 与 remove 配成一条记录，使配平由结构保证，
 * 而不是靠每处记得写 cleanup。
 *
 * @param state 宿主状态（持有释放清单）。
 * @param target 事件目标。
 * @param type 事件类型。
 * @param handler 事件处理器。
 */
export function registerListener(
    state: PianoRollHostState,
    target: EventTarget,
    type: string,
    handler: EventListener,
): void {
    target.addEventListener(type, handler);
    state.teardown.push(() => target.removeEventListener(type, handler));
}

/**
 * 竖向「内容高度」的额外量：把值域滚动范围表达为像素内容。
 *
 * 取 `1600 + 视口高` 使 `maxScrollTop` 恰好等于 1600（见宿主文件头推导），与旧实现
 * 的 1600px spacer 逐值一致；随视口高变化可保证该等式在任意窗口尺寸下成立。
 *
 * @param viewportHeightPx 当前视口高（CSS px）。
 * @returns 额外内容高度（CSS px）。
 */
export function verticalExtraHeightPx(viewportHeightPx: number): number {
    return PIANO_ROLL_VERTICAL_SCROLL_RANGE_PX + viewportHeightPx;
}

/**
 * 读取当前水平同步偏移（CSS px）。
 *
 * @param args 宿主参数。
 * @returns 偏移量（非有限值按 0 处理）。
 */
export function horizontalOffsetPx(args: PianoRollKernelHostArgs): number {
    const raw = args.horizontalOffsetPx?.() ?? 0;
    return Number.isFinite(raw) ? raw : 0;
}
