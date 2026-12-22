/**
 * Argument contract of `usePianoRollInteractions` (the piano-roll canvas / scroller
 * interaction hook) and of the sub-hooks it composes from this directory.
 */
import type { MutableRefObject } from "react";
import type { AppDispatch } from "../../../../app/store";
import type { LiveEditOverride } from "../useLiveParamEditing";
import type {
    ParamMorphOverlay,
    ParamName,
    ParamViewSegment,
    StrokeMode,
    StrokePoint,
    ValueViewport,
} from "../types";
import type { MutableRefObject as MutRef } from "react";
import type { Keybinding } from "../../../../features/keybindings/types";
import type { KeybindingMap } from "../../../../features/keybindings/types";
import type { ScaleLike } from "../../../../utils/musicalScales";
import { type ParamSelection } from "../paramSelection";
import type { VibratoPreset } from "../../../../features/vibrato/vibratoTypes";
import type { DrawToolMode } from "../../../../features/session/sessionTypes";
import type { VibratoDragWorking } from "../vibratoDragAdjust";
import type { CanvasCursor } from "../gestures/pointerSupport";

export interface PianoRollInteractionsArgs {
    dispatch: AppDispatch;
    rootTrackId: string | null;
    editParam: ParamName;
    pitchEnabled: boolean;
    toolMode: string;
    /** 参数块选择是否激活；由 panel 的 toolMode + selectToolMode 派生。 */
    paramBlockToolActive: boolean;
    /** 块手势（拖动 / 新建 / 伸缩）是否正在进行；只用于保护读数所有权。 */
    isParamBlockGestureActive: () => boolean;
    /**
     * 选择族的 **range** 子模式是否激活（`isRangeToolActive` 的派生结果）。
     *
     * 【为什么单独传一个布尔】四点编辑控件、可拖选区光标、选区边缘拉伸提示**只属于**
     * range 子模式；它们此前共用 `toolMode === "select"`，而 block 也满足它，于是块
     * 模式里按住 Alt 会弹出四点编辑控件（Alt 在块模式里是「新建块 / 在点击处分割」）。
     */
    rangeToolActive: boolean;
    /** 每帧时长（毫秒）。选区的单位是**帧**（见 `paramSelection.ts`），因此本 hook
     *  只需要帧周期，不再需要每拍秒数 —— 选区的所有换算都与 BPM 无关。 */
    framePeriodMs: number;
    scrollLeftRef: MutableRefObject<number>;
    pxPerSecRef: MutableRefObject<number>;
    /**
     * **交互用视口的权威来源**（内核真值；宿主未挂载时返回 null）。
     *
     * 【为什么必须有它——这是一个真实缺陷的根因】面板的三个视口 ref 会在**渲染期**
     * 被同步成 React state 的值，而横向滚动位置的真值在内核、state 只是**量化提交**
     * （256px 步长，见宿主 `SCROLL_COMMIT_STEP_PX`）：滚轮 / 拖 thumb / 触摸只改内核
     * 与镜像，最后一次不足 256px 的位移**永远不会**提交进 state。
     *
     * 于是同一次框选手势里出现了两套视口：
     * - **绘制**（选区块、曲线）走内核真值（`resolvePanelRenderViewport`）；
     * - **拍坐标换算**（起点 / 终点 / 边缘命中）走 refs，而 refs 会被那个滞后的
     *   state 在渲染期覆盖回去。
     *
     * 结果：划定的选区与鼠标划过的区域相差 `内核位置 − 滞后 state`（可达 256px），
     * 且差值随量化残差变化 → 用户报告"有可能造成偏移、随机出现"。
     *
     * 复现步骤也完全对得上：**先做一次水平缩放**会经 `flushSync` 原子提交 state
     * （state == 内核，故正常）；**之后任何一次滚动**都只动内核、state 逐渐滞后，
     * 于是开始出现偏移；**再做一次缩放**又原子对齐一次，偏移"恢复正常"。
     *
     * 因此交互侧的坐标换算必须与渲染侧同源：一律取内核真值，宿主不在时才退回 refs。
     * 这与 `resolvePanelRenderViewport`（渲染侧）和时间轴的 `livePxPerSec` 是同一条
     * 既有约定，本字段只是把它接到交互路径上。
     */
    getViewportTruth: () => { pxPerSec: number; scrollLeft: number } | null;
    /** 连续滚轮缩放期间暂存最新结果，下一 tick 以此为基础继续锚定。 */
    horizontalZoomChainRef: MutableRefObject<{
        nextPxPerSec: number;
        nextScrollLeft: number;
    } | null>;
    /** 水平缩放结果回调（与轨道视图共用同一套计算逻辑）。 */
    onHorizontalZoom: (nextPxPerSec: number, nextScrollLeft: number) => void;
    /** 是否启用“同步时间轴视图”。 */
    syncTimelineEnabled: boolean;
    /** 轨道头与钢琴卷帘之间的水平偏移（ref，始终与缩放应用侧一致）。 */
    timelineOffsetRef: MutableRefObject<number>;
    /** 项目时长（秒），用于计算缩放时的 maxScroll */
    dynamicProjectSec: number;
    setPitchView: (next: ValueViewport) => void;
    setParamViewport: (param: string, next: ValueViewport) => void;
    pitchViewRef: MutableRefObject<ValueViewport>;
    paramViewsRef: MutableRefObject<Record<string, ValueViewport>>;
    /** pan 纵轴方向（投影/缩放/中键平移共用）。 */
    paramAxisDirectionsRef: MutableRefObject<Record<string, "left-bottom" | "left-top">>;
    scrollerRef: MutableRefObject<HTMLDivElement | null>;
    canvasRef: MutableRefObject<HTMLCanvasElement | null>;
    viewSizeRef: MutableRefObject<{ w: number; h: number }>;

    /** 多选区（升序、互不相交、相邻已合并；null = 无选区） */
    selectionRef: MutableRefObject<ParamSelection | null>;
    selectionUi?: ParamSelection | null;
    setSelectionUi: (next: ParamSelection | null) => void;
    setCanvasCursor: (next: CanvasCursor) => void;

    strokeRef: MutableRefObject<{
        mode: StrokeMode;
        pointerId: number;
        param: ParamName;
        points: StrokePoint[];
    } | null>;
    panRef: MutableRefObject<{
        pointerId: number;
        startClientX: number;
        startClientY: number;
        startScrollLeft: number;
        startView: ValueViewport;
        startRectH: number;
    } | null>;

    paramView: ParamViewSegment | null;
    paramViewRef: MutableRefObject<ParamViewSegment | null>;

    /**
     * 参数块选择命中回调。
     *
     * 返回 true 表示这次按下已被参数块选择模式消费，不再进入参数线绘制 / 选择手势。
     * 缺省不传 = 参数块选择模式未启用，既有交互完全不变。
     */
    onParamBlockPointerDown: (args: {
        readonly sec: number;
        readonly localY: number;
        readonly clientY: number;
        readonly clientX: number;
        readonly add: boolean;
        readonly toggle: boolean;
        readonly multiSelect: boolean;
        readonly rangeSelect: boolean;
        readonly pointerFrame?: (clientX: number) => number;
        readonly clampSelectionFrame?: (frame: number) => number;
        readonly edgeScroll?: import("../kernel/edgeScrollDriver").EdgeScrollDriver;
        readonly pointerType: string;
        readonly nativeEvent: globalThis.PointerEvent;
        readonly pointerId: number;
        readonly captureTarget: HTMLCanvasElement;
        readonly setActivePointerGestureEnd: (endGesture: () => void) => void;
        readonly clearActivePointerGestureEnd: (endGesture?: () => void) => void;
        readonly yToValue: (param: string, y: number, h: number) => number;
        readonly canvasHeightPx: number;
        readonly blockSnapEnabled: boolean;
        readonly blockSnapStep: number;
        readonly blockSnapScale?: ScaleLike | null;
        readonly pointerValue: (clientY: number) => number;
        readonly secAtClientX: (clientX: number) => number;
        readonly isSnapToggleModifierHeld: (event: {
            ctrlKey: boolean;
            shiftKey: boolean;
            altKey: boolean;
            metaKey?: boolean;
        }) => boolean;
        readonly editParam: string;
        readonly gridStep: number;
        readonly contextMenu: boolean;
        readonly altKey?: boolean;
        readonly shiftKey?: boolean;
        readonly ctrlKey?: boolean;
        readonly metaKey?: boolean;
    }) => import("../gestures/pointerDeps").ParamBlockPointerDownResult;

    bumpRefreshToken: () => void;
    syncScrollLeft: (scroller: HTMLDivElement) => void;
    /**
     * 拖拽边缘自动滚屏的落点（绘制坐标）。
     *
     * 与 `syncScrollLeft` 的区别：那条为"原生滚动事件驱动"设计，必须同任务重绘；
     * 本条只写内核并标脏 —— 绘制由笔画自己的 rAF 合帧循环负责，避免每帧两次全帧
     * 提交。见 `PianoRollPanel` 里 `applyEdgeScrollLeft` 的说明。
     */
    applyEdgeScrollLeft: (drawingScrollLeft: number) => void;
    /** Edge auto-scroll on the value axis; writes the value-viewport centre only. */
    applyValueScrollCenter: (center: number) => void;
    invalidate: () => void;

    yToViewportT: (y: number, h: number) => number;
    yToValue: (param: ParamName, y: number, h: number) => number;
    valueToY: (param: ParamName, v: number, h: number) => number;
    clampViewport: (param: ParamName, v: ValueViewport) => ValueViewport;
    getCurrentViewportForScrollbar: (param: ParamName) => ValueViewport;
    getParamValueBoundsForScrollbar: (param: ParamName) => { min: number; max: number };

    ensureLiveEditBase: (pv: ParamViewSegment) => void;
    applyDenseToLiveEdit: (
        pv: ParamViewSegment,
        denseStartFrame: number,
        dense: number[] | null,
        minF: number,
        maxF: number,
        mode: StrokeMode,
    ) => void;

    /**
     * 参数**写入成功**后的收尾（面板注入）。
     *
     * 语义：保留 live 覆盖层（其值就是刚提交的曲线），让波形在"提交之后取的响度
     * 快照"到达之前继续显示提交值 —— 否则波形的幅度因子会退回旧快照，出现
     * "松手闪回旧波形、再恢复新波形"。同时记录取数序号水位以排除提交前发出的
     * 在飞请求。失败路径仍由各 catch 硬清除覆盖层。
     */
    onParamCommitSucceeded: () => void;

    /**
     * 擦掉上一帧的 live 预览（回到已提交曲线的状态）。
     *
     * 直线 / 颤音工具的预览每帧重算整段，必须先擦掉上一帧写过的点；本入口
     * 只还原**上一帧写过的区间**，不需要重建整份覆盖（见 useLiveParamEditing）。
     */
    resetLiveEditPreview: (pv: ParamViewSegment, opts?: { keepWrittenRange?: boolean }) => void;

    /**
     * 请求波形面重绘。
     *
     * 与 `invalidate` 的区别：波形是 memo 组件 + 几何缓存，只认投影变化；
     * 而绘制中的 live 覆盖写在 ref 上，不触发 React 渲染，投影也没变。
     * 因此动态曲线的实时预览必须经此入口才能反映到波形上。
     */
    requestWaveformRepaint: () => void;

    commitStroke: (points: StrokePoint[], mode: StrokeMode) => Promise<void>;

    /** 用于选区拖拽 onUp 时同步更新本地 paramView state（与 commitStroke 行为一致） */
    setParamView: (next: ParamViewSegment | null) => void;
    /** 用于选区拖拽 onUp 时清除 live edit overlay */
    liveEditOverrideRef: MutRef<LiveEditOverride | null>;

    /** pointer down 期间设为 true，pointer up 后由 commitStroke 包装层重置为 false。
     *  用于保护 pitch_orig_updated 事件触发的曲线刷新不覆盖正在绘制的内容。 */
    liveEditActiveRef?: MutableRefObject<boolean>;
    /** modifier.pianoRollVerticalZoom 绑定 */
    prVerticalZoomKb: Keybinding;
    /** modifier.horizontalZoom 绑定 */
    horizontalZoomKb: Keybinding;
    /** modifier.scrollHorizontal 绑定 */
    scrollHorizontalKb: Keybinding;
    /** modifier.scrollVertical 绑定 */
    scrollVerticalKb: Keybinding;
    /** modifier.scrollbarZoom 绑定（悬停滚动条 + 滚轮 = 该轴缩放） */
    scrollbarZoomKb: Keybinding;
    /** modifier.paramMorph 绑定 */
    paramMorphKb: Keybinding;
    /** modifier.paramMultiSelect 绑定（按住拖动追加选区段 / 点击取消该段） */
    paramMultiSelectKb: Keybinding;
    /** modifier.paramRangeSelect 绑定（Shift 点击块范围选择） */
    paramRangeSelectKb: Keybinding;
    /** modifier.paramFineAdjust 绑定 */
    paramFineAdjustKb: Keybinding;
    /** `modifier.paramStretch` 绑定（选择工具下参数选区边缘拉伸） */
    paramStretchKb: Keybinding;
    /** modifier.vibratoAmplitudeAdjust 绑定 */
    vibratoAmplitudeAdjustKb: Keybinding;
    /** modifier.vibratoFrequencyAdjust 绑定 */
    vibratoFrequencyAdjustKb: Keybinding;
    /** 颤音拖拽时增大振幅（直线工具同样可用） */
    vibratoDragAmplitudeIncreaseKb: Keybinding;
    /** 颤音拖拽时减小振幅（直线工具同样可用） */
    vibratoDragAmplitudeDecreaseKb: Keybinding;
    /** 颤音拖拽时增大频率（直线工具同样可用） */
    vibratoDragFrequencyIncreaseKb: Keybinding;
    /** 颤音拖拽时减小频率（直线工具同样可用） */
    vibratoDragFrequencyDecreaseKb: Keybinding;
    /** 拖拽颤音时切换到上一个预设 */
    vibratoPresetPrevKb: Keybinding;
    /** 拖拽颤音时切换到下一个预设 */
    vibratoPresetNextKb: Keybinding;
    /**
     * 当前活动的颤音预设。
     *
     * 拖拽起手时从它取波形、包络、深度与速率。系统预设与用户预设的合成见
     * `vibratoPresetList.resolveVibratoPresets`。
     */
    vibratoPreset: VibratoPreset;
    /**
     * 「直线」预设 —— 直线工具的固定起手预设。
     *
     * 直线工具就是"颤音工具 + 这个预设"（见 `STRAIGHT_VIBRATO_PRESET_ID`），
     * 因此它必须始终可用：即使活动预设被停用或列表被改得面目全非，直线工具
     * 也照画直线。由面板用 `systemVibratoPreset("straight")` 兜底解析后传入。
     */
    straightVibratoPreset: VibratoPreset;
    /**
     * 拖拽中环绕切换时**实际参与**的列表（已剔除被停用的预设）。
     *
     * 与 `vibratoPresetList` 分开：停用只影响"挑预设"，不影响"显示当前预设"。
     */
    vibratoPresetCycleList: readonly VibratoPreset[];
    /**
     * 拖拽中调参 / 切换后的上报（面板据此刷新 HUD）。
     *
     * 深度 / 速率只是本次手势的工作副本；预设切换的持久化由本钩子直接
     * dispatch，不经这里。
     */
    onVibratoDragStateChange?: (next: {
        presetId: string;
        depthCents: number;
        rateHz: number;
        adjusted: boolean;
        /** 指针的视口坐标，供 HUD 定位。 */
        clientX: number;
        clientY: number;
    }) => void;
    /** 拖拽结束：面板据此清掉 HUD。 */
    onVibratoDragEnd?: () => void;
    /** 右键菜单回调 */
    onContextMenu?: (x: number, y: number) => void;
    /** 播放头位置（秒）读取器，用于以播放头为中心缩放。播放中必须返回与
     *  绘制同源的视觉插值值（rAF 逐帧更新），不能用轮询的 store 滞后值——
     *  以滞后值锚定会让缩放提交时播放头跳变 δ·Δpx。 */
    getPlayheadSec?: () => number;
    /** 是否以播放头为中心缩放 */
    playheadZoomEnabled?: boolean;
    /** 参数编辑器左键按下时是否同步调整播放头 */
    paramEditorSeekPlayheadEnabled?: boolean;
    /** 参数值浮窗是否启用 */
    paramValuePopupEnabled?: boolean;
    /** 参数值浮窗预览回调 */
    onParamValuePreviewChange?: (
        next: {
            clientX: number;
            clientY: number;
            value: number;
            displayText?: string;
        } | null,
    ) => void;
    /** 是否启用绘制时音高吸附 */
    pitchSnapEnabled?: boolean;
    /** 音高吸附方式 */
    pitchSnapUnit?: "semitone" | "scale" | "midi_note";
    /** 音高吸附调式（支持内置与自定义） */
    projectScale?: ScaleLike;
    /**
     * Tempo Map 感知的音阶解析：给定绝对秒返回生效音阶。
     * 未提供时退化为全局 projectScale。
     */
    scaleAtSec?: (sec: number) => ScaleLike | undefined;
    /** 音高吸附容差（音分） */
    pitchSnapToleranceCents?: number;
    /** MIDI 音符吸附：给定工程秒与当前值，返回吸附后的音高（null = 不吸附）。 */
    midiSnapPitchAtSec?: (sec: number, value: number, toleranceSemitone: number) => number | null;
    /** 快捷键映射表 */
    keybindingMap?: KeybindingMap;
    /** 参数编辑操作回调 (op: selectAll, deselect, initialize, ...) */
    onEditAction?: (op: string) => void;
    /** 拖动方向限制 */
    dragDirection?: "free" | "x-only" | "y-only";
    /** 切换拖动方向的回调 */
    onCycleDragDirection?: (tool: "select" | "draw" | "vibrato") => void;
    /** 拖拽期间切换拖动方向的快捷键（触控板用户替代「拖拽中右键」） */
    cycleDragDirectionKb?: readonly Keybinding[];
    /**
     * 撤销栈深度读取器（后端权威镜像）。仅「边缘拉伸」手势在提交成功后
     * 用它登记选区步骤（撤销/重做恢复对应选区），其余操作不消费。
     */
    /** 选区拖拽时边缘平滑度（0-100%） */
    edgeSmoothnessPercent?: number;
    /** 选择拖拽/绘制进行中时，用于临时切换吸附按钮视觉 */
    onPitchSnapGestureActiveChange?: (active: boolean) => void;
    /** 形变控制线变化回调（null 表示隐藏；多选区时每段一条） */
    onMorphOverlayChange?: (next: ParamMorphOverlay[] | null) => void;
    /** 当前参数值域（用于振幅滚轮步进自适应） */
    currentParamRange?: { min: number; max: number };
}

/** Pointer input for the (currently pass-through) fine-adjust pointer state. */
export type FineAdjustedPointerInput = {
    clientX: number;
    clientY: number;
    ctrlKey: boolean;
    shiftKey: boolean;
    altKey: boolean;
    metaKey?: boolean;
    movementX?: number;
    movementY?: number;
};

export type FineAdjustedPointerState = {
    adjustedClientX: number;
    adjustedClientY: number;
};

/** Active amplitude-morph control-point drag. */
export type MorphDragState = {
    pointerId: number;
    /** 命中的控制线在 overlay 数组中的下标（多选区每段一条） */
    overlayIndex: number;
    pointKind: "left" | "mid1" | "mid2" | "right";
};

/** Active vibrato / line drag (see `vibratoStateRef`). */
export type VibratoDragState = {
    pointerId: number;
    startFrame: number;
    startValue: number;
    currentFrame: number;
    currentValue: number;
    mode: StrokeMode;
    /**
     * 本次手势当前所用的工具。
     *
     * 【为什么记在拖拽状态里，而不是读 `toolMode` 属性】拖拽期间工具会变：
     * 轮转落在直线预设上会切到直线工具，再轮转回来又切回颤音工具。而
     * 手势的键盘 / 侧键监听是在 `pointerdown` 时装上的，闭包捕获的是**那一刻**
     * 的 `toolMode` —— 用它做判断，第二次切换就会读到过期值，出现"画的是颤音、
     * 工具却停在直线"这种既非此也非彼的状态。手势自己记，就不会过期。
     */
    tool: DrawToolMode;
    /** 拖拽工作副本：预设 + 本次拖拽的深度 / 速率覆盖。 */
    working: VibratoDragWorking;
    shiftHeld: boolean;
    /** 不规则度的确定性种子：同一次拖拽内保持恒定，预览与提交才逐帧一致。 */
    seed: number;
};
