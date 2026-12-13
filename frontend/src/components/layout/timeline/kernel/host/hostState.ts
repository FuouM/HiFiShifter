/**
 * Timeline kernel host · mutable per-instance state shared by every host module.
 * The factory creates exactly one `TimelineHostState`; modules read and write `state.x`.
 * Immutable wiring (DOM, GL, scroll kernel, callbacks) lives in the host context instead.
 */
import type { ClipInfo, TrackInfo } from "../../../../../features/session/sessionTypes";
import type { SdfBoxProgram } from "../../../renderKernel/gl/sdfBoxProgram";
import type { TimelineViewportState } from "../../../renderKernel/scrollKernel";
import type { drawTimelineCanvas } from "../../runtime/timelineCanvasRenderer";
import type { HitTestClip } from "../interaction/hitTest";
import type { VerticalZoomRequest } from "../input/verticalZoomRequest";
import type { VerticalZoomFlight } from "../input/verticalZoomSettle";
import type { Gesture } from "./gestures/gestureTypes";

/** Mutable host state (formerly the factory closure's `let` variables). */
export interface TimelineHostState {
    // 【为什么是 let】上下文恢复后 program 全部失效，必须 dispose + 重建
    // （见 `loop` 之后的 onRestored 注册）。
    sdfBox: SdfBoxProgram;

    /** 细节层窗口（内容坐标）：与 GL 几何窗口一致，滚动在余量内不重绘。 */
    detailWindowStartX: number;
    detailWindowStartY: number;
    detailWindowWidth: number;
    detailWindowHeight: number;
    detailDrawClips: Parameters<typeof drawTimelineCanvas>[1]["clips"];
    /**
     * 细节层用的编组状态（与几何同一次重建时更新）。
     *
     * 【为什么必须传】`drawTimelineCanvas` 需要它才能画出：
     * - 编组激活的**深金外圈描边**（`activeGroupIds`）；
     * - 锁链徽标的「已禁用联动」配色（`disabledGroupIds`）。
     * 不传时描边与徽标状态永远停在"未激活 / 未禁用"——表现为「点了锁链没有任何反馈」。
     */
    detailActiveGroupIds: ReadonlySet<string>;
    detailDisabledGroupIds: readonly string[];
    detailRowGuides: Parameters<typeof drawTimelineCanvas>[1]["rowGuides"];
    lastDetailLeft: number;
    lastDetailTop: number;

    /** 尺寸镜像（见工厂内的量测说明）。 */
    viewportWidthPx: number;
    viewportHeightPx: number;

    // ── 场景缓存（内容坐标常驻；滚动在余量内不重建）─────────────────────
    combinedInstances: Float32Array<ArrayBuffer>;
    combinedCount: number;
    sceneDirty: boolean;
    /**
     * 当前悬停的 clip（细节层的悬停提示环据此绘制）。
     *
     * 由悬停发布器在**身份变化**时更新（指针不换 clip 就不重绘）；悬停是纯视觉
     * 状态，不参与命中或数据。放在场景状态一起，是为了与 `sceneDirty` 的读写
     * 生命周期一致（都在 `ensureScene` 之前就已初始化）。
     */
    hoveredClipId: string | null;
    /** 实例是否已上传 GPU：true 时滚动帧走 `repaint`（零上传）。 */
    sceneUploaded: boolean;
    builtPxPerSec: number;
    builtScrollLeftPx: number;
    builtScrollTopPx: number;
    builtDarkMode: boolean;
    // 内容变更判定用引用比较（Redux/Immer 不变时引用稳定），避免每帧字符串签名分配。
    builtClipsRef: readonly ClipInfo[] | null;
    builtTracksRef: readonly TrackInfo[] | null;
    builtProjectSec: number;
    builtGrid: string;
    builtBpm: number;
    builtBeatsPerBar: number;
    // 刻度生成参数：变化必须触发场景重建，否则网格线会停留在旧档位
    // （`minGridSpacingPx` 改预算、`swingPercent` 改线位置）。
    builtMinLabelSpacingPx: number;
    builtMinGridSpacingPx: number;
    builtSwingPercent: number;
    builtRowHeight: number;
    /**
     * 诊断计数：**几何与视口不同源**的绘制帧数（`builtRowHeight !== view.rowHeight`）。
     *
     * 【为什么留着它】竖直缩放的抽动正是这类帧造成的：几何按旧行高、视口按新行高，
     * 画面上"内容先错位再跳回"。修好之后它必须恒为 0，因此这是本缺陷最直接的
     * 可证伪观测点（比"看着不抖了"可靠）。只在 DEV 构建里自增，生产构建被裁剪。
     */
    staleGeometryFrameCount: number;
    /**
     * 上一次从 React 镜像**推入内核**的行高。
     *
     * 【为什么需要单独追踪——纵向缩放"跳一下"的根因】
     * `ensureScene` 每帧都可能执行 `scroll.setRowHeight(d.rowHeight)`，而
     * `d.rowHeight` 是 React 镜像，**必然滞后一帧**（要经 state 提交再回流）。
     * 每帧无条件回灌会把内核刚写入的新行高**改回旧值**，制造出「新位置 + 旧行高」的一帧
     * ——实测连续放大时内核真值为
     * `(scrollTop 223.8, rowHeight 80) → (223.8, 88) → (250.58, 88) …`，
     * 即每步缩放多出一帧错配，画布按旧行高绘制 → 用户看到"纵向滚动了一下"。
     *
     * 改为**仅在镜像值真正变化时**同步：连续缩放期间镜像从 80 → 88 只会触发一次同步
     * （且此时内核已是 88，是无操作），中间那一帧不再被回灌旧值。
     *
     * 【现在谁还需要它】竖直缩放的主路径已改为"请求 → React 落地 → 同一次提交原子应用"
     * （见 `applyPendingVerticalZoom`），内核不再领先 React；本回灌通道现在服务的是
     * **外部来源**的行高变化（持久化恢复 / 轨道头缩放 / 兜底路径的镜像回灌）。
     */
    lastMirroredRowHeight: number;
    // 选中态影响 clip 描边 / 高亮样式，变化时必须重建（用引用比较：Immer 未变更
    // 时数组引用稳定）。初值用 undefined 与「未选中（null）」区分。
    builtSelectedClipId: string | null | undefined;
    builtMultiSelectedRef: readonly string[] | null;

    /**
     * 已请求、但 React 还没落地的缩放。
     *
     * 【为什么要有它】缩放经 React 落地（见 `onZoomRequest`）后，`scroll.get()` 在
     * 落地前仍是**旧缩放**。连续滚轮时若以它为基准逐步相乘，每一步都会从同一旧值
     * 重算，中间步进被丢掉（表现为"快速滚轮放不大"）。因此把最后一次请求记在这里，
     * 下一步从它继续；等内核的 `pxPerSec` 追上该值（= React 已应用）即清空。
     *
     * 外部路径（参数编辑器同步、键盘缩放、`setViewport`）改缩放时会一并清空——
     * 那种情况下这个累计基准已经没有意义。
     */
    pendingZoom: { pxPerSec: number; scrollLeft: number } | null;

    // 滚动条 DOM 写入去重：几何取整后未变化时不写 style（避免每帧触发样式重算）。
    lastHorizontalThumbKey: string;
    lastVerticalThumbKey: string;

    // ── 外部 DOM 同步（标尺 / 轨道头 / 播放头）的去重键 ─────────────────
    lastRulerTranslateX: number;
    /** 上一次写入标尺平移的元素（身份变化时强制写一次）。 */
    lastRulerTranslateEl: HTMLElement | null;
    lastTrackListScrollTop: number;
    /** 上一次写入 scrollTop 的轨道头容器（身份变化时强制写一次）。 */
    lastTrackListEl: HTMLElement | null;
    /**
     * 已提出、但 React 还没落地的竖直缩放请求（`null` = 没有待定请求）。
     *
     * 【作用一：行高的累积基准】连续滚轮时 React 会把多次 `setRowHeight` 合并成最后一次
     * 提交，若每步都以内核（还是旧行高）为基准重算，中间步进会被丢掉 —— 与水平缩放的
     * `pendingZoom` 完全同一理由（见 `applyHorizontalWheelZoom`）。
     *
     * 【作用二：锚点不变式的载体】请求里记的是"指针处的行位置"，不是算好的像素位置：
     * 落地时才知道 React 最终提交了哪个行高，届时再乘（见 `verticalZoomRequest`）。
     *
     * 【生命周期】`onWheel` 的竖直缩放分支写入；`applyPendingVerticalZoom` 在行高落地
     * 的那次提交里消费并清空。行高被别的来源改掉（持久化恢复 / 轨道头缩放）时**保留**
     * 待定（与 `TrackList` 的 `pendingVerticalZoomRef` 同一条守卫），以免把请求错配到
     * 别人的行高上。
     */
    pendingVerticalZoom: VerticalZoomRequest | null;
    /**
     * 竖直缩放的"在途"提交；非空期间**跳过**轨道头镜像写入。
     *
     * 【现在只服务哪条路径】竖直缩放的主路径已改为"请求 → React 落地 → 同一次提交里
     * 原子应用"（见 `pendingVerticalZoom` 与 `applyPendingVerticalZoom`）：内核不再领先
     * React，行高与位置落在同一任务里，因此**不需要**在途窗口。本状态只保留给
     * **未接线**的宿主（没有 `onRowHeightChange` 落地通道，内核只能立即生效，见
     * `onWheel` 的兜底分支），与 `applyHorizontalWheelZoom` 的兜底分支同一形状。
     *
     * 【兜底路径为什么仍然需要它】内核当帧改了行高与位置，而 React 侧行高要等下一次
     * 提交才落地。若此刻把新 scrollTop 同步镜像进轨道头 DOM，容器还是**旧行高**的内容高
     * —— 新位置一旦超过旧上限就被浏览器钳制；且该钳制/滚动锚定产生的 scroll 事件与
     * "上次写入值"不符，会被 `isMirrorEcho` 判成用户输入反灌内核，把视口从锚点位置拽回。
     * 处置：在途期间跳过镜像写入；等 React 行高落地（`syncRowHeightFromMirror` 里镜像到
     * 同一值，或兜底超时）后由 `settleVerticalZoom` 补写一次。
     */
    verticalZoomInFlight: VerticalZoomFlight | null;

    /** 上一次绘制的视口（引用比较：`ScrollKernel.get()` 的引用在未变化时稳定）。 */
    lastDrawnView: TimelineViewportState | null;
    /**
     * 上一次绘制使用的 dpr。
     *
     * 纯 dpr 变化（浏览器缩放 / 换显示器）不改变视口与几何，`viewChanged` 与
     * `rebuilt` 都为假 —— 若只看这两者，GL 画布的 `resize` 会被整段跳过，
     * backing store 停留在旧 dpr 上。把 dpr 纳入判据即可让下一帧重新光栅化。
     */
    lastDrawnDpr: number;
    /** 上一次绘制的播放头位置（秒），用于判断是否需要继续自驱动。 */
    lastDrawnPlayheadSec: number;
    /** 上一次通知 React 的可见行窗口（去重：同窗口不重复回调）。 */
    lastVisibleFirstRow: number;
    lastVisibleRowCount: number;
    /** 上一次量化提交给 React 的水平滚动位置（NaN = 从未提交）。 */
    lastCommittedScrollLeft: number;
    lastCommittedPxPerSec: number;
    /** 上一次逐帧通知的水平滚动位置（NaN = 从未通知）；用于去重，避免空转。 */
    lastFrameScrollLeft: number;
    /**
     * 上一次逐帧通知的水平缩放（NaN = 从未通知）；同上，用于去重。
     *
     * 【为什么缩放也参与逐帧通知的去重键】共享视口是一对 `{scrollLeft, pxPerSec}`，
     * 参数编辑器消费的是**整对**。只按位置去重时，「缩放变化但位置不变」的那一步
     * 不会触发任何通知——共享视口停留在旧缩放，参数编辑器就停在旧缩放：两个面板
     * 的网格/标尺从此不同缩放。这不是罕见情形：光标位于工程起点附近缩小时，锚点
     * 位置会被钳回 0（与当前位置相同），缩小每一步都恰好落在这个分支上（放大时位置
     * 会右移、因此"放大没事"），用户看到的就是「缩小时参数编辑器没跟着缩小」。
     */
    lastFramePxPerSec: number;

    // ── 命中索引（内容变化时重建；见 hit index 一节的说明）──────────────
    hitClipsByTrack: Map<string, HitTestClip[]>;
    hitTracks: readonly TrackInfo[];
    hitClipsRef: readonly ClipInfo[] | null;
    hitTracksRef: readonly TrackInfo[] | null;

    // ── 输入：中键平移 ───────────────────────────────────────────────
    panPointerId: number | null;
    panStartX: number;
    panStartY: number;
    panStartScrollLeft: number;
    panStartScrollTop: number;

    /** 当前指针手势（同一时刻只有一个，见 `Gesture`）。 */
    gesture: Gesture;

    /**
     * 自动滚屏的持续帧循环句柄。
     *
     * 【为什么需要独立的 rAF，而不是挂在渲染循环上】渲染循环是**脏标记驱动**的
     * （见 `renderKernel/renderLoop` 约束 1）：没有内容变更就不调度帧。而自动滚屏
     * 恰恰要求"指针停在边缘不动时也持续推进视口"——指针不动 ⇒ 没有 pointermove
     * ⇒ 没有任何标脏 ⇒ 渲染循环空闲。因此这里必须自己保持一个持续帧循环，
     * 由"指针是否处于边缘带内"决定是否继续。
     *
     * 特殊说明：循环只在**拖拽手势期间**存在，手势结束立即取消（`stopDragAutoScroll`），
     * 因此不会在空闲时占用 CPU。
     */
    dragAutoScrollFrame: number | null;
    /** 上一帧的时间戳（`performance.now()`），用于把速度换算为本帧步长。 */
    dragAutoScrollLastTs: number;
    /**
     * 最近一次指针事件（自动滚屏后用**同一个事件**重放预览）。
     *
     * 【为什么存整个事件而不是只存 clientX】各 `apply*Preview` 还会读修饰键
     * （`dragModifiersOf`：Ctrl/Shift/Alt/⌘ 决定 copy / slip / 免吸附等语义）。
     * 只存坐标会让重放丢掉修饰键，表现为"滚屏那一刻修饰键忽然失效"。
     */
    dragAutoScrollEvent: PointerEvent | null;

    /** 上一次左键按下（clip 命中时记录，用于双击判定）。 */
    lastClipPress: {
        pointerId: number;
        clientX: number;
        clientY: number;
        time: number;
    } | null;
    /**
     * 上一次发布的淡变浮标身份（去重键；空串 = 当前无浮标）。
     *
     * 指针沿包络线移动会命中相邻的不同采样块，但**语义身份**（哪个 clip 的哪一侧）
     * 不变——逐帧回调会让面板每帧重建浮标内容、位置抖动。身份变化才回调。
     */
    lastFadeHoverKey: string;
    /**
     * 上一次发布的 **clip 浮标**身份（去重键；空串 = 当前无 clip 浮标）。
     *
     * 与 `lastFadeHoverKey` 同一口径：身份 = clip + 分区 + header 控件。三者的任一
     * 变化都会换文案（例如从名称区移到旋钮），必须重发；只移动指针不换文案时不能
     * 重发（否则浮标内容重建、位置抖动）。两条通道互斥：淡变控件命中时清 clip 浮标，
     * 反之亦然。
     */
    lastClipHoverKey: string;
    /**
     * 上一次 hover 命中的**指针签名**（坐标 + 按键 + 修饰键）。
     *
     * `pointermove` 在同一坐标可连续触发（部分平台在捕获/按键状态变化后补发），
     * 而悬停命中测试要走完整管线（`getBoundingClientRect` + hitTest + 淡变 /
     * 重叠控件 + `resolveHeaderControl` 内的样式构建）。签名不变则悬停结果必然
     * 不变——光标、命中分区、浮标身份全部只依赖这组输入——直接跳过整条链。
     */
    lastHoverPointerKey: string;
    /**
     * 是否需要抑制下一次 `contextmenu`。
     *
     * 右键按下即进入「待框选」，若不做抑制，框选松手时浏览器会补发 contextmenu
     * 弹出右键菜单（与刚完成的框选操作冲突）。
     */
    suppressNextContextMenu: boolean;
    /**
     * 「待框选」手势期间被抑制的 contextmenu 位置。
     *
     * 松手时若框选**未成立**（右键单击）则在该位置补发菜单；若框选成立则丢弃。
     */
    pendingContextMenu: { clientX: number; clientY: number } | null;

    // ── 输入：滚动条拖拽 ─────────────────────────────────────────────
    dragAxis: "x" | "y" | null;
    dragPointerId: number | null;
    dragStartPointer: number;
    dragStartScroll: number;

    /** 上一次 IntersectionObserver 回调时容器是否可见（见工厂内的说明）。 */
    wasVisible: boolean;
}

/** Values of `TimelineHostState` that depend on the live DOM / GL context at creation. */
export interface TimelineHostStateSeed {
    readonly sdfBox: SdfBoxProgram;
    readonly viewportWidthPx: number;
    readonly viewportHeightPx: number;
    /** The current `data().darkMode`; the scene starts "built" for the opposite mode. */
    readonly darkMode: boolean;
}

/**
 * Create the initial host state (same initial values the closure variables had).
 *
 * @param seed Values read from the live DOM / GL context.
 * @returns A fresh mutable state object.
 */
export function createTimelineHostState(seed: TimelineHostStateSeed): TimelineHostState {
    return {
        sdfBox: seed.sdfBox,
        detailWindowStartX: 0,
        detailWindowStartY: 0,
        detailWindowWidth: 0,
        detailWindowHeight: 0,
        detailDrawClips: [],
        detailActiveGroupIds: new Set<string>(),
        detailDisabledGroupIds: [],
        detailRowGuides: undefined,
        lastDetailLeft: Number.NaN,
        lastDetailTop: Number.NaN,
        viewportWidthPx: seed.viewportWidthPx,
        viewportHeightPx: seed.viewportHeightPx,
        combinedInstances: new Float32Array(0),
        combinedCount: 0,
        sceneDirty: true,
        hoveredClipId: null,
        sceneUploaded: false,
        builtPxPerSec: Number.NaN,
        builtScrollLeftPx: Number.NaN,
        builtScrollTopPx: Number.NaN,
        builtDarkMode: !seed.darkMode,
        builtClipsRef: null,
        builtTracksRef: null,
        builtProjectSec: -1,
        builtGrid: "",
        builtBpm: -1,
        builtBeatsPerBar: -1,
        builtMinLabelSpacingPx: -1,
        builtMinGridSpacingPx: -1,
        builtSwingPercent: -1,
        builtRowHeight: -1,
        staleGeometryFrameCount: 0,
        lastMirroredRowHeight: -1,
        builtSelectedClipId: undefined,
        builtMultiSelectedRef: null,
        pendingZoom: null,
        lastHorizontalThumbKey: "",
        lastVerticalThumbKey: "",
        lastRulerTranslateX: Number.NaN,
        lastRulerTranslateEl: null,
        lastTrackListScrollTop: Number.NaN,
        lastTrackListEl: null,
        pendingVerticalZoom: null,
        verticalZoomInFlight: null,
        lastDrawnView: null,
        lastDrawnDpr: Number.NaN,
        lastDrawnPlayheadSec: Number.NaN,
        lastVisibleFirstRow: -1,
        lastVisibleRowCount: -1,
        lastCommittedScrollLeft: Number.NaN,
        lastCommittedPxPerSec: Number.NaN,
        lastFrameScrollLeft: Number.NaN,
        lastFramePxPerSec: Number.NaN,
        hitClipsByTrack: new Map<string, HitTestClip[]>(),
        hitTracks: [],
        hitClipsRef: null,
        hitTracksRef: null,
        panPointerId: null,
        panStartX: 0,
        panStartY: 0,
        panStartScrollLeft: 0,
        panStartScrollTop: 0,
        gesture: { kind: "none" },
        dragAutoScrollFrame: null,
        dragAutoScrollLastTs: 0,
        dragAutoScrollEvent: null,
        lastClipPress: null,
        lastFadeHoverKey: "",
        lastClipHoverKey: "",
        lastHoverPointerKey: "",
        suppressNextContextMenu: false,
        pendingContextMenu: null,
        dragAxis: null,
        dragPointerId: null,
        dragStartPointer: 0,
        dragStartScroll: 0,
        wasVisible: false,
    };
}
