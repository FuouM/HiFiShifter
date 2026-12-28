/**
 * Timeline kernel host · shared constants and small helpers (DOM sync resolution,
 * row borders, frame profiler probe, theme colour resolution).
 */
import type { FlatInstance, Rgba } from "../../../renderKernel/instanceTypes";
import { type GlClipBodySink, parseRgbaColor } from "../../runtime/timelineClipGlRenderer";
import { TICK_WINDOW_LAG_PX } from "../../runtime/tickWindow";
import type { CaptureBands } from "../../../../../features/capture/captureRange";
import type { TimelineKernelDomSync } from "./hostTypes";
import { resolveThemeColor } from "../../runtime/timelineCanvasStyle";

/** 把 `TimelineKernelDomSync` 的 getter 解析成本帧要用的元素（一次性）。 */
export function resolveDomSync(sync: TimelineKernelDomSync): {
    rulerContent: HTMLElement | null;
    trackListScroller: HTMLElement | null;
    playheadLine: HTMLElement | null;
    rulerPlayheadLine: HTMLElement | null;
    rulerPlayheadHead: HTMLElement | null;
    snapHighlightContent: HTMLElement | null;
    captureRangeContent: HTMLElement | null;
    captureRangeBands: HTMLElement | null;
    captureRangeHead: HTMLElement | null;
    captureBands: CaptureBands | null;
    ghostContent: HTMLElement | null;
    dropPreviewContent: HTMLElement | null;
    newTrackDropContent: HTMLElement | null;
} {
    return {
        rulerContent: sync.rulerContent?.() ?? null,
        trackListScroller: sync.trackListScroller?.() ?? null,
        playheadLine: sync.playheadLine?.() ?? null,
        rulerPlayheadLine: sync.rulerPlayheadLine?.() ?? null,
        rulerPlayheadHead: sync.rulerPlayheadHead?.() ?? null,
        snapHighlightContent: sync.snapHighlightContent?.() ?? null,
        captureRangeContent: sync.captureRangeContent?.() ?? null,
        captureRangeBands: sync.captureRangeBands?.() ?? null,
        captureRangeHead: sync.captureRangeHead?.() ?? null,
        captureBands: sync.captureBands?.() ?? null,
        ghostContent: sync.ghostContent?.() ?? null,
        dropPreviewContent: sync.dropPreviewContent?.() ?? null,
        newTrackDropContent: sync.newTrackDropContent?.() ?? null,
    };
}

/** 横向构建余量（CSS px）：滚动在此范围内不重建几何。 */
export const HORIZONTAL_MARGIN_PX = 512;

/** 竖直 overscan 行数：轨道窗口上下各多建若干行。 */
export const VERTICAL_OVERSCAN_ROWS = 2;

/** 自绘滚动条厚度（CSS px），与视图中的 thumb 容器一致。 */
export const SCROLLBAR_SIZE_PX = 8;

/**
 * 竖直缩放的"在途"兜底超时（毫秒）。
 *
 * 画布竖直缩放等待 React 行高落地后才补写轨道头位置（见 `verticalZoomInFlight`）。
 * 正常一个提交周期内就会落地；超时仅在宿主脱离 React（测试环境）或行高被外部改成
 * 别的值时兜底，避免镜像写入被永久跳过。
 */
export const VERTICAL_ZOOM_SETTLE_TIMEOUT_MS = 250;

/**
 * 水平滚动向 React 量化提交的步长（CSS px）。
 *
 * 与旧实现的 `REACT_SCROLL_STEP_PX` 取同一量级：步长越小，标尺越跟手，但 React
 * 重渲染越频繁。
 *
 * 【为什么不再就地写死 256】这个值同时是"刻度窗口必须吸收的滞后上界"：React 侧
 * 的 scrollLeft 最多落后内核真值一个步长，而标尺里"有哪些刻度"是按 React 的位置
 * 生成的。因此步长必须 ≤ 刻度窗口的缓冲（见 `tickWindow.tickWindowBufferPx`）。
 * 两处各自写死 256 时这个约束没有任何地方表达 —— 单独调大任一处都会让标尺在滚动
 * 或缩放后露出没有刻度的空白段。现在二者引用同一个常量，约束成为结构性的。
 */
export const SCROLL_COMMIT_STEP_PX = TICK_WINDOW_LAG_PX;

/** 键盘单步滚动量（CSS px）。 */
export const KEYBOARD_STEP_PX = 60;

/**
 * 细节层的 GL 块面接收器：**什么都不画**。
 *
 * 作用：`drawTimelineCanvas` 在收到 `glBodies` 时会跳过 Canvas2D 块面绘制，只画
 * 细节（旋钮 / 徽标 / 文字 / 淡变曲线 / 吸附三角）。内核的块面由 GL 层负责，
 * 因此这里传一个空实现，让细节层专注于细节——两层叠加后与旧实现逐像素等价。
 */
export const NOOP_GL_BODY_SINK: GlClipBodySink = {
    render: () => undefined,
};

/** 全局帧率探针的最小接口（`dev/frameProfiler` 通过 globalThis 挂载）。 */
export interface FrameProfilerLike {
    recordLayer(name: string, ms: number): void;
    recordCommit(ms: number): void;
}

/**
 * 构建轨道行分界线实例（相邻轨道之间的 1 物理像素横线）。
 *
 * 流程：从 `firstRow` 起逐行产出「行底边」横线，覆盖整行宽度。
 *
 * 特殊说明：
 * - 位置与左侧轨道头的行边框同源（行 i 的底边 = (i+1) × rowHeight），两侧
 *   行线必须在同一水平线上，否则左右两列看起来是错开的；
 * - 线宽按**物理像素**折算并吸附栅格（与网格线同一策略），否则分数 DPR 下
 *   会出现"有的行线粗、有的细"；
 * - 纵坐标用 `(row + 1) × rowHeight` 而不是累加，避免浮点误差逐行累积。
 *
 * @param args 构建参数（行窗口、行高、横向窗口、DPR、颜色）。
 * @returns 行分界线实例数组。
 */
export function buildRowBorderInstances(args: {
    readonly firstRow: number;
    readonly rowCount: number;
    readonly rowHeight: number;
    readonly windowLeftPx: number;
    readonly windowWidthPx: number;
    readonly dpr: number;
    readonly rgba: Rgba;
}): FlatInstance[] {
    const out: FlatInstance[] = [];
    const rowHeight = Math.max(1, args.rowHeight);
    const lineHeight = 1 / Math.max(1, args.dpr);
    for (let index = 0; index < args.rowCount; index += 1) {
        const bottomPx = (args.firstRow + index + 1) * rowHeight;
        out.push({
            x: args.windowLeftPx,
            y: Math.round(bottomPx * args.dpr) / args.dpr - lineHeight,
            w: args.windowWidthPx,
            h: lineHeight,
            rgba: args.rgba,
        });
    }
    return out;
}

/**
 * 读取全局帧率探针。
 *
 * 特殊说明：每帧读取而不是创建时缓存——探针可在运行时开关（localStorage + 按钮），
 * 缓存会让"中途开启"失效；未启用时只是一次属性查找。
 *
 * @returns 探针实例；未启用时为 undefined。
 */
export function readFrameProfiler(): FrameProfilerLike | undefined {
    return (globalThis as unknown as { __hfsFrameProfiler?: FrameProfilerLike }).__hfsFrameProfiler;
}

/**
 * 数值夹取。
 *
 * @param value 待夹取值。
 * @param min 下界。
 * @param max 上界。
 * @returns 夹取结果；`value` 非有限值时返回 `min`。
 */
export function clampNumber(value: number, min: number, max: number): number {
    if (!Number.isFinite(value)) return min;
    return Math.min(max, Math.max(min, value));
}

/** 已解析的主题色缓存（键 = CSS 颜色原值）。 */
export const themeRgbaCache = new Map<string, Rgba>();

/**
 * 用浏览器把任意 CSS 颜色归一化为 `rgb()/rgba()`。
 *
 * 特殊说明：借 `getComputedStyle` 而不是自己写解析器——CSS 颜色格式太多
 * （hex 3/4/6/8 位、`rgb()` 空格/逗号两种语法、颜色关键字、`color()` 函数），
 * 浏览器已经实现了全部规则且与主题变量的取值方式一致。
 *
 * @param css CSS 颜色字符串。
 * @returns 归一化后的字符串；浏览器不可用或解析失败时原样返回。
 */
export function normalizeCssColor(css: string): string {
    if (typeof document === "undefined") return css;
    const probe = document.createElement("span");
    probe.style.color = css;
    probe.style.display = "none";
    document.body.appendChild(probe);
    const computed = getComputedStyle(probe).color;
    probe.remove();
    return computed.length > 0 ? computed : css;
}

/**
 * 把主题变量解析为 RGBA（支持任意 CSS 颜色格式）。
 *
 * 【为什么不能直接用 parseRgbaColor】它只认 `rgb()/rgba()` 两种写法，其他格式
 * （hex / 颜色关键字）会被解析成**不透明洋红**——这是既有实现的故意设计，用来在
 * 真机上暴露"漏解析"。但自定义主题常用 hex 定义颜色，直接套用会让网格线、行分界线
 * 全部变成刺眼的洋红。这里先借浏览器归一化，再交给同一个解析器，并按值缓存
 * （`getComputedStyle` 会触发样式重算，不能进每帧路径）。
 *
 * @param name 主题变量名（如 `--qt-graph-grid-weak`）。
 * @param fallback 变量缺失时的回退值（必须是 `rgb()/rgba()` 写法）。
 * @returns RGBA 四元组。
 */
export function resolveThemeRgba(name: string, fallback: string): Rgba {
    const raw = resolveThemeColor(name, fallback);
    const cached = themeRgbaCache.get(raw);
    if (cached !== undefined) return cached;
    const parsed = parseRgbaColor(normalizeCssColor(raw));
    themeRgbaCache.set(raw, parsed);
    return parsed;
}
