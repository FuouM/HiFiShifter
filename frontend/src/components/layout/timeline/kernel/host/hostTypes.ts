/**
 * Timeline kernel host · public data/handle types: the data mirror, DOM sync getters,
 * construction args, drag modifier snapshot, and the host handle.
 */
import type { CaptureBands } from "../../../../../features/capture/captureRange";
import type { ClipInfo, TrackInfo } from "../../../../../features/session/sessionTypes";
import type { Keybinding } from "../../../../../features/keybindings/types";
import type { TimelineAxis } from "../../../renderKernel/timelineAxis";
import type { TimelineKernelInteractions } from "./hostInteractions";
import type { buildTimelineTicks } from "../../runtime/buildTimelineTicks";

/** `buildTimelineTicks` 的入参类型（用于让数据镜像的字段类型自动对齐）。 */
export type BuildTicksArgs = Parameters<typeof buildTimelineTicks>[0];

/** 宿主渲染所需的数据镜像（由 React 外壳提供，每次 render 更新）。 */
export interface TimelineKernelData {
    readonly tracks: readonly TrackInfo[];
    readonly clips: readonly ClipInfo[];
    /** 工程总时长（秒）。 */
    readonly projectSec: number;
    readonly darkMode: boolean;
    readonly bpm: number;
    readonly beatsPerBar: number;
    readonly grid: BuildTicksArgs["grid"];
    readonly primaryTimeUnit: BuildTicksArgs["primaryUnit"];
    readonly secondaryTimeUnit: BuildTicksArgs["secondaryUnit"];
    readonly minLabelSpacingPx: number;
    /**
     * 用户配置的最小弱网格线像素间距。
     *
     * 必须与 DOM 标尺同源：它参与 `resolveGridLineSpacing` 的预算，内核漏传时
     * GL 网格会按默认值 8 取步长，与标尺的档位分叉（网格线与标尺刻度错位）。
     */
    readonly minGridSpacingPx: number;
    /**
     * Swing 强度（0-100），作用于弱网格线的奇数格。
     *
     * 同上：内核漏传时 GL 网格不 swing，而标尺刻度按 swing 后的位置排布 ——
     * 两者在 swing > 0 时整体错开最多半步。
     */
    readonly swingPercent: number;
    readonly tempoMap: BuildTicksArgs["tempoMap"];
    /**
     * 单条轨道高度（CSS px）。
     *
     * 必须与左侧轨道头同源（`constants.ts` 的 rowHeight 状态）：内核独立取值会让
     * 左右两列的行错位——轨道头第 N 行与轨道区第 N 行不在同一水平线上。
     */
    readonly rowHeight: number;
    /** 播放头位置（工程秒），由内核在 rAF 内读取。 */
    readonly playheadSec: number;
    /**
     * 滚轮手势相关的键位绑定（与旧实现同一套 keybinding 体系）。
     *
     * 滚轮语义完全由绑定决定，不能写死修饰键：时间轴默认「无修饰键滚轮 =
     * 水平缩放」（`modifier.horizontalZoom` 是 none-binding，在无修饰键时命中）、
     * Shift = 水平滚动、Alt = 垂直滚动；悬停自绘滚动条时滚轮只作用于该轴，
     * 按住 `modifier.scrollbarZoom`（默认 Alt）改为该轴缩放。用户可在
     * 键位设置里改绑（触摸板 / REAPER / Vegas 预设各不相同），写死会让
     * 「滚轮缩放 / 滚动」在非默认预设下全部失效。
     */
    readonly keybindings: {
        readonly horizontalZoom: Keybinding | null;
        readonly verticalZoom: Keybinding | null;
        readonly scrollHorizontal: Keybinding | null;
        readonly scrollVertical: Keybinding | null;
        readonly scrollbarZoom: Keybinding | null;
        /**
         * 淡变形状循环（`modifier.fadeShapeCycleClick`）。
         *
         * 修饰键 + 单击包络线 = 循环切换形状并重置曲率；拖动超过阈值仍是改长度。
         */
        readonly fadeShapeCycle: Keybinding | null;
        /**
         * 多选切换（`modifier.clipMultiSelectToggle`，默认 Ctrl / macOS ⌘）。
         *
         * 与旧实现 `TrackLane` / `ClipItem` 同一套绑定：写死 Ctrl/⌘ 会让用户改绑后
         * 内核与旧实现行为分叉（键盘上按什么，时间轴上就得是什么）。
         */
        readonly clipMultiSelectToggle: Keybinding | null;
        /**
         * 范围选择（`modifier.clipRangeSelect`，默认 Shift）。
         *
         * 修饰键 + 单击 = 从锚点 clip 到目标 clip 的范围选择（旧实现
         * `selectClipRangeByRect`）。
         */
        readonly clipRangeSelect: Keybinding | null;
        /**
         * 音频块范围 → 参数编辑器选区（`modifier.clipRangeToParamSelection`，
         * 默认 Alt）。
         *
         * 修饰键 + **右键单击** clip = 把该块范围并入参数编辑器选区；若该块范围已被
         * 完整覆盖则挖掉（同一个块再右键一次回到原状）。实际改选动作由
         * `PianoRollPanel` 执行，本内核只负责判定修饰键，并把
         * `mode: "toggle"` 随 `onClipParamSelectionGesture` 的第二个参数传出去。
         *
         * 【为什么是右键单击】左键双击 clip 主体已被移除：它极易与「选中 clip」的
         * 多次点击误触混淆，且会顺带把复制/剪切的焦点切到参数编辑器侧，干扰 clip 的
         * 复制/剪切。Ctrl 在时间轴上属于多选切换、Shift 属于范围选择，而 Alt 在
         * **点击**层面是空的（它的绑定都是拖拽：slip / stretch / 淡变曲率），因此
         * 不与任何既有手势冲突。
         */
        readonly clipRangeToParamSelection: Keybinding | null;
        /** 框选模式循环（`selection.cycleMarqueeMode`）。 */
        readonly cycleMarqueeMode: Keybinding | null;
        /**
         * 拉伸（`modifier.clipStretch`，默认 Alt）。
         *
         * **只为悬停光标**服务：按住它悬停在边缘 = 拉伸，光标应变 `col-resize`
         * （旧实现 `ClipEdgeHandles` 的 `cursor: altPressed ? "col-resize" : "ew-resize"`）。
         * 手势本身的模式判定在面板侧（按下时定死），内核不重复实现。
         */
        readonly clipStretch: Keybinding | null;
        /**
         * 淡变曲率拖拽（`modifier.fadeCurvatureDrag`，默认 Alt）。
         *
         * 同样只为悬停光标：按住它悬停在包络线上 = 调曲率，光标应为 `move`。
         */
        readonly fadeCurvatureDrag: Keybinding | null;
    };
    /** 水平缩放是否以播放头为锚点（`playheadZoomEnabled`）。 */
    readonly playheadZoomEnabled: boolean;
    /** 初始水平缩放（CSS px/秒）：仅用于首次创建滚动内核。 */
    readonly initialPxPerSec: number;
    /**
     * **被选中的全部 Clip**（唯一真值，来自 `session.clipSelection.ids`）。
     *
     * 【为什么不再用 "selectedClipId || multiSelectedClipIds"】那是两个真值加一个
     * "或"：Ctrl 框选把 multi 清空之后，最后点击的那条 clip 仍然靠 `selectedClipId`
     * 留着描边 —— 用户看到的是"框选全取消了，还剩一个"。
     */
    readonly selectedClipIds: readonly string[];
    /** 焦点 / 主目标（只决定焦点环与参数编辑器目标，不决定描边）。 */
    readonly primaryClipId: string | null;
    /** @deprecated 投影：= `selectedClipIds`。仅为尚未迁移的消费者保留。 */
    readonly multiSelectedClipIds: readonly string[];
    /** @deprecated 投影：= `primaryClipId`。 */
    readonly selectedClipId: string | null;
    /**
     * 静音检测预览区段（`session.silencePreviewSegments`）。
     *
     * 键 = clip id，值 = **工程秒**的 `[起, 止]` 区间数组。细节层按半透明红色
     * 覆盖绘制（与旧实现 `ClipItem` 的红色层同源）；缺省 = 无预览。
     */
    readonly silenceSegmentsByClipId?: Readonly<
        Record<string, ReadonlyArray<readonly [number, number]>>
    >;
    /**
     * 是否平铺显示全部 Take（`session.showAllTakes`）。
     *
     * 多 Take 的 lane 布局（分界线 + 点击切换）与波形面共用同一套 `takeLanes`
     * 数学；关闭时每个 clip 只显示活跃 Take（与旧实现一致）。
     */
    readonly showAllTakes: boolean;
    /**
     * 激活 / 禁用的分组 id。
     *
     * 供 header 控件级命中构造 `buildTimelineClipVisualStyle`：分组的激活 / 禁用
     * 状态会改变链徽标的可见性与配色，而**可见性决定偏移量**（静音徽标的 x 依赖
     * 链徽标是否显示）——不传会让命中区与绘制区错位。
     */
    readonly activeGroupIds: readonly string[];
    readonly disabledGroupIds: readonly string[];
}

/**
 * 与内核视口联动的外部 DOM（全部在 rAF 内命令式更新，**不经 React**）。
 *
 * 【为什么是 DOM 而不是自绘】
 * 标尺（含 Tempo Map 行）与左侧轨道头是重交互、低频变化的 DOM 子树：把它们搬进
 * canvas 等于重写 Tempo 旗帜拖拽、内联编辑、右键菜单与电平表，收益极低。这里只把
 * 它们**跟随内核视口**的部分收敛为「每帧一次 transform / scrollTop 写入」——一次
 * 样式写入的成本与图层数量无关，不构成滚动瓶颈，同时天然与旧实现视觉一致。
 */
/**
 * 宿主需要跟随视口的 DOM。
 *
 * 【为什么全部是 getter 而不是元素本身】这些元素可能在**宿主创建之后**才挂载或
 * 被重建（面板停靠重排会搬动 DOM、标尺随视图出现）。按值捕获会让宿主永久持有
 * `null` 或已脱离文档的节点，对应的写入从此**静默失效** —— 表现为"播放头线跟着走、
 * 三角却停在原地"这类只差一半的症状。与 `PianoRollKernelDomSync` 同一约定：
 * 运行时可能变化的东西一律经 getter 现读。
 */
export interface TimelineKernelDomSync {
    /** 标尺内容层：写 `translateX(-scrollLeft)` 跟随水平滚动。 */
    readonly rulerContent?: () => HTMLElement | null;
    /** 轨道头滚动容器：写 `scrollTop` 跟随纵向滚动。 */
    readonly trackListScroller?: () => HTMLElement | null;
    /** 轨道区播放头竖线：写 `translateX` 跟随视口与播放位置。 */
    readonly playheadLine?: () => HTMLElement | null;
    /** 标尺播放头竖线（与轨道区播放头同步）。 */
    readonly rulerPlayheadLine?: () => HTMLElement | null;
    /**
     * 标尺播放头**倒三角**（线与三角必须同一帧、同一视口坐标）。
     *
     * 【为什么必须由内核写】三角此前只在面板的挂载 layout effect 里定位过一次 ——
     * 宿主接管后它再也不更新，于是"停在工程起始处不动"（挂载时的静态位置）。
     * 竖线另有写者所以看起来正常，只有三角失联。
     */
    readonly rulerPlayheadHead?: () => HTMLElement | null;
    /**
     * 吸附高亮内容层（`SnapHighlightLayer` 的容器）：整层写
     * `translate(-scrollLeft, -scrollTop)`。
     *
     * 【为什么是"内容层 + 整层平移"】吸附竖线在组件内部用**内容坐标**布局
     * （`marker.sec × pxPerSec`，与旧实现一致——旧实现把它放在原生滚动的内容层里
     * 靠滚动平移）。内核自绘滚动后没有内容层，这里补一个：层内布局不变，滚动只写
     * 一次 transform，因此拖拽期间每帧重渲染的高亮层不会因滚动而重排。
     */
    readonly snapHighlightContent?: () => HTMLElement | null;
    /**
     * Capture 实时录制带的内容层：与 `snapHighlightContent` 同一机制
     * （内容坐标 + 整层平移）。
     *
     * 【为什么要单独一层】录制中那条带子由工程帧换算成内容坐标（`sec × pxPerSec`），
     * 而它每 200 ms 才更新一次 —— 让它自己跟随滚动就等于把 60 Hz 的滚动也绑在 5 Hz 的
     * 数据上。整层平移把这个矛盾解掉：层内不重排，滚动只写一次 transform。
     */
    readonly captureRangeContent?: () => HTMLElement | null;
    /** 捕获带的池子（`data-capture-range-bands`）：内核按段数增删子元素，React 不得放别的子节点。 */
    readonly captureRangeBands?: () => HTMLElement | null;
    /** 捕获带的**前沿线**元素（`data-capture-range-head`）：内核逐帧写左缘 / 宽 / 高。 */
    readonly captureRangeHead?: () => HTMLElement | null;
    /**
     * 本帧的捕获带（已按呈现前沿裁过；`null` = 当前没有捕获）。
     *
     * 【为什么走 getter】它与播放头一样每帧变（录制推进时 60 Hz），不能放进 React
     * state —— 那会让整个时间轴每帧重渲染。派生见 `captureBandsAt`：5 Hz 快照 +
     * 视觉播放头，与光标线同源。
     */
    readonly captureBands?: () => CaptureBands | null;
    /** 捕获带层的内容宽（CSS px）：内容坐标的裁剪视口 = 时间轴的内容宽。 */
    readonly captureContentWidth?: () => number;
    /**
     * copy 拖拽 ghost 的内容层：整层写 `translate(-scrollLeft, -scrollTop)`。
     *
     * 与 `snapHighlightContent` 同一机制（内容坐标 + 整层平移）——ghost 的位置由
     * 面板按内容坐标算好，滚动时只平移容器，**层内不重排**。copy 模式下原 clip
     * 不动，没有"乐观位置"可依赖，因此必须有这一层。
     */
    readonly ghostContent?: () => HTMLElement | null;
    /**
     * 素材拖入预览的内容层：与 `ghostContent` 同一机制（内容坐标 + 整层平移）。
     *
     * 旧实现把它渲染在 `TrackLane` 内（内核模式下不挂载），几何用内容坐标
     * （`startSec × pxPerSec`），因此迁过来后同样需要这一层。
     */
    readonly dropPreviewContent?: () => HTMLElement | null;
    /**
     * 新建轨道幽灵行的内容层：与 `ghostContent` 同一机制。
     *
     * 拖到全部轨道之下时，旧实现把幽灵行画在最后一行正下方；内核同样把它放在
     * 内容坐标系的 `tracks.length × rowHeight` 处，靠这一层整层平移跟随视口。
     */
    readonly newTrackDropContent?: () => HTMLElement | null;
}

/** 宿主构造参数。 */
export interface TimelineKernelHostArgs {
    /** 宿主容器（尺寸来源，`ResizeObserver` 目标）。 */
    readonly container: HTMLElement;
    /** 绘制画布（WebGL2）。 */
    readonly canvas: HTMLCanvasElement;
    /** 水平滚动条 thumb 元素。 */
    readonly hScrollbarThumb: HTMLElement;
    /** 竖直滚动条 thumb 元素。 */
    readonly vScrollbarThumb: HTMLElement;
    /**
     * 滚动条**轨道**容器（thumb 的父元素）。
     *
     * 【为什么要单独的引用】拖 thumb 只覆盖「抓取式」定位；旧实现用原生滚动条时，
     * 点击轨道空白由浏览器翻页。自绘后必须自己补上，因此需要轨道元素承接该点击。
     *
     * 特殊说明：thumb 的按下处理器会 `stopPropagation`，因此**到达轨道**的按下必然
     * 不是按在 thumb 上——无需再做一次命中判定来区分两者。
     */
    readonly hScrollbarTrack?: HTMLElement;
    readonly vScrollbarTrack?: HTMLElement;
    /** 数据镜像读取函数（每帧调用，避免 React 与 runtime 相互持有）。 */
    readonly data: () => TimelineKernelData;
    /** 需要跟随视口的外部 DOM（标尺 / 轨道头 / 播放头）。 */
    readonly sync?: TimelineKernelDomSync;
    /**
     * 播放头位置读取（工程秒）。
     *
     * 用函数注入而不是值：播放头在播放中逐帧变化，值注入会迫使 React 每帧重渲染；
     * 内核在 rAF 内直接读视觉位置（既有实现同样用视觉插值 ref 驱动）。
     */
    readonly playheadSec?: () => number;
    /**
     * 竖直缩放请求：内核算出新行高后回调，由 React 写入行高状态。
     *
     * 行高的真值源在 React（左侧轨道头与内核必须同源），内核只负责手势解析与
     * 锚点换算，不能自行改行高——否则两侧会各持一个行高并立刻错位。
     *
     * 【必须配对使用 `applyPendingVerticalZoom`】本回调只交付**行高**；位置由 React
     * 落地的那次提交里调 `applyPendingVerticalZoom(rowHeight)` 原子应用。两者缺一不可：
     * 只写行高不落地位置，锚点就丢了（视口跳到别处）。
     *
     * 缺省（未提供）时**退回内核立即生效**：老调用方不会因为缺这个回调而失去缩放
     * （见 `onWheel` 的兜底分支与 `verticalZoomInFlight`）。
     */
    readonly onRowHeightChange?: (rowHeightPx: number) => void;
    /**
     * 水平缩放变化：内核为**真值源**，回调用于驱动 React 侧的派生量
     * （标尺刻度 / 内容宽度）。缩放是低频手势（每个滚轮事件一次），
     * 回调频率不会构成渲染压力。
     */
    readonly onZoomChange?: (pxPerSec: number) => void;
    /**
     * 滚轮 / 修饰键请求变更缩放（**由 React 落地**，见 `pendingZoom` 的说明）。
     *
     * 与 `onZoomChange`（"内核对已生效的缩放做通知"）方向相反：这是内核**请求**
     * React 改变缩放，React 必须在同一次提交的 layout effect 里把
     * `{pxPerSec, scrollLeft}` 应用到内核（`setViewport`）。标尺是 DOM、用 React 的
     * `pxPerSec` 布局，只有这样才能保证它与轨道区在同一帧切换缩放。
     *
     * 缺省（未提供）时**退回内核立即生效**：老调用方不会因为缺这个回调而失去缩放。
     *
     * @param next 目标缩放与对应的横向滚动位置（已按锚点算好）。
     */
    readonly onZoomRequest?: (next: {
        readonly pxPerSec: number;
        readonly scrollLeft: number;
    }) => void;
    /**
     * 可见轨道行窗口变化（低频：每滚过一行触发一次）。
     *
     * 供需要按「可见行」构建数据的 React 侧图层使用（例如波形面的 scene rows：
     * 每行都要投影一次并触发 peaks 预加载，全量构建代价与轨道数成正比）。
     * 竖直滚动在同一行窗口内不会触发。
     */
    readonly onVisibleRowsChange?: (firstRow: number, rowCount: number) => void;
    /**
     * 水平滚动位置的**量化**提交（每跨过 `SCROLL_COMMIT_STEP_PX` 一次）。
     *
     * 为什么需要它：标尺的刻度由 React 按当前视口范围计算（`timelineTicks` 依赖
     * `scrollLeft` / `pxPerSec`），内核只写标尺内容层的 transform 是不够的——
     * 不更新 state 时标尺的**刻度范围**始终停留在初始视口，滚动后刻度消失。
     * 量化提交（而不是每帧）保证 React 不进滚动热路径，与旧实现的约定一致。
     *
     * 特殊说明：**它只负责 React 侧的对齐，不能承载"推给参数编辑器"这类逐帧
     * 同步**——256px 的死区会让对方滞后一跳一跳（见 `onScrollLeftFrame`）。
     *
     * 【为什么把 `pxPerSec` 一起给出】标尺的刻度窗口是 React 侧
     * `(pxPerSec, scrollLeft)` 的函数，而屏幕位置由内核视口决定。若只提交位置，
     * 任何"内核已换缩放、React 还不知道"的路径都会让窗口按**新缩放**换算**旧像素
     * 位置**——锚点对应的时间错位，标尺某段既没有刻度线也没有文本。把缩放纳入同一
     * 提交后，"内核换了缩放 ⇒ React 在同一帧收到成对视口"成为结构性保证。
     */
    readonly onScrollLeftCommit?: (scrollLeftPx: number, pxPerSec: number) => void;
    /**
     * 水平滚动位置的**逐帧**通知（每个绘制帧一次，无死区）。
     *
     * 【为什么必须与 `onScrollLeftCommit` 分开】两者服务的目的完全不同：
     * - `onScrollLeftCommit` 是 **React 对齐**（标尺刻度范围），量化 256px 是
     *   刻意的性能取舍——标尺刻度晚 256px 更新肉眼无感；
     * - 本回调是**跨面板同步**（把水平位置推给参数编辑器）。参数编辑器是独立的
     *   滚动视图，晚 256px 意味着它先不动、然后**突然跳 256px**，拖起来就是
     *   "阶梯感 / 被吸附感"。
     *
     * 曾经的错误做法是把同步推送挂在 `onScrollLeftCommit` 上（它的实现调用了
     * `syncScrollLeft`，而后者顺带广播共享视口）。那是**职责混用**：一个为省
     * React 重渲染而设的量化步长，意外成了跨面板同步的精度上限。实测拖时间轴
     * 480px：内核 49 步平滑，参数编辑器只有 2 步、单次跳 260px。
     *
     * 本回调每帧调用；实现只做 ref 写入 + 广播，不进 React，因此不违反
     * "滚动帧不进 React"的约定。
     */
    readonly onScrollLeftFrame?: (scrollLeftPx: number) => void;
    /**
     * 视口宽度变化（尺寸变化时一次）。
     *
     * 与 `onScrollLeftCommit` 同因：标尺的刻度范围由 React 按
     * `[scrollLeft, scrollLeft + viewportWidth]` 计算。旧实现的宽度来自滚动容器的
     * ResizeObserver，内核模式下那个容器不存在——不回写时窗口宽度停在初始值
     * （表现为标尺只显示得出前面一段刻度）。
     */
    readonly onViewportWidthChange?: (widthPx: number) => void;
    /**
     * 视口尺寸变化（宽或高，尺寸变化时一次）。
     *
     * 【为什么必须由内核统一发布，而不是各层各自量】内核 GL 画布、波形层、吸附
     * 高亮层挂在同一个容器上。若各自用 `clientWidth` / `contentRect` /
     * `getBoundingClientRect` 各量一次，同一个容器会得出不同的数（整数 vs 分数），
     * 各层据此算出的物理尺寸可能相差一个设备像素，叠加后互相错位。此处量测一次并
     * 广播，作为**唯一**来源。
     *
     * 与 `onViewportWidthChange` 并存：后者是标尺刻度窗口的既有契约（只关心宽度），
     * 本回调面向需要完整尺寸的图层。
     */
    readonly onViewportSizeChange?: (widthPx: number, heightPx: number) => void;
    /**
     * 交互回调：内核只做**命中与手势**，编辑语义（Redux action / 后端 thunk）
     * 一律交回 React 侧，避免 runtime 直接依赖 store。
     */
    readonly interactions?: TimelineKernelInteractions;
}

/**
 * 拖拽期间的修饰键快照。
 *
 * 形状与 `isModifierActive` 的 `event` 参数一致，因此调用方可以把它直接喂给
 * `isModifierActive(kb, modifiers)`，无需伪造 DOM 事件。
 */
export interface KernelDragModifiers {
    readonly ctrlKey: boolean;
    readonly shiftKey: boolean;
    readonly altKey: boolean;
    readonly metaKey: boolean;
}

/** 宿主句柄。 */
export interface TimelineKernelHost {
    /** 标记场景需要重建（内容 / 缩放 / 主题变化后调用）。 */
    invalidateScene(): void;
    /**
     * **立即**提交一帧（不等待下一帧；未标脏时不做任何事）。
     *
     * 【为什么时间轴也需要它——「水平缩放时标尺文本闪烁」的根因】
     * 时间轴的可见内容来自**两个来源**：
     * - React/DOM：标尺的刻度文本（`buildTimelineTicks` 按 React 的 `pxPerSec` 布局）；
     * - 内核：网格 / clip / 波形（GL，用内核真值）以及标尺内容层的 `translate`
     *   （`syncDom` 每帧写入）。
     *
     * 缩放落地时 React 先提交——文本立刻按新缩放排好，而内核的绘制要等下一次 rAF：
     * 被绘制出来的那一帧里**文字是新刻度、网格与 translate 还是旧刻度**，肉眼就是
     * 「标尺文本在缩放过程中闪烁」（文字与网格错开一跳）。旧实现只有一个真值源
     * （React state）、画布也在 React 提交后才画，两层永远同帧，所以没有这个现象。
     *
     * 因此**改动视口**的路径（缩放落地 / 共享视口应用）改为调用本方法：内核写入与
     * 各图层绘制落在同一个任务里，文本与网格同帧切换。
     */
    paintNow(): void;
    /**
     * 把一条**来自容器之外**的滚轮事件交给内核按画布滚轮处理。
     *
     * 【为什么需要】标尺是内核容器**之外**的 DOM 条，它的滚轮进不了容器的监听。
     * 标尺上的滚轮应当与画布内**完全同义**（同一套 keybinding 判定：自由滚动 /
     * 横纵滚动 / 横纵缩放），所以不做任何"另一种语义"的翻译，直接把事件转交过来 ——
     * 命中判定也天然正确：标尺在容器上方，`scrollbarZoneAt` 因指针不在容器矩形内
     * 而返回 null，于是走的就是画布内的那一支；横向锚点 `clientX - rect.left` 与
     * 标尺同一水平坐标系。
     *
     * @param event 原生滚轮事件（`clientX/clientY` 为视口坐标）。
     */
    dispatchWheel(event: WheelEvent): void;
    /**
     * 请求一次**仅重绘**（不重建几何）：播放头每帧移动时调用。
     *
     * 【为什么必须与 `invalidateScene` 分开】`invalidateScene` 会置 `sceneDirty`，
     * 下一帧 `ensureScene` 便重建**全部** GPU 几何并重新上传顶点缓冲。播放头在播放
     * 中是 60fps 的逐帧动画，若走那条路等于每帧重建整个场景——正是内核（"块面几何
     * 常驻 GPU，滚动 / 播放帧只更新 uniform 与 DOM"）要消除的成本，会直接把播放
     * 拖垮。本入口只做一次 `loop.invalidate()`：绘制帧内 `viewChanged / rebuilt`
     * 均为假时，GL 层不提交，代价退化为几次 `style` 写入。
     *
     * 【为什么外部必须主动调用】渲染循环是纯脏标记驱动的（见 `renderKernel/renderLoop`：
     * `start()` 不绘制、无常驻 rAF），而播放头位置经数据镜像流入内核，**镜像变化
     * 不会自动标脏**。不调用它，内核自绘的轨道区播放头就永不重绘（缺陷 #2 的根因）。
     */
    invalidatePlayhead(): void;
    /**
     * 重新钳制滚动位置（工程时长 / 轨道数等**内容域**收缩后调用）。
     *
     * 旧实现靠浏览器原生滚动容器自动完成（`scrollWidth/Height` 变化即被夹回），
     * 内核自持滚动状态，必须由外部在内容域变化时补这一次。少了它，删轨或缩短
     * 工程之后视图会停在越界位置直到下一次滚动。
     */
    reclamp(): void;
    /**
     * 外部请求纵向滚动（左侧轨道头滚动时调用）。
     *
     * 特殊说明：写入后由内核统一钳制并标脏，外部不得自行计算上限
     * （钳制只在 `ScrollKernel` 内做一次）。
     */
    setScrollTop(px: number): void;
    /**
     * 外部请求横向滚动（自动滚屏 / 聚焦播放光标 / 参数编辑器同步）。
     *
     * 特殊说明：与 `setScrollTop` 同一约定——钳制只在 `ScrollKernel` 内做一次；
     * 调用方若需要「浏览器实际接受的值」语义，请在写入后回读 `getViewport()`。
     */
    setScrollLeft(px: number): void;
    /**
     * 读取「宿主上一次写进轨道头容器的竖向位置」。
     *
     * 【为什么需要这个访问器】轨道头容器只是**被动镜像**，其原生 `scroll` 事件
     * 既可能是本次镜像回写的回声，也可能是浏览器原生 scroll-into-view（焦点导航）
     * 的真实输入。两者报来的都是 `el.scrollTop`，**数值本身无法区分**——必须拿
     * "宿主刚写过的值"作基准才能判出来。写这个值的地方只有宿主（`syncDom`），
     * 因此只能由宿主提供。判据见 `timeline/scrollEcho`。
     *
     * @returns 上次镜像写入后容器**实际接受**的位置（CSS px）；从未写过时为 `NaN`。
     *   取读回值而非请求值：浏览器可能按设备像素量化，或在内容高未及时更新时钳制，
     *   以读回值为基准才能让这类被修正的写入同样被认作回声（见 `mirrorTrackListScrollTop`）。
     */
    getMirroredTrackListScrollTop(): number;
    /**
     * 当前是否有画布竖直缩放在途（React 行高尚未落地）。
     *
     * 【为什么面板需要它】在途窗口内轨道头报来的 scroll 事件（内容高变化的钳制回弹、
     * 浏览器滚动锚定补偿）与"上次写入值"不符，会被 `isMirrorEcho` 误判为用户输入。
     * 面板据此把窗口内的回灌一律视为回声；位置由宿主在行高落地后补写（见宿主内
     * `verticalZoomInFlight` 的机制说明）。
     *
     * 特殊说明：主路径（有 `onRowHeightChange` 落地通道）**不会**进入在途状态——它
     * 走"请求 → React 落地 → 同一次提交原子应用"，内核不领先 React。本方法只为兜底
     * 路径而存在，返回 true 只可能来自未接线宿主。
     *
     * @returns 有竖直缩放在途时为 true。
     */
    isVerticalZoomInFlight(): boolean;
    /**
     * 由 React 在**行高落地的同一次提交**里调用：把待定的竖直缩放原子应用到内核。
     *
     * 【为什么必须由 React 调、且必须在同一次提交里】行高落地的那次提交是"轨道头 DOM
     * 重排、波形行几何重建、内核视口切换"三者唯一能对齐的时机（见 `pendingVerticalZoom`）。
     * 调用方应在同一次 layout effect 里紧接着 `invalidateScene()` + `paintNow()`，
     * 使这三者落在**同一个任务、同一次绘制**里。
     *
     * 【守卫语义】只在"提交的行高等于请求的行高"时才应用；否则直接返回并**保留**请求
     * （行高被别的来源改掉时不能把请求错配上去，与 `TrackList` 的 `pendingVerticalZoomRef`
     * 同一守卫）。没有待定请求时，本方法退化为"让内核跟上 React 提交的行高"，即外部
     * 来源（持久化恢复 / 轨道头缩放）仍照常同步。
     *
     * @param committedRowHeight React 本次提交生效的行高（CSS px）。必须传**已提交**的
     *   值而不是请求值：内核对行高的任何写入都不得领先 React。
     * @returns 无返回值；无待定请求且行高未变时不产生任何状态变化。
     */
    applyPendingVerticalZoom(committedRowHeight: number): void;
    /**
     * 诊断（DEV 出口，经 `window.__hfsKernel` 读取）：**几何与视口不同源**的绘制帧数。
     *
     * 【怎么用】在画布上连续竖直缩放，全程读它：修好之后必须恒为 0。竖直缩放的抽动
     * 就是这类帧造成的（几何按旧行高、视口按新行高 → 内容错位一帧再跳回），因此这是
     * 本缺陷最直接的可证伪观测点。
     *
     * 特殊说明：只在 DEV 构建里自增（生产构建该分支被裁剪，恒返回 0）。
     *
     * @returns 累计帧数。
     */
    staleGeometryFrameCount(): number;
    /**
     * 原子地设置缩放与横向滚动位置（键盘缩放 / 视图同步）。
     *
     * 特殊说明：两个字段必须一次提交，否则会出现「用旧上限钳制新缩放」的中间态
     * （缩放放大时横向位置会被错误地卡在旧上限）。pxPerSec 真正变化时会回调
     * `onZoomChange`，调用方无需自己同步 React 侧派生量。
     *
     * @param next 需要覆盖的字段；未给出的沿用当前值。
     * @returns 提交后的真值（已钳制）。
     */
    setViewport(next: { pxPerSec?: number; scrollLeft?: number }): {
        scrollLeft: number;
        pxPerSec: number;
    };
    /**
     * 读取宿主容器的视口矩形（client 坐标）。
     *
     * 供「clientX/clientY → 工程时间 / 轨道」的换算使用（素材拖入落点、右键命中）。
     * 旧实现对应的是原生 scroller 的 `getBoundingClientRect()`；自绘滚动后容器
     * 仍是同一个 DOM（内核容器），但滚动量不再由浏览器维护，必须与
     * `getViewport()` 的 scrollLeft/Top 配套使用。
     *
     * 特殊说明：本方法会触发布局读取，只允许在**低频事件**（拖放 / 右键）中调用，
     * 不得进入每帧路径。
     *
     * @returns 容器矩形；容器已卸载时为 null。
     */
    getContainerRect(): DOMRect | null;
    /**
     * 读取当前视口状态（供外部低频读取，例如保存 / 调试）。
     *
     * `viewportWidth` / `viewportHeight` 是 `ResizeObserver` 缓存的量测值
     * （O(1)、不触发布局），供外部换算「视口宽度」（自动滚屏 / 缩放锚点 /
     * 拖入落点）——**不要**改用 `getContainerRect()`，那会在每帧路径上强制
     * 样式重算。
     */
    getViewport(): {
        scrollLeft: number;
        scrollTop: number;
        pxPerSec: number;
        viewportWidth: number;
        viewportHeight: number;
    };
    /**
     * 读取当前坐标投影（内容坐标 ↔ 视口坐标）。
     *
     * 供需要与内核视口同步的**独立画布**图层使用（例如波形面：它自带 WebGL2
     * 上下文与几何缓存，只需要一个与内核同源的 axis 即可零重建跟随滚动）。
     */
    getAxis(): TimelineAxis;
    /**
     * 读取 clip header 上某控件的锚点（**内容坐标** + 建议宽度）。
     *
     * 供内核态行内编辑浮层定位输入框。返回内容坐标而不是屏幕坐标：浮层需要随
     * 滚动更新位置，只有拿到内容坐标才能与视口量（`scrollLeft/Top`）相减重算。
     *
     * @param clipId 目标 clip。
     * @param field 编辑字段（决定锚点落在名称区还是标签处）。
     * @returns 锚点；clip 或轨道不存在时为 null。
     */
    getClipHeaderAnchor(
        clipId: string,
        field: "name" | "gain" | "rate",
    ): {
        readonly contentLeftPx: number;
        readonly contentTopPx: number;
        readonly widthPx: number;
    } | null;
    /**
     * 该屏幕坐标是否落在某个 Clip 上（触摸输入层用）。
     *
     * 【为什么单独开一个方法而不是让调用方读 `debugHitAt`】触摸意图判定
     * （`features/touch/touchIntent.ts`）在**每次手指按下**时都要跑一次，而
     * `debugHitAt` 是诊断出口（返回整包几何、语义上随时可能改）。这里只承诺
     * 一个稳定的问题：「这一下按在 Clip 上吗」。
     *
     * 命中为空（轨道空白区 / 轨道下方）时返回 `"empty"` —— 那正是触摸平移的
     * 触发条件，不需要任何新几何。
     *
     * @param clientX 屏幕坐标 x。@param clientY 屏幕坐标 y。
     */
    hitTestAt(clientX: number, clientY: number): "clip" | "empty";
    /**
     * 取消当前正在进行的编辑手势（触摸第二根手指落下时调用）。
     *
     * 【为什么必须由宿主提供】手势状态完全在宿主内部（`gesture` 闭包变量），
     * 外部无法从 DOM 观察，也无法用合成 `pointercancel` 精确命中——那个事件
     * 需要真实的 `pointerId`。走宿主自己的收尾路径还能保证语义正确：
     * 回滚乐观位置、**不提交**、释放指针捕获、停掉边缘自动滚屏。
     */
    cancelActiveGesture(): void;

    /**
     * 调试用：报告某屏幕坐标的命中结果与 header 控件判定。
     *
     * 【为什么放进公开句柄】内核是自绘的，命中区无法从 DOM 观察。排查「点不准」
     * 类问题（命中区与绘制区错位、控件分派未触发）必须能读到几何判定的中间结果，
     * 否则只能靠反复试点击猜坐标。配合 `window.__hfsKernel` 使用。
     *
     * @param clientX 屏幕坐标 x。@param clientY 屏幕坐标 y。
     * @returns 命中分区、clip 局部坐标与控件判定（无命中时相应字段缺省）。
     */
    debugHitAt(
        clientX: number,
        clientY: number,
    ): {
        readonly kind: string;
        readonly region?: string;
        readonly control?: string;
        readonly clipId?: string;
        readonly localX?: number;
        readonly localY?: number;
        readonly sec?: number;
    };
    /**
     * 调试用：读某个 clip 的**细节层模型**（lane 几何 / 循环标记 / 音符块）。
     *
     * 【为什么需要】混合 Take 的 lane 对齐、共享音高轴、逐 lane 循环三角都是
     * canvas 里的几何，DOM 上没有任何可读事实。验收要量"三条 lane 是否等高、
     * 同一音高是否同一 y"，只能读模型侧已经算好的那一份 —— 而不是在测试里
     * 重新实现一遍投影（那会变成第二个真值）。
     *
     * @param clipId 目标 clip。
     * @returns 细节模型；clip 不在当前可见窗口时返回 null。
     */
    debugClipDetails(clipId: string): {
        readonly id: string;
        readonly leftPx: number;
        readonly topPx: number;
        readonly widthPx: number;
        readonly heightPx: number;
        readonly bodyTopPx: number;
        readonly bodyHeightPx: number;
        readonly midiLoopMarkerOffsetsPx: readonly number[] | null;
        readonly takeLaneSeparatorOffsetsPx: readonly number[] | null;
        readonly midiTakePreviewLanes: ReadonlyArray<{
            readonly takeId: string;
            readonly topPx: number;
            readonly heightPx: number;
            readonly inactive: boolean;
            readonly loopMarkersPx: readonly number[] | null;
            readonly noteMode: string | null;
            readonly noteBlocks: ReadonlyArray<{
                readonly leftPx: number;
                readonly topPx: number;
                readonly widthPx: number;
                readonly heightPx: number;
            }>;
            readonly pitchCurvePx: ReadonlyArray<{ readonly x: number; readonly y: number }>;
        }> | null;
        readonly midiNotePreviewBlocks: ReadonlyArray<{
            readonly leftPx: number;
            readonly topPx: number;
            readonly widthPx: number;
            readonly heightPx: number;
        }>;
    } | null;
    /**
     * 注册独立画布图层：内核在每次视口提交（滚动 / 缩放 / 重建）后按 order 调用其 paint。
     *
     * 特殊说明：只在**视口变化或几何重建**时调用，播放头移动这类纯 DOM 更新不触发
     * —— 图层自身的复用判定（如波形面的 `canReuse`）会决定是重绘还是只改 uniform。
     *
     * @param layer 图层（name 用于去重，paint 接收当前 axis）。
     * @param order 绘制顺序（小的先画）。
     * @returns 注销函数。
     */
    registerViewportLayer(
        layer: { name: string; paint: (axis: TimelineAxis) => void },
        order: number,
    ): () => void;
    /** 释放全部资源与事件监听。 */
    dispose(): void;
}
