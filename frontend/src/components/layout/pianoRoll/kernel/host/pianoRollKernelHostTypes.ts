/**
 * Piano-roll kernel host: public contract types.
 * The construction args, DOM sync getters, and the handle returned by
 * `createPianoRollKernelHost` (re-exported from `pianoRollKernelHost.ts`).
 */

import type { TimelineAxis } from "../../../renderKernel/timelineAxis";
import type { ParamBlockSeamGeometry } from "../../paramBlockSeam";
import type { LiveGridView } from "../scene/gridView";
import type { PianoRollScrollbarGeometries } from "../scroll/scrollbarSpec";
import type { GlyphSurface } from "./glyphSurface";
import type {
    PianoRollKernelData,
    PianoRollGridSpec,
    PianoRollParamBlockSpec,
} from "./pianoRollKernelData";

/**
 * 宿主需要跟随视口的 DOM（阶段 1：标尺内容层与背景网格）。
 *
 * 【为什么全部是 getter 而不是元素本身】这些元素可能在**宿主创建之后**才挂载
 * （标尺随视图出现、面板被停靠重排后重建 DOM）。若在构造时按值捕获，宿主会永久
 * 持有一个 `null` 或已脱离文档的节点，对应的写入（平移、播放头线、播放头三角）
 * 从此静默失效 —— 表现为"播放头线跟着走、三角却停在原地"这类只差一半的症状。
 * 与 `horizontalOffsetPx` 同一约定：运行时可能变化的东西一律经 getter 现读。
 */
export interface PianoRollKernelDomSync {
    /** 标尺内容层：按绘制坐标反向平移。 */
    readonly rulerContent?: () => HTMLElement | null;
    /**
     * 标尺上的播放头竖线与三角头。
     *
     * 【为什么由内核写，而不是面板自己写】标尺线在**内容坐标**里，而内容坐标 ↔
     * 屏幕坐标的换算依赖当前缩放与滚动；主体播放头由 GL 用**内核视口**绘制。
     * 只要两者取自不同的来源（面板的 React 状态 vs 内核真值），就会出现
     * `播放头秒数 × 缩放差` 的水平分离 —— 缩放越大、播放头越靠后越明显。
     * 面板宽度变化（停靠、拉宽）会让内核按新视口重新钳制缩放，这正是分离最容易
     * 被看见的时机。把这两条线收进内核的同一次帧提交，与 GL 播放头同源同帧，
     * 分离在结构上就不可能发生。
     */
    readonly rulerPlayheadLine?: () => HTMLElement | null;
    readonly rulerPlayheadHead?: () => HTMLElement | null;
    /**
     * 标尺上的**捕获区间带**（插件形态录制时的高亮条）。
     *
     * 【为什么由内核写】与播放头线同一理由，且更强：这条带子的位置每秒变十几次，
     * 而它的参照物（标尺刻度）是内核按绘制坐标平移的。任何"第二个时钟"都会让它
     * 与刻度分离 —— 用户报障里那句"伪影像是和参数编辑器标尺完全分离了一样"就是它。
     */
    /**
     * 捕获带的**容器**：内核按段数池化增删子元素（见 `syncCaptureBands`）。
     *
     * 【为什么是容器而不是单个元素】捕获可以是多段（用户跳播再继续录），而并集会把
     * 中间没录到的部分也画成"已录"。段数由后端给，元素由内核管。
     */
    readonly captureBands?: () => HTMLElement | null;
    /** 背景网格层：经 `gridRedrawBridge` 重绘（自行判定是否真的重画）。 */
    readonly gridLayer?: () => HTMLElement | null;
}

/** 宿主构造参数。 */
export interface PianoRollKernelHostArgs {
    /** 宿主容器（尺寸来源；`ResizeObserver` 目标）。 */
    readonly container: HTMLElement;
    /** 水平滚动条 thumb。 */
    readonly hScrollbarThumb: HTMLElement;
    /** 竖直滚动条 thumb。 */
    readonly vScrollbarThumb: HTMLElement;
    /**
     * 水平滚动条**轨道**（thumb 的父元素）。
     *
     * 【为什么需要】自绘滚动条隐藏了原生滚动条，拖动 thumb 之外还必须补上
     * 「点击轨道空白翻页」——旧实现由浏览器按平台默认提供，自绘后必须自己实现，
     * 否则用户失去除拖 thumb 与滚轮之外的第三种定位手段。
     */
    readonly hScrollbarTrack?: HTMLElement;
    /** 竖直滚动条轨道。 */
    readonly vScrollbarTrack?: HTMLElement;
    /** 数据镜像读取（每帧调用；面板每次 render 更新字段）。 */
    readonly data: () => PianoRollKernelData;
    /** 初始水平缩放（每秒像素数）。缩放真值仍在面板，见文件头。 */
    readonly initialPxPerSec: number;
    /**
     * GL 场景层画布（阶段 2）。缺省 / 传 null 时只用 Canvas2D 路径。
     *
     * 特殊说明：宿主**不**创建画布，只接收面板已经渲染好的 `<canvas>`。画布的
     * 可见性、层级（z-index）与是否挂载由 React 侧决定——宿主只负责在里面画。
     */
    readonly glCanvas?: HTMLCanvasElement | null;
    /**
     * 键盘轴 GL 画布（阶段 2，Task 4）。缺省 / null 时不画键盘。
     *
     * 【为什么需要**第二块**画布】键盘位于左侧轴列，DOM 上是主画布的**兄弟**
     * 元素（固定 56px 宽、不随横向滚动移动），而主 GL 画布在 sticky 视口层内、
     * 宽度等于视口宽。把键盘画在主画布上会跟着 sticky 层一起被裁切，位置也对不上。
     * 因此键盘单独一块画布，几何坐标即"轴列视口坐标"，与 Canvas2D 的布局一一对应。
     */
    readonly glAxisCanvas?: HTMLCanvasElement | null;
    /**
     * 动态叠加层 GL 画布（阶段 2，Task 6）：播放头与选区。
     *
     * 【为什么必须是**独立的、位于曲线之上的**画布】播放帧只改播放头位置。曲线留在
     * Canvas2D 细节层（阶段 2 不迁移曲线），若播放头也画在 Curve 画布上，每帧都得
     * 重绘整张画布（含曲线）——那正是阶段 2 要消除的开销。把播放头放到**曲线上方的
     * 独立 GL 画布**后：曲线画布只在内容/滚动/缩放变化时重绘，播放帧只清一块空画布
     * + 提交 1 个实例。
     *
     * 层序：GL 静态层（网格/键盘/轴文字）→ Canvas2D 曲线层 → 本层（播放头/选区）。
     */
    readonly glOverlayCanvas?: HTMLCanvasElement | null;
    /**
     * 键盘轴宽度（CSS px）。缺省用 `AXIS_W` 的值（56）。
     *
     * 特殊说明：由调用方注入而不是在此硬编码——轴宽是**布局**常量，属于面板；
     * 宿主硬编码会在轴宽调整时悄悄画错宽度。
     */
    readonly axisWidthPx?: number;
    /**
     * 是否启用 GL 场景层。缺省 `false`（**不传就退化为纯滚动内核**）。
     *
     * 特殊说明 1：这是**运行时入参**而不是模块常量，便于测试两种路径而不必重新
     * 导入模块（模块级常量在 dev 下还会被 HMR 缓存）。
     *
     * 特殊说明 2：生产调用方（`PianoRollPanel`）现在**恒传 `true`**——GL 已接管
     * 网格 / 键盘 / 轴文字 / 播放头 / 曲线，面板侧的 `skip*` 也恒为 true，因此
     * "不开 GL"在生产上已不是一种可用的组合（见设计文档 §2.4）。保留该入参是为了
     * 让本文件仍可被单测以 `false` 覆盖纯滚动路径。
     */
    readonly glSceneEnabled?: boolean;
    /** 测试注入口：按画布上下文创建独立字形表面。 */
    readonly glyphSurfaceFactory?: (gl: WebGL2RenderingContext, dpr: number) => GlyphSurface | null;
    /**
     * 水平同步偏移（CSS px）：内容层相对绘制区原点的右移量，缺省 0。
     *
     * 【为什么必须注入】「同步时间轴视图」开启时，参数编辑器的绘制区比轨道区窄
     * （少一个「轨道头 − 键盘列」的宽度差），内容必须整体右移一个偏移量，两边网格线
     * 才能在屏幕上对齐。偏移是**纯投影量**：它只改变内容画在屏幕上的位置，不改变
     * 可滚范围——内核的**原生**水平域恒为 `[0, 内容宽]`，与轨道视图逐值相等。
     *
     * 【为什么偏移不进可滚范围（关键不变量）】同步模式下两个面板共享同一个水平位置，
     * 该位置就是轨道视图的原生 `scrollLeft`。若把偏移做进参数编辑器的可滚范围
     * （曾经的 `[0, 内容宽 + 偏移]`），它就会比轨道视图多出一段「只有自己能滚」的
     * 空白：滚到最右时轨道视图停在工程宽度处（工程结尾落在轨道区左缘），参数编辑器
     * 却能再滚一个偏移量（工程结尾落到轨道区左缘以左），两个面板从此不再对齐——用户
     * 看到的就是「工程结尾右侧的额外空白长度不同」。
     *
     * 内核的位置字段恒被钳到 `[0, max]`（无法表示负值），因此内核持有的是**原生
     * 坐标**（域 `[0, 内容宽]`），偏移在本文件的两个边界各换算一次：
     * - 产出投影 / 读视口时：`drawing = native − offset`（域 `[−偏移, 内容宽 − 偏移]`）；
     * - 外部按绘制坐标写入时：`native = drawing + offset`。
     *
     * 偏移为 0（未开启同步）时两个坐标系重合，行为与既有调用方完全一致。
     */
    readonly horizontalOffsetPx?: () => number;
    /** 需要跟随视口的外部 DOM。 */
    readonly sync?: PianoRollKernelDomSync;
    /**
     * 帧提交回调：宿主每帧把当前投影交回面板。
     *
     * 阶段 1 的绘制（画布 / 波形总线 / 播放头 DOM）仍全部由面板实现，因此这里传
     * `axis` 而不是让宿主自己画——保持绘制逻辑单一来源，Phase 2 再逐步收进内核。
     */
    readonly onFrame?: (axis: TimelineAxis) => void;
    /** 水平滚动位置的量化提交（跨步长才回调）。 */
    readonly onScrollLeftCommit?: (scrollLeftPx: number) => void;
    /**
     * 水平滚动位置的**逐帧**回报（绘制坐标）。
     *
     * 【为什么必须与 `onScrollLeftCommit` 分开】后者按 `SCROLL_COMMIT_STEP_PX`
     *（256px）量化，只为把标尺的刻度范围提交给 React；而"推给共享视口"经不起这个
     * 精度 —— 时间轴侧早在 `syncScrollLeftFrame` 的注释里记下实测：拖 480px 时
     * 只有 2 步、单次跳 260px，表现为"先不动、然后突然跳一大段"。
     *
     * 【为什么必须有这条通道】本面板此前**只有**量化回报，于是共享视口只在少数
     * 显式入口（拖 thumb / 滚轮分支 / 缩放落地）被写入；而**自动滚屏、播放跟随**等
     * 直接写内核的路径推不出去 —— 启用"同步到时间轴"时表现为"参数编辑器滚动了、
     * 时间轴滞后"（反向正常，因为时间轴有专门的逐帧通道）。
     *
     * 特殊说明：每帧都可能触发；实现必须只做赋值 + 广播（不进 React），与时间轴
     * 的 `syncScrollLeftFrame` 同一约定。
     *
     * @param scrollLeftPx 当前水平位置（绘制坐标）。
     */
    readonly onScrollLeftFrame?: (scrollLeftPx: number) => void;
    /**
     * **用户手势**改变了水平滚动位置（绘制坐标）。
     *
     * 【为什么必须与 `onScrollLeftCommit` 分开】宿主每帧把真值写回原生 scroller
     * （镜像），这会触发 `scroll` 事件。面板若在该事件里把位置推给共享视口，就会把
     * 宿主的**自身回写**误当成用户滚动；若不推送，则**滚动条拖拽 / 轨道翻页**这类
     * 真实手势又会漏掉同步。
     *
     * 两者无法靠比较数值区分（拖拽后的镜像回写与用户原生滚动值相同），因此由
     * **来源**区分：只有宿主自己解析出的用户手势（拖 thumb、点轨道翻页）走本回调。
     * 面板据此推送共享视口，而不必依赖 `scroll` 事件。
     *
     * @param drawingScrollLeft 新的水平位置（绘制坐标）。
     */
    readonly onUserScrollLeft?: (drawingScrollLeft: number) => void;
    /**
     * **竖向**滚动由内核改变时通知面板（含用户手势与键盘翻页）。
     *
     * 【为什么竖向要单独开一条通道】横向有 `onFrame` 逐帧回报（面板据此更新
     * `scrollLeftRef` 并重绘），竖向却**没有**：`axis.scrollTopPx` 只喂给
     * `applyScrollLayers` 之外的地方。于是面板持有的值域视口（`pitchViewRef` /
     * `paramViewsRef`）在竖向滚动期间只能靠原生 `scroll` 事件 + 反向回写来"猜"，
     * 而那条路正是镜像回声的来源（内核刚写下的位置被滞后读回并覆盖回去）。
     *
     * 本回调把内核的竖向真值直接交给面板，面板据此**正向**刷新自己的视口 ref。
     * 回声因此不再承担任何职责，可以在面板侧被安全忽略。
     *
     * 特殊说明：每帧都可能触发；实现必须只做赋值（不进 React），与
     * `onScrollLeftFrame` 同一约定。
     *
     * @param scrollTopPx 内核竖向真值（CSS px，0..1600）。
     */
    readonly onScrollTopFrame?: (scrollTopPx: number) => void;
    /** 帧调度注入（默认 rAF；测试注入手动实现）。 */
    readonly requestFrame?: (callback: FrameRequestCallback) => number;
    /** 取消帧注入。 */
    readonly cancelFrame?: (handle: number) => void;
}

/** 宿主句柄。 */
export interface PianoRollKernelHost {
    /** 请求水平滚动（自动滚屏 / 时间轴同步）。钳制由内核完成。 */
    setScrollLeft(px: number): void;
    /** 请求竖向滚动（像素域，0..1600）。钳制由内核完成。 */
    setScrollTop(px: number): void;
    /**
     * 一次性提交水平滚动与缩放。
     *
     * 特殊说明：两个字段必须一次提交，否则会出现「用旧上限钳制新缩放」的中间态。
     */
    setViewport(next: { pxPerSec?: number; scrollLeft?: number }): void;
    /** 更新水平缩放（内容宽度随之变化，内部按新边界钳制滚动）。 */
    setPxPerSec(pxPerSec: number): void;
    /** 读取当前视口真值。 */
    getViewport(): {
        scrollLeft: number;
        scrollTop: number;
        pxPerSec: number;
        viewportWidth: number;
        viewportHeight: number;
    };
    /** 读取当前投影（供面板绘制与波形图层复用）。 */
    getAxis(): TimelineAxis;
    /** 读取当前值域中心（由内核像素位置换算）。 */
    getValueCenter(): number;
    /** 写入值域中心（换算为内核像素位置后提交）。 */
    setValueCenter(center: number): void;
    /** 读取两条滚动条的几何（供面板绘制 / 调试）。 */
    getScrollbarGeometries(): PianoRollScrollbarGeometries;
    /** 读取本帧块几何（与画面同源）；参数块选择模式做命中时使用。 */
    getParamBlockHitRects(): ReadonlyArray<{
        readonly id: string;
        readonly startSec: number;
        readonly endSec: number;
        readonly topPx: number;
        readonly heightPx: number;
        /** 与像素同源的代表值（live 曲线主簇中心）。 */
        readonly averageValue: number;
        /** 块是否被完整选中 / 悬停。 */
        readonly selected?: boolean;
        readonly hovered?: boolean;
        /** 与像素同源的块中心 y（CSS px，视口坐标）。 */
        readonly centerYPx: number;
    }>;
    /**
     * Seam geometry of this frame. Built from the same block rects and axis as the
     * scene, so hover, hit tests and drawing cannot drift apart.
     */
    getParamBlockSeamLayouts(): readonly ParamBlockSeamGeometry[];
    /** Set the hovered seam for a light redraw (no React spec rebuild). */
    setHoveredSeamKey(key: string | null): void;
    /**
     * 按当前外部边界重新钳制两轴位置。
     *
     * 特殊说明：钳制只在写入时发生，因此**同步偏移变化**（开启 / 关闭同步、布局位移）
     * 会改变水平上限，宿主必须被显式告知才能把已提交位置收回新边界内。尺寸变化由
     * 宿主自己的 `ResizeObserver` 处理，无需调用方关心。
     */
    reclamp(): void;
    /**
     * 读取 GL 场景层的运行状态（供面板提示与浏览器验证使用）。
     *
     * 【为什么放进公开句柄】GL 失败时**不抛错**（只把句柄置空），面板外观不一定
     * 立刻可辨（曲线等图层本就归 GL，网格则整片消失）。于是"GL 到底有没有生效"
     * 必须能读到明确状态，否则验证会误把"GL 未生效"当成"GL 正常"。
     *
     * @returns `active` 表示 GL 已建好并在绘制；
     *          `failureReason` 在尝试启用但失败时给出原因（未启用时为 null）；
     *          `gridInstanceCount` 是当前上传的几何实例数（0 = 没有网格）。
     */
    getGlStatus(): {
        readonly active: boolean;
        readonly failureReason: string | null;
        readonly gridInstanceCount: number;
        /** 键盘层已上传的实例数（仅 pitch 参数非零）。 */
        readonly keyboardInstanceCount: number;
        /**
         * 当前用于 GL 几何的网格输入快照（诊断用）。
         *
         * 【为什么暴露它】两条渲染路径必须几何一致，而"不一致"只体现在像素上、
         * 极难归因。有了这份快照，浏览器验证可以直接复算构建器的输出并与像素
         * 对照，而不必从像素反推 view（那条路会引入大量猜测）。
         */
        readonly gridSpec: PianoRollGridSpec | null;
        readonly paramBlockCount: number;
        readonly paramBlockSpecBlocks: number;
        readonly paramBlockSpec: PianoRollParamBlockSpec | null;
        /**
         * 本帧**实际用于几何**的实时视口（`gridSpec` + 内核真值解析后的结果）。
         *
         * 【为什么与 `gridSpec` 并列暴露】`gridSpec` 是面板写下的 render 期快照，
         * 而几何用的是解析后的实时值；竖向滚动 / 竖向缩放会让两者分叉，且分叉只
         * 体现在像素上。暴露解析结果后，验证可以直接断言"几何用的是实时 span /
         * 实时 center"，不必从像素反推（曾出现"缩放出空白带"这类问题）。
         */
        readonly liveView: LiveGridView | null;
    };
    /** 标脏：请求下一帧提交（完整失效：场景 / 键盘 / 曲线 / 叠加层都会重绘）。 */
    invalidate(): void;
    /**
     * **播放头专用**标脏：只重绘动态叠加层，跳过网格 / 键盘 / 曲线层。
     *
     * 【为什么需要】播放头每帧前进时，曲线的**几何完全不变** —— 它是视口坐标，
     * 而视口没动。原实现里 `onFrame` 每帧调 `invalidate()`，于是每个播放帧都要
     * 重建全部曲线几何：本文件自己的文档块实测抽稀后仍有约 20 万顶点 / 3 MB，
     * 约 3 ms/帧 —— 播放期间纯属浪费，还会持续制造 GC 压力。
     *
     * 【与 `invalidate()` 的关系】两者走**同一条** `draw()`；区别只是本方法把
     * "本帧只需叠加层"告诉绘制路径，让它跳过不需要重绘的图层。这与
     * `timelineKernelHost` 的 `invalidatePlayhead()` 是同一套做法（那边注释写的
     * "几何重建是 60fps 不可承受的成本"正是这里的同一笔账）。
     *
     * 【前提】调用方必须保证**视口与数据都没变** —— 滚动、缩放、尺寸变化、dpr
     * 变化、曲线数据变化都必须走 `invalidate()`（它们都会重建几何）。尺寸 / dpr
     * 变化由本文件内部的订阅走完整失效，不经过本方法。
     */
    invalidatePlayhead(): void;
    /**
     * **立即**提交一帧（不等待下一帧；未标脏时不做任何事）。
     *
     * 【为什么需要：DOM / Canvas2D 与 GL 必须落在同一个任务里】
     * 默认的 `invalidate` 把绘制交给 rAF 合并。但面板的输入路径（缩放落地、共享视口
     * 应用、值域平移/缩放）会在事件任务里**同步**写下 DOM / Canvas2D，此时若 GL 侧
     * 等下一帧，同一份视口就会被两套图层分帧呈现：曲线 / 原始音高线 / 播放头比同屏的
     * 标尺、网格、主画布慢一拍到几帧（用户报告"这些线迟缓几帧渲染"）。
     *
     * 实测（Chrome，参数编辑器内滚轮缩小）：面板 t=6384 写 DOM/Canvas2D，GL t=6446 才用
     * 同一个 scrollLeft 重绘。改为本方法后两者同任务提交。
     *
     * 特殊说明：本方法走的是**同一条** `draw()`（唯一绘制路径），并取消已排队的那一帧
     * ——不会重复绘制，也不会漏掉绘制内的新标脏。
     */
    paintNow(): void;
    /** 释放全部资源（帧循环、滚动订阅、尺寸观察）。重复调用安全。 */
    dispose(): void;
}
