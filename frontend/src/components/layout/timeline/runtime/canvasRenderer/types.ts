/**
 * Data shapes for the timeline clip detail canvas: per-clip input, frame args, and the
 * per-clip draw plan (`PreparedClip`) shared by preparation, batching and detail passes.
 */

import type { buildTimelineClipVisualStyle } from "../timelineCanvasStyle.js";
import type { GlClipBodySink } from "../timelineClipGlRenderer.js";
import type { ClipContentKind } from "../../../../../utils/clipContentKind";
import type { MidiPreviewIdentityKind } from "../../../../../features/midiEditor/previewIdentity";
import type { MidiNotePreview } from "../../../../../features/midiEditor/midiNotePreview";

/** One clip as the canvas renderer receives it (content coordinates, CSS px). */
export interface TimelineCanvasClip {
    id: string;
    trackId: string;
    leftPx: number;
    topPx: number;
    widthPx: number;
    heightPx: number;
    headerHeightPx: number;
    fadeInPx: number;
    hostFades?: import("../../../../../types/api").HostFadeMetadata;
    fadeOutPx: number;
    fadeInShape: number;
    fadeOutShape: number;
    fadeInDir: number;
    fadeOutDir: number;
    selected: boolean;
    /** 是否绘制悬停提示环（见模型侧 `hovered` 的说明）。 */
    hovered?: boolean;
    muted: boolean;
    gain: number;
    playbackRate: number;
    groupId?: string;
    name: string;
    isMidiClip?: boolean;
    contentKind?: ClipContentKind;
    /**
     * 该 clip 是**无源占位**：没有可画的音频源。
     *
     * 模型侧由 `needsAudioPlaceholder` 判定（`source_path` 缺失且没有 MIDI
     * 音符）。插件里是"等宿主音频"，独立 App 里是"媒体源缺失"；绘制端只画
     * 语言无关的斜纹底，本地化文案在 DOM 侧，与 `muteBadgeLabel: "M"` 同一约定。
     */
    audioPlaceholder?: boolean;
    trackColor?: string;
    isRenaming?: boolean;
    /** 吸附偏移（像素，相对 Clip 左缘）—— 左下角 ◣ 标记。 */
    snapOffsetPx?: number;
    /** 前导重叠区宽度（像素，从左缘起算）。>0 时上 clip 在该区域半透。 */
    leadingOverlapPx?: number;
    hasOverlap?: boolean;
    /** header 被任何前序同轨 Clip 遮挡的宽度（像素，从左缘起算）。 */
    coveredUntilPx?: number;
    /** header 尾部被后序同轨 Clip 覆盖的宽度（clip 内相对坐标）。 */
    trailingHeaderOverlapPx?: number;
    /** 静音检测预览区段（像素，相对 clip 左缘）：半透明红色覆盖。 */
    silenceSpansPx?: Array<{ leftPx: number; widthPx: number }>;
    /** 多 Take lane 分界线的 y 偏移（相对 body 顶部，CSS px）。 */
    takeLaneSeparatorOffsetsPx?: number[];
    /**
     * MIDI / 音高参考块的音高折线点（相对 clip 左缘 / body 顶部，CSS px）。
     *
     * `y = NaN` 表示**断点**（该处无音符）：绘制端在此抬起画笔起新子
     * 路径，否则音符间的静音会被连成一条不存在的斜线。
     */
    midiPitchCurvePx?: Array<{ x: number; y: number }>;
    /** 预览身份（I28）：决定 header 是否挂 MIDI 身份 chip。 */
    previewIdentityKind?: MidiPreviewIdentityKind;
    /** 监听开（preview.enabled）：chip 右上角的小圆点。 */
    midiPreviewEnabled?: boolean;
    /** 音符预览（块或密度带）；与参数编辑器同一份几何。 */
    midiNotePreviewPx?: MidiNotePreview;
    /** 展开全部 Take 时，每条 MIDI Take 在 lane 内的预览。 */
    midiTakePreviewLanes?: Array<{
        /** 这条 lane 属于哪条 Take。 */
        takeId: string;
        topPx: number;
        heightPx: number;
        inactive: boolean;
        notePreview?: MidiNotePreview;
        pitchCurvePx?: Array<{ x: number; y: number }>;
        pitchStroke?: string;
        /** 这条 lane 自己的回绕 / 媒体边界标记（相对 clip 左缘）。 */
        loopMarkersPx?: number[];
    }>;
    /**
     * 头部事实读数（音域 · 音符数，F-5）。
     *
     * 模型侧按**当前宽度**决定好字符串（§8.3 的 120 / 200 两档），绘制端
     * 只负责量宽度、排版、落笔 —— 它不该再判断一次「这个宽度显示什么」。
     */
    midiFactsLabel?: string;
    /** 音高折线的描边色（缺省走 clip 调色板回退色）。 */
    midiPitchStroke?: string;
    /**
     * Loop 回绕 / 媒体边界 "▽" 标记的 x 偏移（相对 clip 左缘，CSS px）。
     *
     * 已由模型侧按统一 axis 投影——绘制端拿不到 pxPerSec，不得自行换算。
     */
    midiLoopMarkerOffsetsPx?: number[];
}

/** Frame-level arguments of `drawTimelineCanvas`. */
export interface DrawTimelineCanvasArgs {
    width: number;
    height: number;
    clips: TimelineCanvasClip[];
    /** 轨道横向分界线（延伸到工程末尾之后）。 */
    rowGuides?: {
        startTrackIndex: number;
        rowCount: number;
        rowHeight: number;
        /** 轨道内容底部边界；与网格使用同一个 trackGridHeight。 */
        contentBottomPx?: number;
    };
    /** 当前视口水平/竖直偏移（内容坐标），供分界线横跨可见区域。 */
    viewportLeft?: number;
    viewportTopPx?: number;
    fontFamily?: string;
    activeGroupIds?: Set<string>;
    disabledGroupIds?: string[];
    /** 主题模式（React 侧显式传入，切换时驱动画布同帧重绘） */
    darkMode?: boolean;
    /**
     * GL 块面渲染器（P3，dev 开关控制）。
     *
     * 提供时，clip 的**主体块面**（header / body / 前导重叠区 / 分隔线 /
     * 分隔缝 / 描边）改由它实例化绘制，本函数只画 body 级细节（淡变 / 吸附
     * 三角）。header 内容由 `timelineClipHeaderRenderer` 的视口层另行绘制。
     * 不提供时全部走 Canvas2D 合批路径。
     *
     * 编组激活的 clip 会自动退回 Canvas2D：它的外圈描边伸出矩形 2px，
     * 超出 GL 渲染器的单矩形模型。
     */
    glBodies?: GlClipBodySink | null;
    /**
     * 编组激活时**只画描边、不画块面**（供「细节层位于波形之上」的调用方使用）。
     *
     * 【为什么需要】编组激活的 clip 默认会退回 Canvas2D 画整块（块面 + 深金外圈
     * 描边），因为外圈描边伸出矩形 2px、超出 GL 渲染器的单矩形模型。旧实现的
     * 块面画布在波形**之下**，所以块面不会遮住波形；渲染内核的细节层在波形
     * **之上**，若照旧画块面就会把该 clip 的波形盖掉。
     *
     * 置 true 时：块面仍由 GL 承担（`useGl` 不再被编组激活否决），Canvas2D 只补
     * 那一圈描边——视觉与旧实现等价（描边只在 clip 边缘，不与波形重叠）。
     *
     * @default false
     */
    groupOutlineOverGl?: boolean;
    /**
     * 视口左上角的**内容坐标**（CSS 像素）。
     *
     * Canvas2D 路径靠 `ctx.translate` 实现，GL 路径没有这个变换，必须
     * 显式给出。仅在传了 `glBodies` 时使用；为兼容既有调用方可选，缺省 0。
     */
    originXPx?: number;
    originYPx?: number;
}

/** 一个待填充/描边的矩形（每角独立半径）。 */
export interface RectOp {
    x: number;
    y: number;
    w: number;
    h: number;
    /** 四角半径 [左上, 右上, 右下, 左下]（CSS 像素）。 */
    radii: [number, number, number, number];
}
export interface FillOp extends RectOp {
    style: string;
    alpha: number;
}
export interface StrokeOp extends RectOp {
    style: string;
    lineWidth: number;
}

export type ClipStyle = ReturnType<typeof buildTimelineClipVisualStyle>;

/** 一个 clip 的绘制计划：几何 + 样式 + 合批所需的矩形清单。 */
export interface PreparedClip {
    clip: TimelineCanvasClip;
    style: ClipStyle;
    left: number;
    top: number;
    width: number;
    height: number;
    headerHeight: number;
    bodyTop: number;
    bodyHeight: number;
    radius: number;
    leadingOverlapPx: number;
    coveredUntilPx: number;
    trailingHeaderOverlapPx: number;
    isGroupActive: boolean;
    isGroupDisabled: boolean;
    /** 右缘是否紧贴下一个同轨 clip（需要画分隔缝）。 */
    hasSeam: boolean;
    /**
     * 是否交给 GL 绘制块面。
     *
     * 编组激活的 clip **不走 GL**：它的外圈描边伸出矩形 2px，会与邻居
     * 重叠着色，超出 GL 渲染器的单矩形模型，故退回 Canvas2D 路径
     * （数量受选中/编组限制，通常很少）。
     */
    useGl: boolean;
    fills: FillOp[];
    strokes: StrokeOp[];
    /** true = 本 clip 会遮挡批次内已有的 clip，入队前必须提交当前批次。 */
    barrier: boolean;
}
