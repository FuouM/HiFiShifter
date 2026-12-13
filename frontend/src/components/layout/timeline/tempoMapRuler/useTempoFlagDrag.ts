/**
 * Pointer drag of tempo-map flags along the ruler row, with snapping, neighbour clamping,
 * live zoom/scroll replay and abort-safe cleanup.
 */

import React, { useCallback, useEffect, useRef, useState } from "react";
import { registerDragAbort } from "../../../../utils/gestureFocusGuard";
import { shouldSuppressHoverSideEffects } from "../../../../utils/penInput";
import { resolveTempoDragOffsetPx } from "../tempoPointDragOffset";
import { anchoredDeltaSec } from "../runtime/dragAnchor";
import { clampTempoPointSec, removeTempoPoint, updateTempoPoint } from "../../../../utils/tempoMap";
import type { TempoMap, TempoPoint } from "../../../../utils/tempoMap";
import {
    computeEffectiveSnap,
    beginSnapGesture,
    endSnapGesture,
} from "../../../../utils/timelineSnapping";
import { SNAP_HIGHLIGHT_GROUP, clearSnapHighlights } from "../../../../utils/snapHighlight";
import { isModifierActive } from "../../../../features/keybindings/keybindingsSlice";
import type { Keybinding } from "../../../../features/keybindings/types";
import type { SnapTempoPosition } from "./useTempoSnapPosition";
import type { TempoBaseFallback } from "./tempoFlagText";

/** One in-progress flag drag (null when idle). */
export interface TempoFlagDragState {
    pointId: string;
    /** 按下时的指针客户端 X：拖拽启动阈值的判据（屏幕像素，与缩放无关）。 */
    startClientX: number;
    /** 按下时变化点的时间（吸附原点、冻结候选、位移基准）。 */
    startSec: number;
    /**
     * 按下时**指针**的时间 + 当时的缩放。
     *
     * 【为什么是这两个而不是"抓取偏移"】抓取偏移必须按**屏幕像素**恒定，而它的
     * 像素值只有在**按下时的缩放**下才有意义（见 `anchoredDeltaSec`）—— 因此这里
     * 存的是按下时刻的两个原始量，偏移由共享纯函数每次按当前缩放折算。
     *
     * 为什么不能存成"时间"：变化点旗帜左缘对齐变化点的实际位置，用户抓住的是
     * 旗帜（标签在锚点右侧），抓取点天然偏右几十像素。若把这段距离存成**时间**，
     * 拖拽中一旦缩放，同一段时间在当前缩放下代表的**像素**会按比例变化 ——
     * 放大 2 倍，40px 的偏移就变成 80px，光标与标签越拖越远
     *（用户报告："水平缩放时这个偏右的距离会越来越偏"）。
     */
    startPointerSec: number;
    startPxPerSec: number;
    /** 拖拽开始时的 Tempo Map 快照，用于吸附计算时固定网格，避免变化点自身移动改变网格。 */
    baseTempoMap: TempoMap;
    /**
     * 吸附网格专用快照：`baseTempoMap` **移除本点**后的结果。
     *
     * 被拖的点不参与自己要落位的网格（见 `snapTempoPosition.gridTempoMap`）。
     */
    snapTempoMap: TempoMap;
}

/** Inputs of `useTempoFlagDrag`. */
export interface TempoFlagDragArgs {
    tempoMap: TempoMap | null;
    pxPerSec: number;
    scrollLeft: number;
    viewportWidth: number;
    projectSec: number;
    snapEnabled: boolean;
    noSnapKb: Keybinding;
    snapTempoPosition: SnapTempoPosition;
    baseFallbackOf: (base: TempoMap | null) => TempoBaseFallback;
    onChange: (next: TempoMap | null) => void;
    commitMap: (next: TempoMap | null) => void;
    setSelectedId: (id: string | null) => void;
    subscribeViewport?: (listener: (scrollLeft: number, pxPerSec: number) => void) => () => void;
}

/**
 * Flag drag session of the tempo ruler row: drag refs/state, live viewport mirrors,
 * viewport-change replay, the window pointer listeners and drag cleanup.
 */
export function useTempoFlagDrag({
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
}: TempoFlagDragArgs) {
    const dragRef = useRef<TempoFlagDragState | null>(null);
    const [draggingId, setDraggingId] = useState<string | null>(null);
    /**
     * 行根元素（内容坐标 0 的位置）。
     *
     * 【为什么用它当参照】行位于被 `translateX(-scrollLeft)` 平移的内容层内，行根左缘
     * 就是"内容时间 0"在屏幕上的位置 —— 据此换算指针时间，滚动与缩放都自动成立，
     * 不需要额外读 scrollLeft。
     */
    const rowRef = useRef<HTMLDivElement | null>(null);
    /** 最近一次拖拽指针事件（视口变化后据此重放预览）。 */
    const lastDragPointerRef = useRef<PointerEvent | null>(null);
    /** 当前拖拽的 move 处理器（供"视口变化即重放"的 effect 调用）。 */
    const dragMoveHandlerRef = useRef<((event: PointerEvent) => void) | null>(null);
    const dragDraftRef = useRef<TempoMap | null>(null);
    // 旗帜拖拽期间通过 ref 读取实时视口参数：mid-drag 缩放/滚动时
    // pxPerSec/scrollLeft 会变化，若在 effect 闭包里捕获旧值，拖拽位移
    // 会按旧比例换算（标记跳位），而把 pxPerSec 放进 effect 依赖又会让
    // effect 在缩放瞬间重挂监听、中断拖拽。
    const dragPxPerSecRef = useRef(pxPerSec);
    useEffect(() => {
        dragPxPerSecRef.current = pxPerSec;
    }, [pxPerSec]);
    // 拖拽期间经 ref 读取实时 tempoMap：拖拽每帧 onChange(draft) 都会更新
    // map，若把它放进拖拽 effect 的依赖，effect 会每帧卸载/重挂 3 个
    // window 监听 + abort 注册（与 dragPxPerSecRef 同理要避免）。
    const dragTempoMapRef = useRef<TempoMap | null>(tempoMap);
    const dragScrollLeftRef = useRef(scrollLeft);
    useEffect(() => {
        dragScrollLeftRef.current = scrollLeft;
    }, [scrollLeft]);
    const dragViewportWidthRef = useRef(viewportWidth);
    useEffect(() => {
        dragViewportWidthRef.current = viewportWidth;
    }, [viewportWidth]);
    // tempoMap 镜像保持与最新渲染同步（拖拽中每帧更新也持续跟随）。
    dragTempoMapRef.current = tempoMap;

    /**
     * 拖拽期间**视口变化**（滚轮滚动/缩放、键盘滚动、跨面板同步）后按最后一次指针位置
     * 重算落点。
     *
     * 【为什么需要】落点 = `指针时间 − 抓取偏移 / 当前缩放`，而"指针时间"依赖
     * 当前视口。视口变了而指针没动时若不重算，标签会停在旧落点上、与光标脱开 —— 直到
     * 用户再动一下鼠标才归位（用户报告的"拖拽中滚动/缩放导致偏移"）。滚轮滚动本身
     * **不产生任何 pointermove**，所以这条重放是唯一能让标签跟住光标的路径。
     *
     * 【为什么订阅视口总线，而不是依赖 React 的 `pxPerSec` / `scrollLeft` 属性】
     * 那两个属性都是 rAF 量化的**提交值**：小于一个量化步长的滚动根本不会让它们变化，
     * 于是重放不触发（标签与光标持续错开）；即便变化，也要等下一帧 React 渲染。而落点
     * 换算读的是 `rowRef.getBoundingClientRect()`（**DOM 实时值**）—— 触发条件与真值
     * 来源必须同源，总线在每次视口提交时**同步**广播，重放与绘制落在同一帧。
     */
    useEffect(() => {
        if (!draggingId || !subscribeViewport) return;
        return subscribeViewport((liveScrollLeft, livePxPerSec) => {
            // 视口真值先落到 ref：紧接着的重放换算读的正是它们
            // （见 `pointerSecAtClientX` 与 `viewportEndSec` 的钳制上限）。
            dragPxPerSecRef.current = livePxPerSec;
            dragScrollLeftRef.current = liveScrollLeft;
            const event = lastDragPointerRef.current;
            if (!event) return;
            dragMoveHandlerRef.current?.(event);
        });
    }, [draggingId, subscribeViewport]);

    /**
     * 指针所在的**内容时间**（秒）。行根不可用（未挂载）时返回 NaN。
     *
     * 【为什么除数取 ref 而不是渲染期捕获的 `pxPerSec`】拖拽主 effect 刻意不把
     * `pxPerSec` 放进依赖（缩放会让 effect 重挂 window 监听、中断拖拽），于是它闭包
     * 里的 `pxPerSec` 会**永久停在拖拽开始时的缩放**上。拖拽中用滚轮缩放后，同一个
     * 指针位置仍按旧缩放换算，结果整体偏一个缩放比 —— 这正是"拖拽中滚动 / 缩放
     * 导致严重偏移"。行根左缘（`rowRef.getBoundingClientRect()`）本来就是 DOM
     * 实时值，除数必须同样实时，两者才同源。
     *
     * 【声明位置】必须先于 `armInlineDrag` / `startFlagDrag`：它们的依赖数组在
     * 渲染期求值，引用后置声明的 const 会命中 TDZ。
     */
    const pointerSecAtClientX = useCallback((clientX: number): number => {
        const left = rowRef.current?.getBoundingClientRect().left;
        if (left === undefined) return Number.NaN;
        return (clientX - left) / Math.max(1e-9, dragPxPerSecRef.current);
    }, []);

    // ── 拖拽移动变化点 ──
    const startFlagDrag = useCallback(
        (point: TempoPoint, isFirst: boolean, e: React.PointerEvent) => {
            // 数位笔 / 触摸不拖 tempo 标志：标志 ~15px 高，零阈值按下即拖。
            if (shouldSuppressHoverSideEffects(e.nativeEvent)) return;
            if (isFirst || e.button !== 0) return;
            e.preventDefault();
            e.stopPropagation();
            try {
                (e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId);
            } catch {
                // ignore
            }
            const baseTempoMap = tempoMap ?? { points: [point] };
            dragRef.current = {
                pointId: point.id,
                startClientX: e.clientX,
                startSec: point.positionSec,
                startPointerSec: pointerSecAtClientX(e.clientX),
                startPxPerSec: dragPxPerSecRef.current,
                baseTempoMap,
                // 吸附网格用**移除本点**后的地图（见 `snapTempoPosition.gridTempoMap`）：
                // 被拖的点不参与自己要落位的网格，否则它会把自己的段原点带进候选集，
                // 使"本该有的网格线"（如 1.0s）消失。快照仍在按下时固定，避免网格
                // 随标签实时漂移。
                snapTempoMap: removeTempoPoint(baseTempoMap, point.id) ?? baseTempoMap,
            };
            beginSnapGesture();
            setDraggingId(point.id);
            setSelectedId(point.id);
        },
        [pointerSecAtClientX, tempoMap, setSelectedId],
    );

    useEffect(() => {
        if (!draggingId) return;
        // 拖拽主 effect 不依赖 tempoMap（经 dragTempoMapRef 读取）：拖拽每帧
        // onChange(draft) 都会更新 map，若作为依赖会让 effect 每帧卸载/重挂
        // window 监听与 abort 注册。“map 被外部清空”的取消逻辑由下方独立
        // 的小 effect 承担。
        if (!dragTempoMapRef.current) return;
        const handleMove = (e: PointerEvent) => {
            // 记下最近一次指针事件：视口在拖拽期间被改变（滚轮滚动/缩放）时要按它重放
            // （见下方"视口变化即重放"的 effect），否则标签会与光标脱开。
            lastDragPointerRef.current = e;
            const drag = dragRef.current;
            const liveMap = dragTempoMapRef.current;
            if (!drag || !liveMap) return;
            // 【落点 = 锚点跟随光标，抓取偏移按**屏幕像素**恒定】见 `startPointerSec`
            // 的说明：偏移恒定 ⇒ 标签始终贴在光标下的同一处，缩放不会把它越拉越远；
            // 而"光标时间"读的是行根的 DOM 实时位置 ⇒ 滚动/缩放后（含重放）都成立。
            const pointerSecNow = pointerSecAtClientX(e.clientX);
            if (!Number.isFinite(pointerSecNow)) return;
            // 【拖拽启动阈值】指针未越过阈值前**不改变**变化点。
            //
            // 双击标签进入编辑时，第一下点击的按下与抬起之间几乎总会有 1-2px 抖动；
            // 此前任何位移都会立刻进入"拖拽"并应用吸附，于是变化点被挪到最近的吸附位
            // —— 双击后输入框出现在**被挪动过**的位置，看起来"输入框偏移了"，而且
            // 挪到哪里取决于相邻变化点（它们决定吸附候选集），正好对应"和前一个
            // 变化点标签是否接近有关"。
            //
            // 判据用**指针的屏幕位移**（与缩放、滚动都无关），越过阈值才开闸；开闸后
            // 落点完全由光标决定（不再累加位移），因此不存在"按旧尺子解释起点"的问题。
            if (resolveTempoDragOffsetPx(e.clientX - drag.startClientX) === 0) return;
            const rawSec = Math.max(
                0,
                drag.startSec +
                    anchoredDeltaSec({
                        anchorSec: drag.startSec,
                        startPointerSec: drag.startPointerSec,
                        startPxPerSec: drag.startPxPerSec,
                        pointerSec: pointerSecNow,
                        pxPerSec: dragPxPerSecRef.current,
                    }),
            );
            // 吸附网格必须使用拖拽开始时的 Tempo Map 快照：变化点自身移动会改变
            // 其后的网格原点/BPM，若用实时 tempoMap 计算吸附，会使网格跟着标签移动，
            // 造成“刚脱离吸附又被自己拉回”的一顿一顿效果。
            const mapFallback = baseFallbackOf(drag.baseTempoMap);
            let sec = rawSec;
            // "拖动时切换吸附"：修饰键把吸附总开关临时取反（开→关 / 关→开）。
            const effectiveSnap = computeEffectiveSnap(snapEnabled, isModifierActive(noSnapKb, e));
            if (effectiveSnap) {
                sec = snapTempoPosition(rawSec, effectiveSnap, drag.baseTempoMap, mapFallback.bpm, {
                    originSec: drag.startSec,
                    manageHighlight: true,
                    gridTempoMap: drag.snapTempoMap,
                    // 起点作为**冻结候选**：允许精确拖回原位（它已不在网格上）。
                    extraCandidates: [{ sec: drag.startSec, kind: "grid", priority: 10 }],
                });
            } else {
                // 修饰键临时关闭吸附时必须显式清除高亮：否则此前帧发布的
                // 吸附竖线会冻结在画面上，直到 mouseup 才消失。
                clearSnapHighlights(SNAP_HIGHLIGHT_GROUP);
            }
            // 不与其它点重叠、不越过相邻点：用相邻点钳制实现
            // （最小间距按工程 BPM 折算 1/16 拍）。
            // 快速拖拽若跨越相邻点，点数组会乱序（updateTempoPoint 虽会
            // 防御性重排，但 UI 上点会互相穿插），钳制是正确行为。
            const minGapSec = 60 / Math.max(1, mapFallback.bpm) / 16;
            // 末点的上限不能再取 projectSec：它由 clips 末尾派生
            // （getDynamicProjectSec 对空工程返回 1 秒），拿它当速度标记的位置
            // 上限，会把标记一把钳到工程开头、且此后再也拖不动。速度标记属于
            // 时间轴本身，与 clip 分布无关，因此上限取"工程末尾与当前视口末尾"
            // 的较大者——保证标记始终落在用户看得见、够得着的范围内。
            const viewportEndSec =
                (dragScrollLeftRef.current + Math.max(0, dragViewportWidthRef.current)) /
                Math.max(1e-9, dragPxPerSecRef.current);
            sec = clampTempoPointSec({
                points: liveMap.points,
                pointId: drag.pointId,
                desiredSec: sec,
                minGapSec,
                maxSec: Math.max(projectSec, viewportEndSec),
            });
            const draft = updateTempoPoint(liveMap, drag.pointId, { positionSec: sec });
            dragDraftRef.current = draft;
            onChange(draft);
        };
        const handleUp = () => {
            unregisterAbort(); // 收尾第一步注销失焦守卫（幂等防双触发）
            const draft = dragDraftRef.current;
            dragRef.current = null;
            dragDraftRef.current = null;
            endSnapGesture();
            // 拖拽结束：清除吸附竖线高亮（endSnapGesture 深度归零亦会兜底）。
            clearSnapHighlights(SNAP_HIGHLIGHT_GROUP);
            setDraggingId(null);
            if (draft) commitMap(draft);
        };
        // 失焦取消：切屏期间 pointerup/pointercancel 不送达本窗口，blur 时
        // 走与 handleUp 完全相同的收尾（提交已拖到的位置，防止标签卡在
        // 拖拽态 / 吸附高亮冻结）。
        const unregisterAbort = registerDragAbort(handleUp);
        dragMoveHandlerRef.current = handleMove;
        window.addEventListener("pointermove", handleMove);
        window.addEventListener("pointerup", handleUp);
        window.addEventListener("pointercancel", handleUp);
        return () => {
            unregisterAbort();
            dragMoveHandlerRef.current = null;
            window.removeEventListener("pointermove", handleMove);
            window.removeEventListener("pointerup", handleUp);
            window.removeEventListener("pointercancel", handleUp);
        };
    }, [
        draggingId,
        snapEnabled,
        noSnapKb,
        snapTempoPosition,
        baseFallbackOf,
        onChange,
        commitMap,
        projectSec,
        // 引用恒稳定（useCallback([])：pxPerSec 经 dragPxPerSecRef 读取），
        // 加入不会引起监听重挂。
        pointerSecAtClientX,
    ]);

    // 拖拽进行中 Tempo Map 被外部清空（撤销/远程同步等）的兜底：独立小
    // effect 只在“清空”时收尾，避免把 tempoMap 放进拖拽主 effect 的依赖。
    useEffect(() => {
        if (tempoMap || !draggingId) return;
        if (dragRef.current) {
            dragRef.current = null;
            dragDraftRef.current = null;
            endSnapGesture();
            clearSnapHighlights(SNAP_HIGHLIGHT_GROUP);
            setDraggingId(null);
        }
    }, [tempoMap, draggingId]);

    useEffect(
        () => () => {
            if (dragRef.current) {
                dragRef.current = null;
                endSnapGesture();
            }
        },
        [],
    );

    return {
        rowRef,
        draggingId,
        setDraggingId,
        dragRef,
        dragDraftRef,
        dragPxPerSecRef,
        pointerSecAtClientX,
        startFlagDrag,
    };
}
