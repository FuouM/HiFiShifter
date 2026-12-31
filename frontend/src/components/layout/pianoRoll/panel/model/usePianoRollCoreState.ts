/**
 * Panel-wide base state of the piano-roll model: kernel host refs and invalidation,
 * session slice, keybindings, vibrato presets, tool menus and value previews,
 * plus the selected/root track lookups.
 */
import type { PitchMidiExportDraft } from "../../../pitchMidiExport/pitchMidiExportDraft";
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useAppDispatch, useAppSelector, useAppStore } from "../../../../../app/hooks";
import { useI18n } from "../../../../../i18n/I18nProvider";
import { persistUiSettings } from "../../../../../features/session/thunks/runtimeThunks";
import { setEdgeSmoothnessPercent } from "../../../../../features/session/slices/paramEditorPrefsSlice";
import {
    resolveDragDirection,
    resolveDragDirectionTool,
} from "../../../../../features/session/dragDirection";
import { useAppTheme } from "../../../../../theme/AppThemeProvider";
import { getWaveformColors } from "../../../../../theme/waveformColors";
import { isScaleKey } from "../../../../../utils/musicalScales";
import {
    firstBinding,
    isModifierActive,
    isNoneBinding,
} from "../../../../../features/keybindings/keybindingsSlice";
import { useNonPassiveWheel } from "../../../../../utils/useNonPassiveWheel";
import { wheelPolicyAllows } from "../../../../../utils/wheelPolicy";
import type { ScaleLike } from "../../../../../utils/musicalScales";
import { clamp } from "../../../timeline";
import { effectiveScaleAtSec } from "../../../../../utils/tempoMap";
import {
    isBlockSelectionActive,
    isRangeToolActive,
} from "../../../../../features/session/toolMode";
import { useLatestRef } from "../../useLatestRef";
import { resolveParamAxisUnit, supportsParamAxisUnit } from "../../paramAxisUnits";
import { isPanParam, resolvePanAxisDirection } from "../../paramPan";
import { pianoRollViewportBus } from "../../pianoRollViewportBus";
import { resolveMenuMaxHeight } from "../../../menuPlacement";
import {
    enabledVibratoPresets,
    resolveActiveVibratoPreset,
    resolveVibratoPresets,
    findVibratoPreset,
    systemVibratoPreset,
} from "../../../../../features/vibrato/vibratoPresetList";
import { STRAIGHT_VIBRATO_PRESET_ID } from "../../../../../features/vibrato/systemPresets";
import { vibratoPresetLabel } from "../../../vibrato/vibratoDialogLogic";
import {
    buildChildPitchOffsetCentsParam,
    buildChildPitchOffsetDegreesParam,
} from "../../childPitchOffsetParams";
import { subscribeDevicePixelRatio } from "../../../../../hooks/useDevicePixelRatio";
import type { ParamName } from "../../types";
import {
    selectKeybinding,
    selectKeybindings,
    selectMergedKeybindings,
} from "../../../../../features/keybindings/keybindingsSlice";
import { parseCustomScaleToken } from "../../../../../utils/scaleSelection";
import { type PianoRollKernelHost } from "../../kernel/host/pianoRollKernelHost";
import { useParamValueFormatter } from "../useParamValueFormatter";
import { pianoRollSessionEqual, selectPianoRollSession } from "../panelSessionSubscription";
import {
    selectActiveVibratoPresetId,
    selectBuiltinVibratoPresetOrder,
    selectDisabledVibratoPresetIds,
    selectVibratoBaseline,
    selectVibratoPresets,
} from "../../../../../features/session/selectors/presets";
import { selectPlayheadSec } from "../../../../../features/session/selectors/transport";

export function usePianoRollCoreState() {
    const dispatch = useAppDispatch();
    // 事件监听器内同步读取 session（如 selectClipParamRange 的 Clip 查找），
    // 避免闭包快照滞后。
    const store = useAppStore();
    const rafRef = useRef<number | null>(null);
    const visualPlayheadSecRef = useRef(selectPlayheadSec(store.getState()));
    // 视觉插值播放头读取器（与绘制同源）：缩放锚点必须使用它，不能用 33Hz
    // 轮询的 store 滞后值——播放中缩放以滞后值锚定会让播放头跳变 δ·Δpx。
    const getVisualPlayheadSec = useCallback(() => visualPlayheadSecRef.current, []);
    const rulerPlayheadLineRef = useRef<HTMLDivElement | null>(null);
    /** 标尺上的捕获区间带**容器**（几何由内核按段写，见宿主里的 captureBands）。 */
    const captureBandsRef = useRef<HTMLDivElement | null>(null);
    const rulerPlayheadHeadRef = useRef<HTMLDivElement | null>(null);
    /**
     * 内核宿主的稳定引用。
     *
     * 【为什么声明在这里】`invalidate`（紧随其后）要把标脏转交宿主，
     * 因此必须在它之前声明。放在下方原来的位置会让 `invalidate` 的闭包引用一个
     * 尚未初始化的 `const`（TDZ）——首次调用即抛 ReferenceError。
     */
    const hostRef = useRef<PianoRollKernelHost | null>(null);
    const drawRef = useRef<() => void>(() => {});
    /**
     * 请求重绘（所有会改变画面的数据/状态变更都经此入口）。
     *
     * 【为什么要转交宿主】曲线层在 GL 上，画面由**两个**渲染循环驱动：
     * 面板自己的 rAF（Canvas2D 细节层）与内核宿主的 rAF（GL 层）。只调度前者会让
     * GL 层永远停留在旧内容上——典型症状是"曲线数据到了但屏幕上不出现，直到滚动
     * 一下才显示"。因此标脏一律交给宿主：宿主的帧提交里会回调 `onFrame`
     * → `applyScrollLayers` → `drawRef.current()`，Canvas2D 与 GL 同帧一起刷新。
     *
     * 特殊说明：`drawRef.current()` 自身不调用 `invalidate()`，所以这条链不会自激。
     * 宿主尚未创建（挂载前 / 卸载后）时退回面板自己的 rAF，避免丢失首次绘制。
     */
    const invalidate = useCallback(() => {
        const host = hostRef.current;
        if (host != null) {
            host.invalidate();
            return;
        }
        if (rafRef.current != null) return;
        rafRef.current = requestAnimationFrame(() => {
            rafRef.current = null;
            drawRef.current();
        });
    }, []);

    /**
     * DPR 变化必须重绘主画布。
     *
     * `rasterize` 会按新 dpr 重设 backing store 与 CSS 尺寸，但**没有任何东西**
     * 会在纯 dpr 变化时触发重绘：`ResizeObserver` 观察的是 CSS 布局盒（dpr 变了
     * 尺寸也没变），而本组件的 `viewSize` 也保持不变。缺这条订阅时，换显示器或改
     * 系统缩放后主画布会一直用旧 dpr 的光栅化结果（发虚），直到某次滚动才恢复。
     * 标脏转交宿主，与 GL 层同帧刷新（见 `invalidate` 的说明）。
     */
    React.useEffect(() => subscribeDevicePixelRatio(() => invalidate()), [invalidate]);

    /**
     * 标尺播放头元素（竖线 / 倒三角）的挂载回调。
     *
     * 【为什么挂载时要请求一帧】位置只由内核在帧提交里写，而元素可能在**播放头
     * 静止**时被重建（面板重挂载 / 视图切换）：新节点没有任何 `left`，等价于
     * `left: auto` ⇒ 落在静态位置（左缘 = 工程起始处）。此时若没有任何东西弄脏帧
     * （暂停且不滚动），内核不会提交，元素就**停在工程起始处不动**。元素一出现就
     * 请求一帧，写入器随即按当前视口定位它（去重键含元素身份，见
     * `createPlayheadElementWriter`）。
     */
    const attachRulerPlayheadLine = useCallback((element: HTMLDivElement | null) => {
        rulerPlayheadLineRef.current = element;
        if (element !== null) hostRef.current?.invalidate();
    }, []);
    const attachRulerPlayheadHead = useCallback((element: HTMLDivElement | null) => {
        rulerPlayheadHeadRef.current = element;
        if (element !== null) hostRef.current?.invalidate();
    }, []);
    const { t, tf, tVars } = useI18n();
    const s = useAppSelector(selectPianoRollSession, pianoRollSessionEqual);
    /** Block selection is a select-family submode, not a third ToolMode. */
    const paramBlockToolActive = isBlockSelectionActive(s.toolMode, s.selectToolMode);
    /** 选择族 range 子模式；四点编辑 / 选区光标 / 边缘拉伸只属于它（见 isRangeToolActive）。 */
    const rangeToolActive = isRangeToolActive(s.toolMode, s.selectToolMode);

    // 工程会话切换：强制视口总线按当前工程内容重绘一次（跨工程投影保留契约
    // 的强制点，见 utils/timelineViewportBus.invalidate 的说明）。
    const projectSessionPath = s.project.path;
    React.useEffect(() => {
        pianoRollViewportBus.invalidate();
    }, [projectSessionPath]);
    const effectiveProjectScale = useMemo<ScaleLike>(
        () =>
            s.project.useCustomScale && s.project.customScale
                ? s.project.customScale.notes
                : s.project.baseScale,
        [s.project.baseScale, s.project.customScale, s.project.useCustomScale],
    );
    /**
     * 某秒位置生效的“工程音阶”（受 Tempo Map 音阶变化点影响）。
     * 无 Tempo Map 音阶覆盖时即为工程音阶。
     */
    const projectScaleAtSec = useCallback(
        (sec: number): ScaleLike | undefined =>
            effectiveScaleAtSec(s.tempoMap, sec, effectiveProjectScale),
        [s.tempoMap, effectiveProjectScale],
    );
    /**
     * 将音阶 token 解析为 ScaleLike。
     * `__project__` 在提供 `atSec` 时按该时刻的 Tempo Map 生效音阶解析，
     * 否则使用工程音阶（用于全局场景）。
     */
    const resolveScaleFromToken = useCallback(
        (scaleToken: string, atSec?: number): ScaleLike => {
            if (scaleToken === "__project__") {
                return atSec != null ? (projectScaleAtSec(atSec) ?? "C") : effectiveProjectScale;
            }

            const customScaleId = parseCustomScaleToken(scaleToken);
            if (customScaleId) {
                const preset = s.customScalePresets.find((item) => item.id === customScaleId);
                if (preset) {
                    return preset.notes;
                }
            }

            return isScaleKey(scaleToken) ? scaleToken : "C";
        },
        [effectiveProjectScale, projectScaleAtSec, s.customScalePresets],
    );
    const editParam = s.editParam as ParamName;
    /**
     * `editParam` 的 ref 镜像。
     *
     * 【为什么需要】宿主在**挂载时创建一次**（长生命周期），其回调（`onFrame` /
     * `onScrollTopFrame`）里无法直接读到最新的 `editParam`——闭包捕获的是挂载时的
     * 值，切换参数后回调仍按旧参数换算视口，会出现"切了参数但竖向位置按上一个参数
     * 映射"的错位。ref 每次渲染刷新，回调现读即最新。
     */
    const editParamRef = useLatestRef(editParam);
    // pitchSnapOpen 已在顶部工具栏 JSX 内声明和使用，无需重复声明
    // pianoRoll.copy/cut/paste 的复制/剪切/粘贴已由全局路由统一派发到
    // handleEditOp，本地不再需要键位匹配（见 useKeybindings/focusRouting）。
    const prVerticalZoomKb = useAppSelector((state) =>
        selectKeybinding(state, "modifier.pianoRollVerticalZoom"),
    );
    const horizontalZoomKb = useAppSelector((state) =>
        selectKeybinding(state, "modifier.horizontalZoom"),
    );
    const scrollHorizontalKb = useAppSelector((state) =>
        selectKeybinding(state, "modifier.scrollHorizontal"),
    );
    const scrollVerticalKb = useAppSelector((state) =>
        selectKeybinding(state, "modifier.scrollVertical"),
    );
    const scrollbarZoomKb = useAppSelector((state) =>
        selectKeybinding(state, "modifier.scrollbarZoom"),
    );
    const pianoKeysVerticalScrollKb = useAppSelector((state) =>
        selectKeybinding(state, "modifier.pianoKeysVerticalScroll"),
    );
    const pianoKeysVerticalZoomKb = useAppSelector((state) =>
        selectKeybinding(state, "modifier.pianoKeysVerticalZoom"),
    );
    const paramMorphKb = useAppSelector((state) => selectKeybinding(state, "modifier.paramMorph"));
    // 多选区修饰键（默认 ⌘/Ctrl）：按住拖动追加一段选区，按住点击取消该段
    const paramMultiSelectKb = useAppSelector((state) =>
        selectKeybinding(state, "modifier.paramMultiSelect"),
    );
    const paramRangeSelectKb = useAppSelector((state) =>
        selectKeybinding(state, "modifier.paramRangeSelect"),
    );
    const paramFineAdjustKb = useAppSelector((state) =>
        selectKeybinding(state, "modifier.paramFineAdjust"),
    );
    // 边缘平滑度滑块的滚轮步进：React 17+ 的根容器 wheel 监听是 passive，
    // JSX onWheel 里的 preventDefault 无效（伴随干预警告），必须走原生
    // 非 passive 监听（与主画布滚轮路径同模式）。
    //
    // 【修饰键必须读 `e` 本身】这里拿到的是**原生** WheelEvent（见
    // `useNonPassiveWheel` 的说明），`ctrlKey/shiftKey/altKey` 就在它自己身上。
    // 曾经写的是 `e.nativeEvent`（那是 React 合成事件的取法），原生事件没有这个
    // 属性，取到 undefined 之后 `isModifierActive` 读 `ctrlKey` 直接抛异常 ——
    // 处理器在第一行就炸，后面的 dispatch 从未执行，表现为**滚轮完全无效**。
    const attachEdgeSmoothnessWheel = useNonPassiveWheel<HTMLInputElement>((e) => {
        if (!wheelPolicyAllows(e.currentTarget as Element, "auto")) return;
        e.preventDefault();
        const fine = isModifierActive(paramFineAdjustKb, e);
        const step = fine ? 1 : 5;
        const dir = e.deltaY < 0 ? 1 : -1;
        const next = clamp(Math.round(s.edgeSmoothnessPercent) + dir * step, 0, 100);
        dispatch(setEdgeSmoothnessPercent(next));
        void dispatch(persistUiSettings());
    });
    // 参数选区边缘拉伸的修饰键。与时间轴 clip 边缘的 `modifier.clipStretch`
    // **分离**（两个表面各自独立改绑），只用于选择工具下的选区边缘拉伸。
    const stretchKb = useAppSelector((state) => selectKeybinding(state, "modifier.paramStretch"));
    const vibratoAmplitudeAdjustKb = useAppSelector((state) =>
        selectKeybinding(state, "modifier.vibratoAmplitudeAdjust"),
    );
    const vibratoFrequencyAdjustKb = useAppSelector((state) =>
        selectKeybinding(state, "modifier.vibratoFrequencyAdjust"),
    );
    const vibratoDragAmplitudeIncreaseKb = useAppSelector((state) =>
        selectKeybinding(state, "pianoRoll.vibratoDragAmplitudeIncrease"),
    );
    const vibratoDragAmplitudeDecreaseKb = useAppSelector((state) =>
        selectKeybinding(state, "pianoRoll.vibratoDragAmplitudeDecrease"),
    );
    const vibratoDragFrequencyIncreaseKb = useAppSelector((state) =>
        selectKeybinding(state, "pianoRoll.vibratoDragFrequencyIncrease"),
    );
    const vibratoDragFrequencyDecreaseKb = useAppSelector((state) =>
        selectKeybinding(state, "pianoRoll.vibratoDragFrequencyDecrease"),
    );
    // 拖拽颤音时切换预设（默认 `,` / `.`）。只在拖拽期间生效 —— 这两个动作的
    // `scopedContext` 是 `pianoRollVibratoDrag`，全局派发器不会执行它们。
    const vibratoPresetPrevKb = useAppSelector((state) =>
        selectKeybinding(state, "pianoRoll.vibratoPresetPrev"),
    );
    const vibratoPresetNextKb = useAppSelector((state) =>
        selectKeybinding(state, "pianoRoll.vibratoPresetNext"),
    );
    const vibratoPresetUserList = useAppSelector(selectVibratoPresets);
    const activeVibratoPresetId = useAppSelector(selectActiveVibratoPresetId);
    /** 「摆放方式」：添加颤音的参数（存在设置里，与预设无关）。 */
    const vibratoBaseline = useAppSelector(selectVibratoBaseline);
    const disabledVibratoPresetIds = useAppSelector(selectDisabledVibratoPresetIds);
    const builtinVibratoPresetOrder = useAppSelector(selectBuiltinVibratoPresetOrder);
    const resolvedVibratoPresets = useMemo(
        () => resolveVibratoPresets(vibratoPresetUserList, builtinVibratoPresetOrder).all,
        [vibratoPresetUserList, builtinVibratoPresetOrder],
    );
    /**
     * 可选（未被停用）的预设：工具栏下拉只列这些，拖拽中的循环切换也只在这些里绕。
     *
     * 停用名单之外的用途仍走全量 `resolvedVibratoPresets` —— HUD 要按 id 找到
     * 正在用的预设（它可能已被停用），「重置到直线」也要能找到直线预设。
     */
    const enabledVibratoPresetList = useMemo(
        () => enabledVibratoPresets(resolvedVibratoPresets, disabledVibratoPresetIds),
        [resolvedVibratoPresets, disabledVibratoPresetIds],
    );
    const activeVibratoPreset = useMemo(
        () => resolveActiveVibratoPreset(resolvedVibratoPresets, activeVibratoPresetId),
        [resolvedVibratoPresets, activeVibratoPresetId],
    );
    /**
     * 直线工具的固定起手预设。
     *
     * 从全量列表里找，**找不到就用出厂那份兜底**（`systemVibratoPreset` 自带构造）：
     * 直线工具不依赖用户是否停用了直线预设 —— 停用只影响"怎么挑预设"，不该让
     * 一个工具失去它唯一的工作方式。
     */
    const straightVibratoPreset = useMemo(
        () =>
            findVibratoPreset(resolvedVibratoPresets, STRAIGHT_VIBRATO_PRESET_ID) ??
            systemVibratoPreset("straight"),
        [resolvedVibratoPresets],
    );
    /**
     * 拖拽 HUD 的内容。`null` = 没在拖。
     *
     * 用一个本地 state 而不是 ref：HUD 要跟着切换预设 / 滚轮调参实时刷新。
     */
    const canvasRef = useRef<HTMLCanvasElement | null>(null);
    const [vibratoDragHud, setVibratoDragHudState] = useState<{
        presetId: string;
        depthCents: number;
        rateHz: number;
        adjusted: boolean;
        clientX: number;
        clientY: number;
        /** 画布容器 rect 快照（随 HUD 同帧采集，与 paramValuePreview 同一口径）。 */
        rectLeft: number;
        rectTop: number;
    } | null>(null);
    /** 落地时顺手快照画布 rect：渲染期（EditorArea）不再量 getBoundingClientRect。 */
    const setVibratoDragHud = useCallback(
        (
            hud: {
                presetId: string;
                depthCents: number;
                rateHz: number;
                adjusted: boolean;
                clientX: number;
                clientY: number;
            } | null,
        ) => {
            if (!hud) {
                setVibratoDragHudState(null);
                return;
            }
            const rect = canvasRef.current?.getBoundingClientRect();
            setVibratoDragHudState({
                ...hud,
                rectLeft: rect?.left ?? 0,
                rectTop: rect?.top ?? 0,
            });
        },
        [],
    );
    /**
     * 颤音窗口是否打开。
     *
     * 参数编辑器自己持有这个状态（不走 `hifi:openEditDialog`）：那个通道是给
     * 「一次性参数对话框」用的，而颤音窗口是常驻的预设库，菜单栏的「管理预设…」
     * 与这里的右键 / 工具栏入口共用同一个对话框组件。
     */
    const [vibratoDialogOpen, setVibratoDialogOpen] = useState(false);
    /** 音高线导出弹窗的草稿；非空 = 弹窗打开。 */
    const [pitchMidiExportDraft, setPitchMidiExportDraft] = useState<PitchMidiExportDraft | null>(
        null,
    );
    /** 打开时要编辑哪一条；`null` = 按当前活动预设播种。 */
    const [vibratoInitialPresetId, setVibratoInitialPresetId] = useState<string | null>(null);
    /**
     * 这次打开是哪一面：`"apply"` = 「添加颤音」（带套用预览 / 提取 / 应用），
     * `"manage"` = 「管理预设…」（纯预设库）。
     *
     * 【为什么必须有它】窗口有两副面孔，而"从哪个入口进来的"只有宿主知道。窗口自己
     * 不该去猜"我是被打开发动机是什么"—— 于是宿主把结论（有没有选区宿主）直接告诉它：
     * `apply` 才传 `applyTarget`，`manage` 不传，窗口据此收起全部套用专属能力。
     */
    const [vibratoDialogMode, setVibratoDialogMode] = useState<"apply" | "manage">("manage");
    /**
     * 窗口的"会话号"：每次打开自增并作为组件的 `key`。
     *
     * 窗口借此**重新挂载** —— 草稿回到播种值、预览页签与两把纵轴复位、选区帧值重取。
     * 用 key 而不是 effect 内重置，是为了不在 effect 里同步 setState（那会级联渲染，
     * 也被 lint 禁止）。这一条替代了合并前"应用弹窗的会话号 + 管理器的播种闸"两套机制。
     */
    const [vibratoDialogSession, setVibratoDialogSession] = useState(0);

    /**
     * 打开颤音窗口。
     *
     * @param mode 哪一面（决定要不要给选区宿主，见 `vibratoDialogMode`）。
     * @param initialPresetId 打开时编辑哪一条；省略 = 当前活动预设。
     */
    const openVibratoDialog = useCallback(
        (mode: "apply" | "manage" = "manage", initialPresetId?: string) => {
            setVibratoDialogMode(mode);
            setVibratoInitialPresetId(initialPresetId ?? null);
            setVibratoDialogSession((session) => session + 1);
            setVibratoDialogOpen(true);
        },
        [],
    );

    /**
     * 工具菜单里「颤音预设」二级面板中**预设列表**的最大高度。
     *
     * 预设列表从独立的下拉搬进子菜单后，高度仍需按锚点在**本面板内**的位置算
     * （见 `resolveMenuMaxHeight`）：面板可停靠在窗口任意高度，按视口取上限会让
     * 列表伸出面板之外。锚点用绘制类型工具按钮（预设入口就在它的菜单里）。
     */
    const [presetFlyoutMaxHeight, setPresetFlyoutMaxHeight] = useState(320);
    // 拖动方向循环切换键：拖拽进行中按下可即时切换本次拖拽方向（触控板替代右键）。
    const cycleDragDirectionKb = useAppSelector((state) =>
        selectKeybindings(state, "pianoRoll.cycleDragDirection"),
    );
    // 工具菜单里三项各自的快捷键：把绑定显示在菜单上，用户不必去设置里查。
    const drawToolKb = useAppSelector((state) => selectKeybindings(state, "mode.drawTool"));
    const selectToolKb = useAppSelector((state) => selectKeybindings(state, "mode.selectTool"));
    const blockSelectionKb = useAppSelector((state) =>
        selectKeybindings(state, "mode.toggleBlockSelection"),
    );
    const lineToolKb = useAppSelector((state) => selectKeybindings(state, "mode.lineTool"));
    const vibratoToolKb = useAppSelector((state) => selectKeybindings(state, "mode.vibratoTool"));
    const mergedKeybindings = useAppSelector(selectMergedKeybindings);
    // 是否按住切换吸附的修饰键（临时切换吸附时用于高亮显示）
    const [snapToggleHeld, setSnapToggleHeld] = useState(false);
    // 仅在参数编辑实际操作期间（选择拖拽/绘制）参与临时吸附视觉切换
    const [snapGestureActive, setSnapGestureActive] = useState(false);
    const [hoveredReferenceRootTrackId, setHoveredReferenceRootTrackId] = useState<string | null>(
        null,
    );

    useEffect(() => {
        // 修饰键手势只有一个绑定，取主绑定（见 types.ts 的 KeybindingMap）。
        const kb = firstBinding(mergedKeybindings["modifier.clipNoSnap"]);
        if (!kb || isNoneBinding(kb)) return;
        const onKey = (e: KeyboardEvent) => {
            const active = isModifierActive(kb, e);
            setSnapToggleHeld(active);
        };
        window.addEventListener("keydown", onKey as EventListener);
        window.addEventListener("keyup", onKey as EventListener);
        // also track blur to clear state
        const onBlur = () => setSnapToggleHeld(false);
        window.addEventListener("blur", onBlur);
        return () => {
            window.removeEventListener("keydown", onKey as EventListener);
            window.removeEventListener("keyup", onKey as EventListener);
            window.removeEventListener("blur", onBlur);
        };
    }, [mergedKeybindings]);
    const { mode: themeMode, fontFamily } = useAppTheme();
    const waveformColors = useMemo(() => getWaveformColors(themeMode, "piano-roll"), [themeMode]);

    const effectivePitchSnapVisual =
        snapGestureActive && snapToggleHeld ? !s.pitchSnapEnabled : s.pitchSnapEnabled;

    // 右键编辑菜单状态
    const [ctxMenu, setCtxMenu] = useState<{ x: number; y: number } | null>(null);
    const [drawToolMenuOpen, setDrawToolMenuOpen] = useState(false);
    const [selectToolMenuOpen, setSelectToolMenuOpen] = useState(false);
    /**
     * 工具栏下拉的**锚点**与**面板** ref 必须分开。
     *
     * 【为什么】面板经 `AppAnchoredMenu` 挂到 `document.body` 下，不再是锚点的
     * DOM 后代 —— 用锚点的 ref 做 `contains` 判定会永远为假，于是"点菜单里的项"
     * 会被当成"点了外面"，菜单在选中前就被关掉。
     */
    const drawToolMenuAnchorRef = useRef<HTMLDivElement | null>(null);
    const drawToolMenuRef = useRef<HTMLDivElement | null>(null);
    const selectToolMenuAnchorRef = useRef<HTMLDivElement | null>(null);
    const selectToolMenuRef = useRef<HTMLDivElement | null>(null);
    const [pitchSnapMenuOpen, setPitchSnapMenuOpen] = useState(false);
    const pitchSnapMenuAnchorRef = useRef<HTMLDivElement | null>(null);
    const pitchSnapMenuRef = useRef<HTMLDivElement | null>(null);
    const [paramValuePreview, setParamValuePreview] = useState<{
        clientX: number;
        clientY: number;
        value: number;
        displayText?: string;
        /** 画布容器 rect 快照（随读数同帧采集，见下方合帧注释）。 */
        rectLeft: number;
        rectTop: number;
    } | null>(null);

    /**
     * 纵轴标尺的悬浮读数（`弹出展示参数` 在左轴上的形态）。
     *
     * 【为什么与 `paramValuePreview` 分开】那个浮窗挂**曲线画布**的坐标系
     * （`canvasRef` 的 rect），本浮窗挂轴列（`axisWrapRef` 的 rect）。两者坐标系
     * 不同，混用会让浮窗横向偏出 56px 宽的轴列。
     */
    const [axisValuePreview, setAxisValuePreview] = useState<{
        clientX: number;
        clientY: number;
        text: string;
        /** 轴列容器 rect 快照（随读数同帧采集，见 usePianoRollAxisInteractions）。 */
        rectLeft: number;
        rectTop: number;
    } | null>(null);

    /**
     * 当前参数的纵轴展示单位（音量 / 动态支持倍率 ↔ dB 切换）。
     *
     * 一个值同时喂给三处：GL 刻度标签（经 `buildGridSpec`）、参数线悬浮浮窗
     * （`formatParamValuePreview`）、纵轴标尺悬浮浮窗。三者必须同源，否则同一位
     * 置会出现"刻度写 −6、浮窗写 0.501"的自相矛盾读数。
     */
    const editParamAxisUnit = resolveParamAxisUnit(s.paramAxisUnits, editParam);
    /** 当前参数的左轴是否可切换展示单位（决定光标与点击切换提示）。 */
    const axisUnitToggleAvailable = supportsParamAxisUnit(editParam);
    const editParamAxisDirection = resolvePanAxisDirection(s.paramAxisDirections, editParam);
    // 声像参数没有单位角标，但整列轴仍可点击切换 L/R 方向；方向变化本身由
    // 刻度字母上下互换表达，不再额外渲染文字指示。
    const axisToggleAvailable = axisUnitToggleAvailable || isPanParam(editParam);

    const formatParamValuePreview = useParamValueFormatter({
        editParam,
        axisUnit: editParamAxisUnit,
        tf,
    });

    const currentDrawTool = s.drawToolMode;
    const selectToolButtonTitle =
        s.selectToolMode === "block" ? tf("select_tool_block") : tf("select_tool_range");
    const drawToolButtonTitle =
        currentDrawTool === "vibrato"
            ? // 颤音工具下把当前预设一并报出来：预设按钮已经并进右键菜单，
              // 工具按钮的 tooltip 是"接下来会画出什么"的最后一块可扫读信息。
              `${tf("vibrato_draw_tool")}: ${vibratoPresetLabel(activeVibratoPreset, tf)}`
            : currentDrawTool === "line"
              ? tf("line_draw_tool")
              : tf("draw_tool");
    // 当前工具用哪份方向字段、生效的是哪个方向：由 `features/session/dragDirection`
    // 统一解析（工具栏按钮与手势层读同一份，测试也不必再抄一遍三目）。
    const activeDragDirection = resolveDragDirection(s);
    const activeDragDirectionTool = resolveDragDirectionTool(s);

    /* 绘制 / 选择两个手写菜单的关闭逻辑。音高吸附的菜单是声明式的（items + onClose），
       关闭由 AppAnchoredMenu 接管 —— 同一个开关状态有两个写者只会让"谁关的"说不清。 */
    useEffect(() => {
        if (!drawToolMenuOpen && !selectToolMenuOpen) return;
        const onPointerDown = (e: PointerEvent) => {
            const target = e.target as Node | null;
            if (drawToolMenuRef.current?.contains(target)) return;
            if (selectToolMenuRef.current?.contains(target)) return;
            setDrawToolMenuOpen(false);
            setSelectToolMenuOpen(false);
        };
        const onKeyDown = (e: KeyboardEvent) => {
            if (e.key === "Escape") {
                setDrawToolMenuOpen(false);
                setSelectToolMenuOpen(false);
            }
        };
        window.addEventListener("pointerdown", onPointerDown, true);
        window.addEventListener("keydown", onKeyDown, true);
        return () => {
            window.removeEventListener("pointerdown", onPointerDown, true);
            window.removeEventListener("keydown", onKeyDown, true);
        };
    }, [drawToolMenuOpen, selectToolMenuOpen]);

    /** 量一次预设列表的最大高度（锚点 / 面板缺失时返回 null）。 */
    const measurePresetFlyoutMaxHeight = useCallback((): number | null => {
        const anchor = drawToolMenuAnchorRef.current;
        const container = paramEditorRef.current;
        if (!anchor || !container) return null;
        const anchorRect = anchor.getBoundingClientRect();
        const containerRect = container.getBoundingClientRect();
        return resolveMenuMaxHeight({
            anchorBottom: anchorRect.bottom,
            containerTop: containerRect.top,
            containerBottom: containerRect.bottom,
        });
    }, []);

    // 工具菜单开着时窗口缩放、或面板被拖动分隔条改变大小，都要重算预设列表的
    // 可用高度。setState 放在回调里（而不是 effect 体内同步调用），避免级联渲染。
    useEffect(() => {
        if (!drawToolMenuOpen) return;
        const update = () => {
            const maxHeight = measurePresetFlyoutMaxHeight();
            if (maxHeight != null) setPresetFlyoutMaxHeight(maxHeight);
        };
        update();
        window.addEventListener("resize", update);
        const observer = new ResizeObserver(update);
        if (paramEditorRef.current) observer.observe(paramEditorRef.current);
        return () => {
            window.removeEventListener("resize", update);
            observer.disconnect();
        };
    }, [drawToolMenuOpen, measurePresetFlyoutMaxHeight]);

    // ── MIDI 拖放到参数编辑器（文件浏览器拖拽 + Tauri 系统文件拖放）────────
    // 与“导入 MIDI”按钮同属参数编辑器场景：导入目标默认 Pitch Param，并持久化
    // 到 midiImportTargetParamEditor（与按钮共用同一设置项）。
    const paramEditorRef = useRef<HTMLDivElement | null>(null);

    const effectiveSelectedTrackId = useMemo(() => {
        if (s.selectedTrackId) return s.selectedTrackId;
        const clipId = s.selectedClipId;
        if (!clipId) return null;
        const clip = s.clips.find((c) => c.id === clipId);
        return clip?.trackId ?? null;
    }, [s.selectedTrackId, s.selectedClipId, s.clips]);

    const selectedTrack = useMemo(() => {
        if (!effectiveSelectedTrackId) return null;
        return s.tracks.find((track) => track.id === effectiveSelectedTrackId) ?? null;
    }, [effectiveSelectedTrackId, s.tracks]);

    const selectedIsChildTrack = Boolean(selectedTrack?.parentId);

    const childPitchOffsetCentsParam = useMemo(() => {
        if (!effectiveSelectedTrackId || !selectedIsChildTrack) return null;
        return buildChildPitchOffsetCentsParam(effectiveSelectedTrackId);
    }, [effectiveSelectedTrackId, selectedIsChildTrack]);

    const childPitchOffsetDegreesParam = useMemo(() => {
        if (!effectiveSelectedTrackId || !selectedIsChildTrack) return null;
        return buildChildPitchOffsetDegreesParam(effectiveSelectedTrackId);
    }, [effectiveSelectedTrackId, selectedIsChildTrack]);

    return {
        activeDragDirection,
        activeDragDirectionTool,
        activeVibratoPreset,
        activeVibratoPresetId,
        attachEdgeSmoothnessWheel,
        attachRulerPlayheadHead,
        attachRulerPlayheadLine,
        axisToggleAvailable,
        axisUnitToggleAvailable,
        axisValuePreview,
        blockSelectionKb,
        canvasRef,
        captureBandsRef,
        childPitchOffsetCentsParam,
        childPitchOffsetDegreesParam,
        ctxMenu,
        currentDrawTool,
        cycleDragDirectionKb,
        dispatch,
        drawRef,
        drawToolButtonTitle,
        drawToolKb,
        drawToolMenuAnchorRef,
        drawToolMenuOpen,
        drawToolMenuRef,
        editParam,
        editParamAxisDirection,
        editParamAxisUnit,
        editParamRef,
        effectivePitchSnapVisual,
        effectiveProjectScale,
        effectiveSelectedTrackId,
        enabledVibratoPresetList,
        fontFamily,
        formatParamValuePreview,
        getVisualPlayheadSec,
        horizontalZoomKb,
        hostRef,
        hoveredReferenceRootTrackId,
        invalidate,
        lineToolKb,
        mergedKeybindings,
        openVibratoDialog,
        paramBlockToolActive,
        paramEditorRef,
        paramFineAdjustKb,
        paramMorphKb,
        paramMultiSelectKb,
        paramRangeSelectKb,
        paramValuePreview,
        pianoKeysVerticalScrollKb,
        pianoKeysVerticalZoomKb,
        pitchMidiExportDraft,
        pitchSnapMenuAnchorRef,
        pitchSnapMenuOpen,
        pitchSnapMenuRef,
        prVerticalZoomKb,
        presetFlyoutMaxHeight,
        projectScaleAtSec,
        rafRef,
        rangeToolActive,
        resolveScaleFromToken,
        resolvedVibratoPresets,
        rulerPlayheadHeadRef,
        rulerPlayheadLineRef,
        s,
        scrollHorizontalKb,
        scrollVerticalKb,
        scrollbarZoomKb,
        selectToolButtonTitle,
        selectToolKb,
        selectToolMenuAnchorRef,
        selectToolMenuOpen,
        selectToolMenuRef,
        selectedIsChildTrack,
        setAxisValuePreview,
        setCtxMenu,
        setDrawToolMenuOpen,
        setHoveredReferenceRootTrackId,
        setParamValuePreview,
        setPitchMidiExportDraft,
        setPitchSnapMenuOpen,
        setSelectToolMenuOpen,
        setSnapGestureActive,
        setVibratoDialogOpen,
        setVibratoDragHud,
        snapToggleHeld,
        store,
        straightVibratoPreset,
        stretchKb,
        t,
        tVars,
        tf,
        themeMode,
        vibratoAmplitudeAdjustKb,
        vibratoBaseline,
        vibratoDialogMode,
        vibratoDialogOpen,
        vibratoDialogSession,
        vibratoDragAmplitudeDecreaseKb,
        vibratoDragAmplitudeIncreaseKb,
        vibratoDragFrequencyDecreaseKb,
        vibratoDragFrequencyIncreaseKb,
        vibratoDragHud,
        vibratoFrequencyAdjustKb,
        vibratoInitialPresetId,
        vibratoPresetNextKb,
        vibratoPresetPrevKb,
        vibratoToolKb,
        visualPlayheadSecRef,
        waveformColors,
    };
}

export type PianoRollCoreStateResult = ReturnType<typeof usePianoRollCoreState>;
