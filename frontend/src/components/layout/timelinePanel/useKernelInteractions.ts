/**
 * Kernel interaction table of the timeline panel: maps kernel gesture callbacks to the
 * panel's handlers, with host capability flags (read-only geometry / fade axes).
 */

import React from "react";
import type { TimelineKernelInteractions } from "../timeline/kernel/host/hostInteractions";
import {
    isHostGeometryReadOnly,
    canEditFadeShape,
    canEditFadeCurvature,
} from "../../../services/hostCapabilities";
import { requestResetFadeCurvature } from "../timeline/fadeContextMenuBus";
import { clipHasMidiTake } from "../../../utils/takeContentKind";
import { openMidiEditor } from "../../../features/midiEditor/openMidiEditor";
import { store, type AppDispatch } from "../../../app/store";
import type { TimelineLiveSession } from "../timeline/hooks/timelineSessionSelectors";

/** Pointer-down on a clip as reported by the kernel (before it starts its own gesture). */
export type KernelClipPointerDownArgs = {
    clipId: string;
    clientX: number;
    clientY: number;
    pointerId: number;
    modifiers: { ctrlKey: boolean; shiftKey: boolean; altKey: boolean; metaKey: boolean };
    container: HTMLElement;
};

/** Panel-side takeover of a clip pointer-down; returns true when the panel took the gesture. */
export type KernelClipInterceptRef = React.MutableRefObject<
    ((args: KernelClipPointerDownArgs) => boolean) | null
>;

/** Every handler the kernel interaction object forwards, typed by its interaction slot. */
export interface KernelInteractionHandlers {
    handleCrossfadeCycleClick: TimelineKernelInteractions["onCrossfadeCycle"];
    handleFadeShapeCycleClick: TimelineKernelInteractions["onFadeShapeCycle"];
    handleKernelActivateTake: TimelineKernelInteractions["onActivateTake"];
    handleKernelBadgeEditStart: TimelineKernelInteractions["onBadgeEditStart"];
    handleKernelBoxSelectCommit: TimelineKernelInteractions["onBoxSelectCommit"];
    handleKernelBoxSelectPreview: TimelineKernelInteractions["onBoxSelectPreview"];
    handleKernelBoxSelectToParamSelection: TimelineKernelInteractions["onBoxSelectToParamSelection"];
    handleKernelClipHover: TimelineKernelInteractions["onClipHover"];
    handleKernelClipParamSelectionGesture: TimelineKernelInteractions["onClipParamSelectionGesture"];
    handleKernelContextMenu: TimelineKernelInteractions["onContextMenu"];
    handleKernelCrossfadeGripCommit: TimelineKernelInteractions["onCrossfadeGripCommit"];
    handleKernelCrossfadeGripPreview: TimelineKernelInteractions["onCrossfadeGripPreview"];
    handleKernelDragCommit: TimelineKernelInteractions["onDragCommit"];
    handleKernelDragPreview: TimelineKernelInteractions["onDragPreview"];
    handleKernelFadeCommit: TimelineKernelInteractions["onFadeCommit"];
    handleKernelFadeContextMenu: TimelineKernelInteractions["onFadeContextMenu"];
    handleKernelFadeHover: TimelineKernelInteractions["onFadeHover"];
    handleKernelFadePreview: TimelineKernelInteractions["onFadePreview"];
    handleKernelGainDragCommit: TimelineKernelInteractions["onGainDragCommit"];
    handleKernelGainDragPreview: TimelineKernelInteractions["onGainDragPreview"];
    handleKernelGainReset: TimelineKernelInteractions["onGainReset"];
    handleKernelOpenClipFormant: TimelineKernelInteractions["onOpenClipFormant"];
    handleKernelRateBadgeMenu: TimelineKernelInteractions["onRateBadgeMenu"];
    handleKernelRenameClipStart: TimelineKernelInteractions["onRenameClipStart"];
    handleKernelSeek: TimelineKernelInteractions["onSeek"];
    handleKernelSeekTo: TimelineKernelInteractions["onSeekTo"];
    handleKernelSelectClip: TimelineKernelInteractions["onSelectClip"];
    handleKernelSnapOffsetCommit: TimelineKernelInteractions["onSnapOffsetCommit"];
    handleKernelSnapOffsetPreview: TimelineKernelInteractions["onSnapOffsetPreview"];
    handleKernelToggleClipMute: TimelineKernelInteractions["onToggleClipMute"];
    handleKernelTrimCommit: TimelineKernelInteractions["onTrimCommit"];
    handleKernelTrimPreview: TimelineKernelInteractions["onTrimPreview"];
    handleToggleGroupDisabled: TimelineKernelInteractions["onToggleGroupDisabled"];
}

/** What the MIDI entry points (clip double-click, MIDI chip) need to open the editor. */
export interface KernelMidiEditorContext {
    dispatch: AppDispatch;
    sessionRef: React.MutableRefObject<TimelineLiveSession>;
}

/**
 * Interaction callbacks handed to `TimelineKernelView`, memoized on every handler they
 * reference. Clip pointer-down interception goes through `kernelClipInterceptRef`.
 */
export function useKernelInteractions(
    handlers: KernelInteractionHandlers,
    kernelClipInterceptRef: KernelClipInterceptRef,
    { dispatch, sessionRef }: KernelMidiEditorContext,
) {
    const {
        handleCrossfadeCycleClick,
        handleFadeShapeCycleClick,
        handleKernelActivateTake,
        handleKernelBadgeEditStart,
        handleKernelBoxSelectCommit,
        handleKernelBoxSelectPreview,
        handleKernelBoxSelectToParamSelection,
        handleKernelClipHover,
        handleKernelClipParamSelectionGesture,
        handleKernelContextMenu,
        handleKernelCrossfadeGripCommit,
        handleKernelCrossfadeGripPreview,
        handleKernelDragCommit,
        handleKernelDragPreview,
        handleKernelFadeCommit,
        handleKernelFadeContextMenu,
        handleKernelFadeHover,
        handleKernelFadePreview,
        handleKernelGainDragCommit,
        handleKernelGainDragPreview,
        handleKernelGainReset,
        handleKernelOpenClipFormant,
        handleKernelRateBadgeMenu,
        handleKernelRenameClipStart,
        handleKernelSeek,
        handleKernelSeekTo,
        handleKernelSelectClip,
        handleKernelSnapOffsetCommit,
        handleKernelSnapOffsetPreview,
        handleKernelToggleClipMute,
        handleKernelTrimCommit,
        handleKernelTrimPreview,
        handleToggleGroupDisabled,
    } = handlers;
    const kernelInteractions = React.useMemo(
        () => ({
            geometryReadOnly: isHostGeometryReadOnly(),
            // 【为什么拆成两个标志】形状与曲率同门槛（都要宿主版本分得清轴语义），
            // 但分开表达让"哪件事被关掉"一目了然；长度永远可写，不受这两个影响。
            fadeShapeReadOnly: !canEditFadeShape(),
            fadeCurvatureReadOnly: !canEditFadeCurvature(),
            onSeek: handleKernelSeek,
            onSeekTo: handleKernelSeekTo,
            onSelectClip: handleKernelSelectClip,
            onClipParamSelectionGesture: handleKernelClipParamSelectionGesture,
            onToggleClipMute: handleKernelToggleClipMute,
            onToggleGroupDisabled: handleToggleGroupDisabled,
            onOpenClipFormant: handleKernelOpenClipFormant,
            onRateBadgeMenu: handleKernelRateBadgeMenu,
            onRenameClipStart: handleKernelRenameClipStart,
            onBadgeEditStart: handleKernelBadgeEditStart,
            // 拦截经 ref 中转：面板的接管实现（音高拖拽）在渲染后段才实例化。
            onClipDoubleClick: ({ clipId }: { clipId: string }) => {
                const current = sessionRef.current;
                const target = current.clips.find((entry) => entry.id === clipId);
                // 【判据是"这条 Clip 里有没有 MIDI Take"】混合 Take 的 Clip 在
                // active 是音频时也必须能双击打开 —— 否则用户以为它没有 MIDI。
                if (!target || !clipHasMidiTake(target)) return false;
                if (!current.timelineSnap.doubleClickMidiClipOpensEditor) return false;
                // takeId = null ⇒ 跟随 active；目标解析器会把"active 是音频"的
                // 混合 Clip 解析到它的第一条 MIDI Take。
                openMidiEditor(dispatch, store.getState, clipId, null);
                return true;
            },
            // MIDI 身份 chip：左键永远打开编辑器（不读"双击打开"设置）。
            onMidiChipActivate: (clipId: string) => {
                const current = sessionRef.current;
                const target = current.clips.find((entry) => entry.id === clipId);
                if (!target || !clipHasMidiTake(target)) return;
                openMidiEditor(dispatch, store.getState, clipId, null);
            },
            onClipPointerDownIntercept: (args: {
                clipId: string;
                clientX: number;
                clientY: number;
                pointerId: number;
                modifiers: {
                    ctrlKey: boolean;
                    shiftKey: boolean;
                    altKey: boolean;
                    metaKey: boolean;
                };
                container: HTMLElement;
            }) => kernelClipInterceptRef.current?.(args) ?? false,
            onGainDragPreview: handleKernelGainDragPreview,
            onGainDragCommit: handleKernelGainDragCommit,
            onGainReset: handleKernelGainReset,
            onCrossfadeGripPreview: handleKernelCrossfadeGripPreview,
            onCrossfadeGripCommit: handleKernelCrossfadeGripCommit,
            onFadeShapeCycle: handleFadeShapeCycleClick,
            onCrossfadeCycle: handleCrossfadeCycleClick,
            // 重置曲率走既有总线（旧实现同样经它派发）：消费者在淡变相关的 hook 里，
            // 这条契约与渲染模式无关。内核只给「哪些侧」，请求包络由这里组装。
            onResetFadeCurvature: (sides: Array<{ clipId: string; isOut: boolean }>) => {
                if (canEditFadeCurvature()) requestResetFadeCurvature({ sides });
            },
            onDragPreview: handleKernelDragPreview,
            onDragCommit: handleKernelDragCommit,
            onTrimPreview: handleKernelTrimPreview,
            onTrimCommit: handleKernelTrimCommit,
            onFadePreview: handleKernelFadePreview,
            onFadeCommit: handleKernelFadeCommit,
            onSnapOffsetPreview: handleKernelSnapOffsetPreview,
            onSnapOffsetCommit: handleKernelSnapOffsetCommit,
            onBoxSelectPreview: handleKernelBoxSelectPreview,
            onBoxSelectCommit: handleKernelBoxSelectCommit,
            onBoxSelectToParamSelection: handleKernelBoxSelectToParamSelection,
            onContextMenu: handleKernelContextMenu,
            // 【为什么永远提供】此前轴版本读不出来时这里给 `undefined`，于是淡变右键
            // 菜单**整个消失**、降级到通用 clip 菜单 —— 用户连"重置曲率/看形状"的入口
            // 都找不到。菜单内部已经按能力降级（形状行不可选时给说明文字，曲率滑杆
            // 照常），所以"给菜单"和"能不能写"是两件事，不该混成一个闸门。
            onFadeContextMenu: handleKernelFadeContextMenu,
            onFadeHover: handleKernelFadeHover,
            onClipHover: handleKernelClipHover,
            onActivateTake: handleKernelActivateTake,
        }),
        [
            handleKernelSeek,
            handleKernelSeekTo,
            handleKernelSelectClip,
            handleKernelDragPreview,
            handleKernelDragCommit,
            handleKernelTrimPreview,
            handleKernelTrimCommit,
            handleKernelFadePreview,
            handleKernelFadeCommit,
            handleKernelSnapOffsetPreview,
            handleKernelSnapOffsetCommit,
            handleKernelBoxSelectPreview,
            handleKernelBoxSelectCommit,
            handleKernelBoxSelectToParamSelection,
            handleKernelContextMenu,
            handleKernelFadeContextMenu,
            handleKernelFadeHover,
            handleKernelClipHover,
            handleKernelActivateTake,
            handleKernelRateBadgeMenu,
            // 下面这些回调内联在 `kernelInteractions` 里（或经局部函数转发），
            // 原先同样漏在依赖数组外：`useMemo` 会继续持有**首帧闭包**，表现为
            // 「改了设置 / 选择后，内核手势仍按旧值执行」。依赖数组必须与
            // useMemo 体内引用的回调一一对应。
            handleKernelClipParamSelectionGesture,
            handleKernelToggleClipMute,
            handleToggleGroupDisabled,
            handleKernelOpenClipFormant,
            handleKernelRenameClipStart,
            handleKernelBadgeEditStart,
            handleKernelGainDragPreview,
            handleKernelGainDragCommit,
            handleKernelGainReset,
            handleKernelCrossfadeGripPreview,
            handleKernelCrossfadeGripCommit,
            handleFadeShapeCycleClick,
            handleCrossfadeCycleClick,
            // Stable ref object (identity never changes).
            kernelClipInterceptRef,
            dispatch,
            sessionRef,
        ],
    );
    return kernelInteractions;
}
