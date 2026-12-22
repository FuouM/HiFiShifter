import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { registerDragAbort } from "../../../utils/gestureFocusGuard";
import type { GridSize, TimelineSnapSettings } from "../../../features/session/sessionTypes";
import type { ScaleLike } from "../../../utils/musicalScales";
import { useNonPassiveWheel } from "../../../utils/useNonPassiveWheel";
import { wheelPolicyAllows } from "../../../utils/wheelPolicy";
import type { CustomScalePreset } from "../../../utils/customScales";
import {
    clampDenominator,
    createTempoPointAt,
    formatTempoBpm,
    formatTimeSignature,
    parseTempoPointText,
    previousScaleAtSec,
    applyWheelToTempoText,
    removeTempoPoint,
    tempoMapSegments,
    tempoPointFlagLabel,
    tempoPointScaleShortLabel,
    updateTempoPoint,
} from "../../../utils/tempoMap";
import type { TempoMap, TempoPoint, TempoMapScaleData } from "../../../utils/tempoMap";
import { formatTemplate } from "../../../i18n/format";
import type { TimeFormatContext, TimeUnit, TimeUnitChoice } from "./timeFormat";
import { type TimeValueFormatContext } from "./timeValueText";
import { computeEffectiveSnap } from "../../../utils/timelineSnapping";
import { publishFadeRichTooltip } from "./fadeTooltipText";
import { useAppSelector } from "../../../app/hooks";
import { isModifierActive, selectKeybinding } from "../../../features/keybindings/keybindingsSlice";
import { TempoFlagInlineInput } from "./tempoMapRuler/TempoFlagInlineInput";
import { TempoPointDialog } from "./tempoMapRuler/TempoPointDialog";
import {
    collectVisibleTempoFlags,
    isTempoFlagFullyOffscreen,
    previousTimeSignatureAt,
    resolveTempoBaseFallback,
    scaleLikeLabel,
    tempoFlagTooltipRows,
} from "./tempoMapRuler/tempoFlagText";
import { useTempoFlagDrag } from "./tempoMapRuler/useTempoFlagDrag";
import { useTempoSnapPosition } from "./tempoMapRuler/useTempoSnapPosition";

/** Tempo Map 行高度（不含分隔线）。 */
export const TEMPO_ROW_HEIGHT_PX = 17;

/**
 * “输入状态下拖动标签”的意图判定容差（px）：
 * 标签输入框内按住左键拖动时，只要指针保持在输入框边界（含该容差）
 * 以内，就保持 TextBox 的“选中内容”行为 —— 无论拖了多远（长标签
 * 的全选等操作不会被误判）；一旦指针明显越出输入框边界，才判定用户
 * 意图为“拖动标签”。比单纯的距离阈值更智能：输入框内部的任意距离
 * 拖动都属于选中文本，越出边界则几乎不可能还是“选中内容”的意图。
 */
const INLINE_DRAG_TO_MOVE_BOUNDARY_MARGIN_PX = 10;

export interface TempoPointEditRequest {
    /** 编辑已有变化点（为 null 表示新建）。 */
    pointId: string | null;
    /** 新建点的位置（秒）；编辑已有变化点时忽略。 */
    positionSec: number | null;
    /** 对话框初始焦点。 */
    focus: "tempo" | "timeSignature" | "scale" | null;
    /**
     * 编辑已有变化点的方式：`dialog` = 弹出“速度映射变化点”编辑窗口
     * （默认）；`inline` = 直接进入标签的输入编辑状态（悬浮标签双击）。
     */
    mode?: "dialog" | "inline";
}

interface TempoMapRulerRowProps {
    tempoMap: TempoMap | null;
    visible: boolean;
    pxPerSec: number;
    scrollLeft: number;
    viewportWidth: number;
    projectSec: number;
    grid: GridSize;
    snapEnabled: boolean;
    /** 完整吸附/网格设置（与工具栏一致）。 */
    snapSettings?: TimelineSnapSettings;
    /** 工程基准 BPM / 每小节拍数 / 拍号分母（无 Tempo Map 时新建首点用）。 */
    fallbackBpm: number;
    fallbackBeatsPerBar: number;
    fallbackDenominator?: number;
    /** 工程音阶（跟随工程音阶时显示用）。 */
    projectScale: ScaleLike | null;
    projectScaleName?: string;
    customScalePresets: readonly CustomScalePreset[];
    /** 时间单位与上下文（变化点 ToolTip 的“位置”行按用户主/副时间单位显示）。 */
    primaryUnit: TimeUnit;
    secondaryUnit: TimeUnitChoice;
    timeContext: TimeFormatContext;
    t: (key: string) => string;
    /** 本地即时更新（拖动过程中频繁调用，仅更新 Redux，不同步后端）。 */
    onChange: (next: TempoMap | null) => void;
    /** 离散提交（对话框确认、右键菜单、拖拽结束），同步后端。 */
    onCommit: (next: TempoMap | null) => void;
    /** 由时间标尺右键菜单 / 悬浮标签发出的编辑/新建请求。 */
    editRequest: TempoPointEditRequest | null;
    onEditRequestHandled: () => void;
    /** 编辑对话框打开/关闭通知（用于抑制标尺悬浮时间提示）。 */
    onDialogOpenChange?: (open: boolean) => void;
    /**
     * 内联输入框显示在视口左侧（覆盖悬浮标签位置）的状态通知：
     * 仅当双击悬浮标签（其管辖旗帜在画面外）进入编辑时才为 true；
     * 双击画面内的固定标签进入编辑时为 false —— 悬浮标签保持显示。
     */
    onFloatingInlineEditChange?: (overlaying: boolean) => void;
    /**
     * 变化点交互（悬停或拖拽）状态通知：为 true 时时间标尺应抑制自己的悬浮时间
     * 提示 —— 此时已经有一个内容更丰富的变化点提示，两个气泡叠在一起既看不清也
     * 互相遮挡。
     */
    onTempoInteractionChange?: (active: boolean) => void;
    /**
     * 本面板的视口总线订阅（`timelineViewportBus` / `pianoRollViewportBus`）。
     *
     * 【为什么必须由面板注入而不是直接用模块单例】标尺被时间轴与参数编辑器**共用**，
     * 而两个面板各持一条总线（互不干扰，见 `createViewportBus` 的说明）。拖拽期间的
     * 视口重放必须跟着**本面板**的视口走（见下方 replay effect），订阅错总线等于
     * 永远收不到通知。
     */
    subscribeViewport?: (listener: (scrollLeft: number, pxPerSec: number) => void) => () => void;
}

// ────────────────────────────────────────────────────────────────────────────
// Tempo Map 标尺行
// ────────────────────────────────────────────────────────────────────────────

export const TempoMapRulerRow: React.FC<TempoMapRulerRowProps> = ({
    tempoMap,
    visible,
    pxPerSec,
    scrollLeft,
    viewportWidth,
    projectSec,
    grid,
    snapEnabled,
    snapSettings,
    fallbackBpm,
    fallbackBeatsPerBar,
    fallbackDenominator,
    projectScale,
    projectScaleName,
    customScalePresets,
    primaryUnit,
    secondaryUnit,
    timeContext,
    t,
    onChange,
    onCommit,
    editRequest,
    onEditRequestHandled,
    onDialogOpenChange,
    onTempoInteractionChange,
    onFloatingInlineEditChange,
    subscribeViewport,
}) => {
    const [selectedId, setSelectedId] = useState<string | null>(null);
    /** 旗帜内联编辑（双击蓝色标签 → 原地 TextBox）。 */
    const [editingPointId, setEditingPointId] = useState<string | null>(null);
    const [editingText, setEditingText] = useState("");
    const [dialogState, setDialogState] = useState<{
        seq: number;
        pointId: string | null;
        point: TempoPoint | null;
        isFirst: boolean;
        focus: "tempo" | "timeSignature" | "scale" | null;
        /** 新建点暂存：对话框确认时一次性提交；取消不产生任何数据。 */
        pendingCreate: boolean;
        pendingPositionSec: number | null;
        pendingBaseMap: TempoMap | null;
    } | null>(null);
    /** 指针悬停中的变化点 id（与拖拽一起构成"交互中"）。 */
    const [hoveredFlagId, setHoveredFlagId] = useState<string | null>(null);
    /**
     * 变化点旗帜 DOM（按 id）。
     *
     * 【为什么要元素表】富提示必须挂在**收到 pointerdown 的那个元素**上：按下时
     * AppTooltip 会把"当前元素"固定下来并跟随光标，拖拽中即使指针离开旗帜也继续
     * 读取它的内容。此前提示字符串挂在旗帜内部的标签 `<div>` 上，指针按在外层
     * （1px 竖线 / 内边距）时固定的就不是它，拖拽期间内容不再更新。
     */
    const flagElementsRef = useRef(new Map<string, HTMLElement>());
    const setFlagElement = useCallback((id: string, element: HTMLElement | null) => {
        if (element) flagElementsRef.current.set(id, element);
        else flagElementsRef.current.delete(id);
    }, []);
    const dialogStateRef = useRef(dialogState);
    useEffect(() => {
        dialogStateRef.current = dialogState;
    }, [dialogState]);
    const dialogSeqRef = useRef(0);

    const snapTempoPosition = useTempoSnapPosition({
        snapSettings,
        grid,
        fallbackBeatsPerBar,
        pxPerSec,
    });
    const noSnapKb = useAppSelector((state) => selectKeybinding(state, "modifier.clipNoSnap"));
    /** 精细调整修饰键（与 BPM 输入框同一绑定：普通步进 1，按住后 0.1）。 */
    const paramFineAdjustKb = useAppSelector((state) =>
        selectKeybinding(state, "modifier.paramFineAdjust"),
    );

    // 编辑对话框打开/关闭时通知父级（用于抑制标尺悬浮时间提示）。
    useEffect(() => {
        onDialogOpenChange?.(dialogState != null);
    }, [dialogState, onDialogOpenChange]);
    /** 已消费的编辑请求：防止同一个请求在 effect 重跑时被重复处理（重复建点）。 */
    const consumedEditRequestRef = useRef<TempoPointEditRequest | null>(null);

    const openDialogState = useCallback(
        (
            pointId: string | null,
            point: TempoPoint | null,
            isFirst: boolean,
            focus: "tempo" | "timeSignature" | "scale" | null,
            pending?: { positionSec: number; baseMap: TempoMap | null },
        ) => {
            dialogSeqRef.current += 1;
            setDialogState({
                seq: dialogSeqRef.current,
                pointId,
                point,
                isFirst,
                focus,
                pendingCreate: pending != null,
                pendingPositionSec: pending?.positionSec ?? null,
                pendingBaseMap: pending?.baseMap ?? null,
            });
        },
        [],
    );

    const visibleRow = visible && tempoMap != null && tempoMap.points.length > 0;
    const fallback = useMemo(
        () => ({
            bpm: fallbackBpm,
            beatsPerBar: fallbackBeatsPerBar,
            denominator: fallbackDenominator ?? 4,
        }),
        [fallbackBpm, fallbackBeatsPerBar, fallbackDenominator],
    );

    // 仅当内联输入框实际显示在视口左侧（覆盖悬浮标签位置，即双击悬浮标签进入
    // 编辑）时通知父级隐藏悬浮标签；双击画面内的固定标签进入编辑时不隐藏。
    const editingOverlaysFloatingLabel = useMemo(() => {
        if (!editingPointId || !tempoMap || !visibleRow) return false;
        const point = tempoMap.points.find((p) => p.id === editingPointId);
        if (!point) return false;
        return isTempoFlagFullyOffscreen(point, point.positionSec * pxPerSec, scrollLeft);
    }, [editingPointId, tempoMap, visibleRow, pxPerSec, scrollLeft]);

    useEffect(() => {
        onFloatingInlineEditChange?.(editingOverlaysFloatingLabel);
    }, [editingOverlaysFloatingLabel, onFloatingInlineEditChange]);

    /** 新建变化点用的工程基准值：有 Tempo Map 时取 0 位置点，否则取工程记录。 */
    const baseFallbackOf = useCallback(
        (base: TempoMap | null) => resolveTempoBaseFallback(base, fallback),
        [fallback],
    );

    /** 防重复提交：Enter 提交后输入框卸载可能再次触发 blur；Esc 取消后同理。 */
    const inlineEditLockRef = useRef(false);
    /**
     * 内联输入框的滚轮调值（参考 BPM 输入框：普通 1、按住精细调整修饰键 0.1）。
     *
     * 【为什么必须是非被动监听】React 的 `onWheel` 是 passive 的，`preventDefault()`
     * 无效：输入框在标尺里，滚轮会同时被时间轴的缩放 / 滚动逻辑吃掉。
     *
     * 语义：只改**文本里的 BPM 数字**，其余内容（拍号 / 音阶 / 用户手打的片段）
     * 逐字符保留；同时把解析出的 BPM 应用到本地草稿，使标尺与提示实时跟随。
     */
    const inlineWheelRef = useNonPassiveWheel<HTMLInputElement>((e) => {
        // 【归属判据】内联输入框是 autoFocus 的（拥有焦点）⇒ 允许；焦点不在它身上时
        // 事件原样交给标尺的滚动/缩放（与对话框 BPM 的判据同一口径）。
        const inlineEl = e.currentTarget;
        if (!(inlineEl instanceof Element) || !wheelPolicyAllows(inlineEl, "auto")) return;
        // 必须先消费事件再判定编辑状态：标尺根的非被动监听会把它收到的任何 wheel
        // 一律 preventDefault 并转交滚动/缩放 —— 不在这里拦截的话，调整 BPM 的
        // 同一次滚轮还会平移/缩放时间轴（与对话框 BPM 滚轮同一约束）。
        e.preventDefault();
        e.stopPropagation();
        const id = editingPointId;
        if (!id) return;
        const direction = e.deltaY < 0 ? 1 : -1;
        const step = isModifierActive(paramFineAdjustKb, e) ? 0.1 : 1;
        const nextText = applyWheelToTempoText(editingText, direction, step);
        if (nextText === null) return;
        setEditingText(nextText);
        if (!tempoMap || tempoMap.points.findIndex((p) => p.id === id) < 0) return;
        const parsed = parseTempoPointText(nextText, customScalePresets);
        if (!parsed) return;
        onChange(updateTempoPoint(tempoMap, id, { bpm: parsed.bpm }));
    });

    /** 内联输入框 DOM 引用（全局"点击外部确认并退出"判定用）。 */
    const inlineInputRef = useRef<HTMLInputElement | null>(null);
    /**
     * 内联输入框的挂载回调：同时登记到普通 ref 与滚轮 ref。
     *
     * 【为什么用稳定回调】内联函数作为 ref 会在每次渲染时先摘除再挂载
     * （`null` → 元素），既产生无谓工作，也让"在 effect 里读取 ref"的代码有机会
     * 读到瞬时 null。稳定回调只在真正挂载/卸载时被调用。
     */
    const setInlineInputElement = useCallback(
        (element: HTMLInputElement | null) => {
            inlineInputRef.current = element;
            // 滚轮监听由回调 ref 直接挂/摘（见 `useNonPassiveWheel`）：这里必须
            // 转发调用，而不是赋值 —— 内联输入框是**条件挂载**的，靠 ref 赋值
            // 永远赶不上 effect 的时机（这正是它此前完全没反应的原因）。
            inlineWheelRef(element);
        },
        [inlineWheelRef],
    );

    const startInlineEdit = useCallback((point: TempoPoint) => {
        inlineEditLockRef.current = false;
        setSelectedId(point.id);
        setEditingPointId(point.id);
        setEditingText(tempoPointFlagLabel(point));
    }, []);

    // ── 处理时间标尺右键菜单 / 悬浮标签发来的编辑/新建请求 ──
    // 新建变化点采用“暂存”模式：先在本地构建临时点用于对话框初值，
    // 用户点“确定”时才一次性提交到 Redux/后端；点“取消”不产生任何数据。
    useEffect(() => {
        if (!editRequest) return;
        if (consumedEditRequestRef.current === editRequest) return;
        consumedEditRequestRef.current = editRequest;
        const { pointId, positionSec, focus, mode } = editRequest;
        onEditRequestHandled();

        if (pointId) {
            // 编辑已有变化点。
            if (!tempoMap) return;
            const point = tempoMap.points.find((p) => p.id === pointId);
            if (!point) return;
            if (mode === "inline") {
                // 悬浮标签双击：直接进入该变化点的输入编辑状态。
                queueMicrotask(() => {
                    startInlineEdit(point);
                });
                return;
            }
            queueMicrotask(() => {
                setSelectedId(point.id);
                openDialogState(point.id, point, tempoMap.points[0].id === point.id, focus);
            });
            return;
        }
        if (positionSec == null) return;

        // 新建变化点（暂存，不提交）。
        const base = tempoMap ?? null;
        const mapFallback = baseFallbackOf(base);
        // 与双击新增一致：跟随吸附总开关（菜单/对话框创建无拖拽修饰键语境）。
        let sec = positionSec;
        if (snapEnabled && base) {
            sec = snapTempoPosition(positionSec, snapEnabled, base, mapFallback.bpm);
        }
        const { map, point, created } = createTempoPointAt(base, sec, mapFallback, {
            projectScale: projectScale ?? undefined,
            projectScaleName,
        });
        queueMicrotask(() => {
            setSelectedId(point.id);
            // created=false（命中既有点）时不要标记 pendingCreate：
            // 此时要编辑的是既有点，没有任何"待创建"数据需要提交。
            openDialogState(
                point.id,
                point,
                map.points[0].id === point.id,
                focus,
                created ? { positionSec: sec, baseMap: base } : undefined,
            );
        });
    }, [
        editRequest,
        tempoMap,
        snapEnabled,
        snapTempoPosition,
        baseFallbackOf,
        projectScale,
        projectScaleName,
        onEditRequestHandled,
        openDialogState,
        startInlineEdit,
    ]);

    // ── 旗帜内联编辑（双击蓝色标签 → 原地 TextBox）──
    /**
     * “双击空白处新增”的待提交点：双击只做本地创建（onChange），
     * 与随后的内联编辑合并为一次后端提交（onCommit）——保证用户
     * 只需一次撤销即可完全撤销这次“添加变化点”的编辑；
     * Esc 取消内联编辑时按对话框“取消”语义一并放弃本次新增（纯本地回退，
     * 后端从未见过该点，不产生任何撤销步）。
     */
    const pendingInlineAddRef = useRef<{
        pointId: string;
        baseMap: TempoMap | null;
    } | null>(null);

    /** 离散提交（同步后端）并清空待提交标记（任何提交都会带上待提交点）。 */
    const commitMap = useCallback(
        (next: TempoMap | null) => {
            pendingInlineAddRef.current = null;
            onCommit(next);
        },
        [onCommit],
    );

    /**
     * 解析并应用内联编辑文本。
     * - `commitNow = true`：应用并提交后端（Enter / 失焦路径）；
     * - `commitNow = false`：仅本地应用（onChange），返回应用后的 map
     *   （供“输入中直接拖动标签”路径在指针抬起时随拖拽一并提交）。
     * - 解析失败：待提交的新增点保持现状（返回当前 map 以便提交），
     *   其它点静默放弃（返回 null）。
     * - 返回 null 表示没有任何需要提交的编辑结果。
     */
    const applyInlineEdit = useCallback(
        (commitNow: boolean): TempoMap | null => {
            const id = editingPointId;
            if (!id) return null;
            const pending = pendingInlineAddRef.current;
            if (!tempoMap) {
                // 行隐藏等异常状态：回退尚未提交的新增点。
                if (pending && pending.baseMap) onChange(pending.baseMap);
                pendingInlineAddRef.current = null;
                return null;
            }
            const pointIndex = tempoMap.points.findIndex((p) => p.id === id);
            const point = pointIndex >= 0 ? tempoMap.points[pointIndex] : null;
            if (!point) {
                // 点已不存在（如已被撤销）：清空待提交状态即可。
                pendingInlineAddRef.current = null;
                return null;
            }
            const parsed = parseTempoPointText(editingText, customScalePresets);
            if (!parsed) {
                // 解析失败：若该点是本次双击新增（尚未提交后端），保持现状
                // 并返回当前 map（由调用方决定何时提交），保证新增不丢失；
                // 否则静默放弃本次编辑。
                if (pending && pending.pointId === id) {
                    if (commitNow) {
                        commitMap(tempoMap);
                        return null;
                    }
                    return tempoMap;
                }
                pendingInlineAddRef.current = null;
                return null;
            }
            // 初始点（工程基准记录）不能“跟随之前的拍号”：输入未含拍号时保持原拍号。
            if (pointIndex === 0 && !parsed.timeSignature) {
                parsed.timeSignature = point.timeSignature ?? { numerator: 4, denominator: 4 };
            }
            const next = updateTempoPoint(tempoMap, id, parsed);
            if (commitNow) {
                commitMap(next);
                return null;
            }
            onChange(next);
            return next;
        },
        [editingPointId, editingText, tempoMap, customScalePresets, onChange, commitMap],
    );

    /** 确认：解析成功则应用到变化点；解析失败静默放弃（不应用）。 */
    const commitInlineEdit = useCallback(() => {
        const id = editingPointId;
        if (!id || inlineEditLockRef.current) return;
        inlineEditLockRef.current = true;
        setEditingPointId(null);
        applyInlineEdit(true);
    }, [editingPointId, applyInlineEdit]);

    /** commitInlineEdit 的每帧镜像：全局捕获监听里必须取最新闭包。 */
    const commitInlineEditRef = useRef(commitInlineEdit);
    useEffect(() => {
        commitInlineEditRef.current = commitInlineEdit;
    });

    const cancelInlineEdit = useCallback(() => {
        inlineEditLockRef.current = true;
        setEditingPointId(null);
        const pending = pendingInlineAddRef.current;
        if (pending) {
            // Esc：放弃本次双击新增（后端从未收到该点，纯本地回退，无撤销步）。
            pendingInlineAddRef.current = null;
            onChange(pending.baseMap);
        }
    }, [onChange]);

    const {
        rowRef,
        draggingId,
        setDraggingId,
        dragRef,
        dragDraftRef,
        dragPxPerSecRef,
        pointerSecAtClientX,
        startFlagDrag,
    } = useTempoFlagDrag({
        tempoMap,
        pxPerSec,
        scrollLeft,
        viewportWidth,
        projectSec,
        snapEnabled,
        noSnapKb,
        snapTempoPosition,
        baseFallbackOf,
        onChange,
        commitMap,
        setSelectedId,
        subscribeViewport,
    });

    // ── 编辑中点击外部 → 确认并退出 ────────────────────────────────
    // 时间线画布/轨道/标尺等区域会在各自的 pointerdown 处理里
    // preventDefault（选中、seek、拖拽起手等），这会取消 Chromium 的默认
    // 焦点转移 → 输入框收不到 blur → onBlur 提交永不触发（"退出逻辑被拦截"）。
    // 与轨道改名同一兜底方案（TrackList.tsx 的 window 捕获阶段监听）：
    // 编辑期间在 window 捕获阶段先于一切目标处理器判定……点击落在输入框
    // 之外即提交退出；**不 preventDefault/stopPropagation**，同一个点击仍
    // 正常落到轨道/标尺执行其本职（选中、seek、拖拽）。
    useEffect(() => {
        if (!editingPointId) return;
        const handler = (e: PointerEvent) => {
            const target = e.target as Node | null;
            if (target && inlineInputRef.current?.contains(target)) return;
            commitInlineEditRef.current();
        };
        window.addEventListener("pointerdown", handler, true);
        return () => window.removeEventListener("pointerdown", handler, true);
    }, [editingPointId]);

    /**
     * “输入状态下直接拖动标签”的意图探测。
     *
     * 判定规则：指针保持在输入框边界（含容差）以内 → 选中文字；
     * 明显越出边界 → 判定为“拖动标签”，确认编辑并从当前指针位置
     * 开始拖动（指针抬起时把“编辑 + 移动”一次性提交后端）。
     *
     * ★ 已选中字符时的处理：WebView2（Chromium）在输入框内已有选区时，
     * 按下左键拖动会启动原生“拖拽选中文本”，pointermove 会被原生拖拽
     * 吞掉、永远到不了本监听器。因此在按下时若有选区就 preventDefault
     * 阻止原生拖拽（抬起时手动恢复“点击放置光标”），并对部分内核路径
     * 仍会触发的 `dragstart` 做兜底：取消原生拖拽并直接判定为拖动标签。
     * 初始点不可拖动，始终保留普通文本选择行为。
     */
    const inlineDragArmedRef = useRef(false);

    /** 判定为“拖动标签”后的统一接管：确认编辑 + 从 (clientX, clientY) 开始拖动。 */
    const armInlineDrag = useCallback(
        (point: TempoPoint, clientX: number) => {
            if (inlineDragArmedRef.current) return;
            inlineDragArmedRef.current = true;
            try {
                document.getSelection()?.removeAllRanges();
            } catch {
                // 忽略选择清除失败
            }
            // 确认编辑（仅本地应用；指针抬起时随拖拽一并提交后端，
            // 保证“编辑 + 移动”只产生一个撤销步）。
            inlineEditLockRef.current = true;
            setEditingPointId(null);
            const appliedMap = applyInlineEdit(false);
            // 【拖拽起点对准光标】进入拖拽时，把变化点放到**光标当前所在的时间**上，
            // 而不是保留"光标与标签之间的初始偏移"。
            //
            // 拖动是从输入框里"拖出去"发起的：指针先离开输入框边界（`margin` 之外）
            // 才切换到拖拽，此时光标已经离标签有几十像素。若沿用初始偏移，变化点会
            // 永远落后光标那一段距离 —— 用户看到的是"拖到哪儿都不是我指的位置"。
            //
            // 表达方式：锚点与指针时间都取光标当前时间（抓取偏移为 0）。
            const secUnderCursor = pointerSecAtClientX(clientX);
            const dragBase = appliedMap ?? tempoMap ?? { points: [point] };
            dragRef.current = {
                pointId: point.id,
                startClientX: clientX,
                startSec: Number.isFinite(secUnderCursor) ? secUnderCursor : point.positionSec,
                startPointerSec: secUnderCursor,
                startPxPerSec: dragPxPerSecRef.current,
                baseTempoMap: dragBase,
                // 与 `startFlagDrag` 同一约定：吸附网格不含被拖的点。
                snapTempoMap: removeTempoPoint(dragBase, point.id) ?? dragBase,
            };
            // 即便指针抬起时没有任何进一步移动，也要把“确认的编辑/新增”
            // 提交出去（否则仅停留在本地 Redux）。
            dragDraftRef.current = appliedMap ?? (pendingInlineAddRef.current ? tempoMap : null);
            setDraggingId(point.id);
            setSelectedId(point.id);
        },
        [
            applyInlineEdit,
            pointerSecAtClientX,
            tempoMap,
            dragRef,
            dragDraftRef,
            dragPxPerSecRef,
            setDraggingId,
        ],
    );

    const startInlineDragProbe = useCallback(
        (point: TempoPoint, isFirst: boolean, e: React.PointerEvent<HTMLInputElement>) => {
            if (isFirst || e.button !== 0) return;
            const inputEl = e.currentTarget;
            const rect = inputEl.getBoundingClientRect();
            const margin = INLINE_DRAG_TO_MOVE_BOUNDARY_MARGIN_PX;
            const startClientX = e.clientX;
            const startClientY = e.clientY;
            const hadSelection = inputEl.selectionStart !== inputEl.selectionEnd;
            inlineDragArmedRef.current = false;

            const cleanup = () => {
                window.removeEventListener("pointermove", onMove);
                window.removeEventListener("pointerup", onUp);
                window.removeEventListener("pointercancel", onUp);
            };

            const onMove = (ev: PointerEvent) => {
                if (inlineDragArmedRef.current) return;
                // 智能判定：指针仍在输入框边界（含容差）内 → 选中文字；
                // 越出边界 → 拖动标签。
                const inside =
                    ev.clientX >= rect.left - margin &&
                    ev.clientX <= rect.right + margin &&
                    ev.clientY >= rect.top - margin &&
                    ev.clientY <= rect.bottom + margin;
                if (inside) return;
                armInlineDrag(point, ev.clientX);
            };

            const onUp = (ev: PointerEvent) => {
                cleanup();
                unregisterAbort();
                if (inlineDragArmedRef.current) return;
                if (!hadSelection) return;
                // 按下时因存在选区而阻止了默认行为（防止原生文本拖拽吞掉
                // pointermove），这里手动恢复“点击放置光标”：
                // 位移很小（点击）时把插入光标放到点击位置。
                const dx = ev.clientX - startClientX;
                const dy = ev.clientY - startClientY;
                if (dx * dx + dy * dy > 36) return;
                const charWidth = 6; // 与标签宽度估算一致（9px 字号）
                const idx = Math.max(
                    0,
                    Math.min(
                        inputEl.value.length,
                        Math.round((ev.clientX - rect.left - 4 + charWidth / 2) / charWidth),
                    ),
                );
                try {
                    inputEl.setSelectionRange(idx, idx);
                } catch {
                    // 忽略光标放置失败
                }
            };

            // 失焦取消：切屏期间 pointerup/pointercancel 不送达本窗口，blur
            // 只做监听清理（不合成点击/拖拽语义；文本框状态由输入框自身持有）。
            let aborted = false;
            const unregisterAbort = registerDragAbort(() => {
                if (aborted) return;
                aborted = true;
                cleanup();
                unregisterAbort(); // 一次性事件：用完即注销，避免集合积累
            });

            window.addEventListener("pointermove", onMove);
            window.addEventListener("pointerup", onUp);
            window.addEventListener("pointercancel", onUp);
        },
        [armInlineDrag],
    );

    /**
     * 右键输入框 → 打开“速度映射变化点”编辑窗口：
     * 对话框初值继承自输入框中的参数（解析失败时回退为变化点当前值）。
     * 输入框关闭后由对话框的“确定”一次性提交（与输入编辑合并为
     * 一个撤销步）。
     */
    const openDialogFromInlineEdit = useCallback(() => {
        const id = editingPointId;
        if (!id || !tempoMap) return;
        const point = tempoMap.points.find((p) => p.id === id);
        if (!point) return;
        const parsed = parseTempoPointText(editingText, customScalePresets);
        const dialogPoint: TempoPoint = parsed
            ? {
                  ...point,
                  bpm: parsed.bpm,
                  timeSignature: parsed.timeSignature,
                  scale: parsed.scale,
              }
            : point;
        // 关闭输入框（不触发 blur 提交）；待提交状态保留，确认时一并提交。
        inlineEditLockRef.current = true;
        setEditingPointId(null);
        openDialogState(id, dialogPoint, tempoMap.points[0].id === id, null);
    }, [editingPointId, editingText, tempoMap, customScalePresets, openDialogState]);

    // ── 双击空白处：本地创建“继承前一个标签”的变化点并进入内联编辑 ──
    // 新变化点继承该位置生效的 BPM，拍号与音阶均为“跟随”（即 createTempoPointAt
    // 的默认语义：timeSignature: null、scale: null）；创建先只写入本地 Redux，
    // 待内联编辑确认（Enter / 失焦）时一次性提交后端 —— 添加与编辑合并为
    // 一个撤销步；Esc 取消时放弃本次新增。
    const handleRowDoubleClick = useCallback(
        (e: React.MouseEvent<HTMLDivElement>) => {
            // 行本身位于被 translateX(-scrollLeft) 平移的内容层内：
            // getBoundingClientRect().left 已包含滚动位移，直接相减即为
            // 内容坐标 x；若再额外加 scrollLeft 会重复计滚动，
            // 使新建点位置随滚动偏移（视图越靠右偏离越大）。
            const bounds = e.currentTarget.getBoundingClientRect();
            let sec = Math.max(0, (e.clientX - bounds.left) / Math.max(1e-9, pxPerSec));
            const base = tempoMap ?? null;
            const mapFallback = baseFallbackOf(base);
            // "拖动时切换吸附"同样作用于双击创建：修饰键取反吸附总开关。
            const effSnap = computeEffectiveSnap(snapEnabled, isModifierActive(noSnapKb, e));
            if (effSnap) {
                sec = snapTempoPosition(sec, effSnap, base, mapFallback.bpm);
            }
            const { map, point, created } = createTempoPointAt(base, sec, mapFallback, {
                projectScale: projectScale ?? undefined,
                projectScaleName,
            });
            // 与已有过近点（< 1e-6s）冲突时放弃本次双击：此时不存在可创建
            // 的新点，直接编辑既有点应由点击既有点自身的路径发起。
            if (!created) return;
            // 上一次双击的新增点若尚未提交，先合并提交（保持其存在），
            // 否则其“待提交”状态会被本次覆盖而无法单独取消。
            if (pendingInlineAddRef.current && tempoMap) {
                commitMap(tempoMap);
            }
            // 仅本地创建；随后进入该新标签的输入编辑状态。
            onChange(map);
            pendingInlineAddRef.current = { pointId: point.id, baseMap: base };
            startInlineEdit(point);
        },
        // eslint-disable-next-line react-hooks/exhaustive-deps -- noSnapKb 为 Redux 派生绑定对象，加入依赖会改变回调重建时机（既有 memo 模式）
        [
            tempoMap,
            pxPerSec,
            snapEnabled,
            snapTempoPosition,
            baseFallbackOf,
            projectScale,
            projectScaleName,
            onChange,
            commitMap,
            startInlineEdit,
        ],
    );

    // ── 可见性计算 ──
    const visibleState = useMemo(() => {
        if (!visibleRow || !tempoMap) return null;
        const flags = collectVisibleTempoFlags(tempoMap, scrollLeft, viewportWidth, pxPerSec);
        const segments = tempoMapSegments(tempoMap, projectSec);
        // 段内参数不再以重复文字展示（由变化点旗帜 + 视口左侧悬浮标签承担）。
        return { flags, segments };
    }, [visibleRow, tempoMap, pxPerSec, scrollLeft, viewportWidth, projectSec]);

    const segmentsForBoundaries = visibleState?.segments ?? [];
    const segmentBoundaries = segmentsForBoundaries.map((seg) => seg.startSec * pxPerSec);

    const closeDialog = () => {
        // 从内联输入打开的对话框被取消时：待提交的新增点（双击新增）
        // 若仍未提交，按“点击别处确认新增”的语义提交，保持前后端一致。
        if (pendingInlineAddRef.current && tempoMap) {
            commitMap(tempoMap);
        }
        setDialogState(null);
    };

    const confirmDialog = (patch: {
        bpm: number;
        timeSignature: { numerator: number; denominator: number } | null;
        scale: TempoMapScaleData | null;
    }) => {
        const st = dialogStateRef.current;
        if (!st?.pointId) {
            setDialogState(null);
            return;
        }
        const pointId = st.pointId;
        // 初始点即工程基准记录，不能“跟随之前的拍号”：防御性保持显式拍号。
        if (st.isFirst && !patch.timeSignature) {
            patch.timeSignature = {
                numerator: Math.max(1, Math.min(32, Math.round(fallback.beatsPerBar || 4))),
                denominator: clampDenominator(fallback.denominator ?? 4),
            };
        }
        // 暂存的新建点：此刻一次性创建并应用表单值（取消则不产生任何数据）。
        if (st.pendingCreate && st.pendingPositionSec != null) {
            const base = st.pendingBaseMap ?? null;
            const mapFallback = baseFallbackOf(base);
            const { map, point: effectivePoint } = createTempoPointAt(
                base,
                st.pendingPositionSec,
                mapFallback,
                {
                    projectScale: projectScale ?? undefined,
                    projectScaleName,
                },
            );
            // created=false（创建被拒，返回既有点）时表单值应落到既有点上。
            commitMap(updateTempoPoint(map, effectivePoint.id, patch));
            setDialogState(null);
            return;
        }
        if (!tempoMap) {
            setDialogState(null);
            return;
        }
        commitMap(updateTempoPoint(tempoMap, pointId, patch));
        setDialogState(null);
    };

    const deleteDialogPoint = () => {
        const st = dialogStateRef.current;
        if (!st?.pointId) return;
        // 暂存的新建点尚未提交：直接关闭即可。
        if (st.pendingCreate) {
            setDialogState(null);
            setSelectedId(null);
            return;
        }
        if (!tempoMap) return;
        commitMap(removeTempoPoint(tempoMap, st.pointId));
        setDialogState(null);
        setSelectedId(null);
    };

    /** “跟随之前的音阶”选项展示的上一变化点音阶标签（初始点之前的音阶即工程音阶）。 */
    const previousScaleLabelFor = useCallback(
        (positionSec: number): string => {
            const prev = previousScaleAtSec(tempoMap, positionSec, projectScale ?? undefined);
            return scaleLikeLabel(prev, projectScaleName) ?? "—";
        },
        [tempoMap, projectScale, projectScaleName],
    );

    /** 某位置“之前”生效的拍号（用于“跟随之前的拍号”展示/解析；初始点之前即工程基准记录）。 */
    const previousTimeSignatureFor = useCallback(
        (positionSec: number): { numerator: number; denominator: number } =>
            previousTimeSignatureAt(
                tempoMap,
                positionSec,
                fallbackBeatsPerBar,
                fallbackDenominator,
            ),
        [tempoMap, fallbackBeatsPerBar, fallbackDenominator],
    );

    const previousTimeSignatureLabelFor = useCallback(
        (positionSec: number): string => formatTimeSignature(previousTimeSignatureFor(positionSec)),
        [previousTimeSignatureFor],
    );

    /**
     * 时刻格式化上下文：主/副单位 + 计时参数（含 Tempo Map）。
     *
     * 变化点位置是**绝对时刻**，因此走 `formatPositionText`（感知 Tempo Map），
     * 而不是时长口径 —— 两者不可互换，见 `timeValueText` 文件头的口径表。
     */
    const positionFormatCtx = useMemo<TimeValueFormatContext>(
        () => ({ ...timeContext, primaryTimeUnit: primaryUnit, secondaryTimeUnit: secondaryUnit }),
        [timeContext, primaryUnit, secondaryUnit],
    );

    /**
     * 变化点旗帜的自定义悬浮提示（项目统一 ToolTip 样式，data-tooltip + AppTooltip）：
     * 位置按用户主/副时间单位显示；拍号/音阶为“跟随”时展示实际生效值。
     */
    const buildFlagTooltip = useCallback(
        (pointIndex: number): string => {
            if (!tempoMap) return "";
            const rows = tempoFlagTooltipRows(tempoMap, pointIndex, {
                positionFormatCtx,
                projectScale,
                projectScaleName,
                t,
            });
            if (!rows) return "";
            // 冒号/空格的语系差异由 `common_label_value` 模板决定，不在代码里写死。
            const line = (label: string, value: string) =>
                formatTemplate(t("common_label_value"), { label, value });
            return rows.map(([label, value]) => line(label, value)).join("\n");
        },
        [tempoMap, positionFormatCtx, projectScale, projectScaleName, t],
    );

    /**
     * 变化点富提示内容（结构化四行）。
     *
     * 与 `buildFlagTooltip` 的纯文本版同源同数据；这里给 React 节点是为了在拖拽
     * 期间**逐帧**发布（见下方 effect）—— 富内容经事件总线直接刷新气泡，不依赖
     * 元素属性变更被观察到，因此拖动中"位置"一行会实时跟着走。
     */
    const buildFlagTooltipContent = useCallback(
        (pointIndex: number): React.ReactNode => {
            if (!tempoMap) return null;
            const rows = tempoFlagTooltipRows(tempoMap, pointIndex, {
                positionFormatCtx,
                projectScale,
                projectScaleName,
                t,
            });
            if (!rows) return null;
            return (
                <div className="flex flex-col gap-[2px]">
                    {rows.map(([label, value]) => (
                        <div key={label} className="flex gap-2">
                            <span className="opacity-70">{label}</span>
                            <span className="font-medium">{value}</span>
                        </div>
                    ))}
                </div>
            );
        },
        [tempoMap, positionFormatCtx, projectScale, projectScaleName, t],
    );

    /**
     * 交互中的变化点 id：拖拽优先于悬停。
     *
     * 它是"实时提示"与"抑制标尺提示"两条链路的共同输入。
     */
    const activeFlagId = draggingId ?? hoveredFlagId;

    /**
     * 逐帧发布富提示。
     *
     * 依赖里带 `tempoMap`：拖拽每帧都会写新地图（`onChange(draft)`），因此内容
     * （尤其"位置"一行）逐帧刷新。发布是副作用而非渲染状态，不引起额外渲染。
     */
    useEffect(() => {
        if (!activeFlagId) return;
        const element = flagElementsRef.current.get(activeFlagId) ?? null;
        if (!element) return;
        const index = tempoMap?.points.findIndex((point) => point.id === activeFlagId) ?? -1;
        if (index < 0) return;
        publishFadeRichTooltip(element, buildFlagTooltipContent(index));
    }, [activeFlagId, tempoMap, buildFlagTooltipContent]);

    /** 交互状态上报（抑制时间标尺自己的悬浮提示）。 */
    useEffect(() => {
        onTempoInteractionChange?.(activeFlagId !== null);
    }, [activeFlagId, onTempoInteractionChange]);
    useEffect(() => {
        // 卸载时确保标尺提示恢复（组件被移除后没有机会再上报）。
        return () => onTempoInteractionChange?.(false);
    }, [onTempoInteractionChange]);

    /** 标签的内联输入框（输入编辑状态）。 */
    const renderInlineInput = (point: TempoPoint, isFirst: boolean) => (
        <TempoFlagInlineInput
            point={point}
            isFirst={isFirst}
            inputRef={setInlineInputElement}
            editingText={editingText}
            onEditingTextChange={setEditingText}
            onCommit={commitInlineEdit}
            onCancel={cancelInlineEdit}
            onStartDragProbe={startInlineDragProbe}
            onArmDrag={armInlineDrag}
            onOpenDialog={openDialogFromInlineEdit}
        />
    );

    // 行隐藏（无 Tempo Map 数据）时对话框仍必须能打开：
    // “新建第一个变化点”是暂存模式，此时 map 尚未提交，行仍处于隐藏状态。
    if (!visibleRow) {
        return dialogState ? (
            <TempoPointDialog
                key={dialogState.seq}
                open
                point={dialogState.point}
                isFirst={dialogState.isFirst}
                previousTimeSignatureLabel={
                    dialogState.point
                        ? previousTimeSignatureLabelFor(dialogState.point.positionSec)
                        : "—"
                }
                previousTimeSignature={
                    dialogState.point
                        ? previousTimeSignatureFor(dialogState.point.positionSec)
                        : { numerator: 4, denominator: 4 }
                }
                previousScaleLabel={
                    dialogState.point ? previousScaleLabelFor(dialogState.point.positionSec) : "—"
                }
                customScalePresets={customScalePresets}
                focus={dialogState.focus}
                t={t}
                onCancel={closeDialog}
                onConfirm={confirmDialog}
                onDelete={deleteDialogPoint}
            />
        ) : null;
    }

    return (
        <div
            ref={rowRef}
            className="absolute left-0 select-none"
            style={{
                top: 48,
                height: TEMPO_ROW_HEIGHT_PX + 4,
                paddingTop: 4,
                // 行位于被 translateX(-scrollLeft) 平移的内容层内：`left-0 right-0`
                // 的宽度只等于视口宽度（内容坐标 0..viewportWidth），水平滚动后
                // 视口右侧区域不在行的命中范围内，双击“新增变化点”会失效
                // （事件落到标尺上并误移动播放头）—— 显式撑到视口右缘 + 标签余量。
                // 注意不要用 projectSec * pxPerSec（高倍缩放时可达数亿像素，
                // 浏览器布局开销巨大）；右侧只需覆盖可见区域即可。
                width: scrollLeft + viewportWidth + 400,
            }}
            onDoubleClick={handleRowDoubleClick}
        >
            {/* 与时间标尺的分隔横线由 TimeRuler 在标尺盒内渲染（视口固定宽度，不随缩放伸缩）。 */}
            {visibleState ? (
                <div className="absolute inset-0" style={{ top: 4 }}>
                    {/* 段分隔标记 */}
                    {segmentBoundaries.map((left, index) => (
                        <div
                            key={`b_${index}_${left}`}
                            className="absolute top-0 bottom-0 w-px"
                            style={{ left, backgroundColor: "var(--qt-border)", opacity: 0.9 }}
                        />
                    ))}
                    {/* 变化点旗帜 */}
                    {visibleState.flags.map(({ point, left, isFirst, index }) => {
                        const inlineEditing = editingPointId === point.id;
                        const sigText = point.timeSignature
                            ? formatTimeSignature(point.timeSignature)
                            : null;
                        const scaleText = tempoPointScaleShortLabel(point.scale);
                        const tooltipText = buildFlagTooltip(index);
                        // 旗帜完全滚出画面左侧时（悬浮标签双击进入编辑），
                        // 输入框改在视口左侧显示（即悬浮标签的位置）。
                        const flagFullyOffscreen = isTempoFlagFullyOffscreen(
                            point,
                            left,
                            scrollLeft,
                        );

                        return (
                            <div
                                key={point.id}
                                className="absolute top-0 bottom-0 flex items-center group select-none"
                                style={{
                                    left,
                                    cursor: isFirst
                                        ? "pointer"
                                        : draggingId === point.id
                                          ? "grabbing"
                                          : "grab",
                                }}
                                ref={(element) => setFlagElement(point.id, element)}
                                // 提示必须挂在**收到指针的那个元素**上，且与富内容注册
                                // （`setFlagElement`）是同一个元素：悬停时指针落在这一层，
                                // 拖拽时 `pointerdown` 也在这一层。曾经字符串挂在内部标签、
                                // 富内容挂在外层，于是悬停走纯文本、拖拽走富文本 —— 同一个
                                // 提示在两种状态下排版不同（用户报告的"样式不一致"）。
                                data-tooltip={tooltipText}
                                onMouseEnter={() => setHoveredFlagId(point.id)}
                                onMouseLeave={() =>
                                    setHoveredFlagId((current) =>
                                        current === point.id ? null : current,
                                    )
                                }
                                // 指针在旗帜上移动时不再让时间标尺计算悬浮时间：
                                // 两层提示叠在一起既看不清也互相遮挡（与
                                // `onTempoInteractionChange` 是同一目的的两道保险，
                                // 这一道在 React 事件层即时生效）。
                                onMouseMove={(e) => e.stopPropagation()}
                                onPointerDown={(e) => startFlagDrag(point, isFirst, e)}
                                onDoubleClick={(e) => {
                                    e.stopPropagation();
                                    startInlineEdit(point);
                                }}
                                onClick={(e) => {
                                    e.stopPropagation();
                                    setSelectedId(point.id);
                                }}
                                onContextMenu={(e) => {
                                    // 右键标签 → 直接弹出“速度映射变化点”编辑窗口
                                    // （不再显示时间标尺的右键上下文菜单）。
                                    e.preventDefault();
                                    e.stopPropagation();
                                    openDialogState(point.id, point, isFirst, null);
                                }}
                            >
                                <div
                                    className="w-px h-full shrink-0"
                                    style={{ backgroundColor: "var(--qt-highlight)" }}
                                />
                                {inlineEditing && !flagFullyOffscreen
                                    ? renderInlineInput(point, isFirst)
                                    : null}
                                {!inlineEditing ? (
                                    <div
                                        className="px-1 rounded-[2px] text-qt-3xs leading-[11px] whitespace-nowrap font-medium"
                                        style={{
                                            backgroundColor: "var(--qt-panel)",
                                            color: "var(--qt-text)",
                                            boxShadow:
                                                "inset 0 0 0 1px color-mix(in srgb, var(--qt-border) 70%, transparent)",
                                            opacity: draggingId === point.id ? 1 : 0.92,
                                            outline:
                                                selectedId === point.id
                                                    ? "1px solid var(--qt-highlight)"
                                                    : "none",
                                            outlineOffset: 1,
                                        }}
                                    >
                                        {formatTempoBpm(point.bpm)}
                                        {sigText ? (
                                            <span className="opacity-85"> {sigText}</span>
                                        ) : null}
                                        {scaleText ? (
                                            <span className="opacity-85"> - {scaleText}</span>
                                        ) : null}
                                    </div>
                                ) : null}
                            </div>
                        );
                    })}
                    {/* 悬浮标签双击进入编辑：旗帜在画面外时，输入框显示在视口左侧
                        （与悬浮标签同一位置，覆盖其上方）。 */}
                    {(() => {
                        const offscreenFlag = visibleState.flags.find((f) => {
                            if (editingPointId !== f.point.id) return false;
                            return isTempoFlagFullyOffscreen(f.point, f.left, scrollLeft);
                        });
                        if (!offscreenFlag) return null;
                        return (
                            <div
                                className="absolute top-0 bottom-0 flex items-center"
                                style={{ left: scrollLeft + 2, zIndex: 26 }}
                            >
                                {renderInlineInput(offscreenFlag.point, offscreenFlag.isFirst)}
                            </div>
                        );
                    })()}
                </div>
            ) : null}

            {dialogState ? (
                <TempoPointDialog
                    key={dialogState.seq}
                    open
                    point={dialogState.point}
                    isFirst={dialogState.isFirst}
                    previousTimeSignatureLabel={
                        dialogState.point
                            ? previousTimeSignatureLabelFor(dialogState.point.positionSec)
                            : "—"
                    }
                    previousTimeSignature={
                        dialogState.point
                            ? previousTimeSignatureFor(dialogState.point.positionSec)
                            : { numerator: 4, denominator: 4 }
                    }
                    previousScaleLabel={
                        dialogState.point
                            ? previousScaleLabelFor(dialogState.point.positionSec)
                            : "—"
                    }
                    customScalePresets={customScalePresets}
                    focus={dialogState.focus}
                    t={t}
                    onCancel={closeDialog}
                    onConfirm={confirmDialog}
                    onDelete={deleteDialogPoint}
                />
            ) : null}
        </div>
    );
};
