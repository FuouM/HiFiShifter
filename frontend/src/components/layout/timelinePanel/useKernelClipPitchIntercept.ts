/**
 * Clip pitch-drag takeover: when the pitch-drag modifier is held, a kernel clip
 * pointer-down is handed to `useClipPitchDrag` instead of the kernel gesture.
 */

import React from "react";
import { isModifierActive } from "../../../features/keybindings/keybindingsSlice";
import { useClipPitchDrag } from "../timeline/hooks/useClipPitchDrag";
import { formatPitchDragCents } from "../timeline/clipPitchDrag";
import type { useI18n } from "../../../i18n/I18nProvider";
import type { TimelineStateResult } from "../timeline/hooks/useTimelineState";
import type { KernelClipInterceptRef } from "./useKernelInteractions";

export interface KernelClipPitchInterceptArgs {
    t: ReturnType<typeof useI18n>["t"];
    sessionRef: TimelineStateResult["sessionRef"];
    dispatch: TimelineStateResult["dispatch"];
    paramFineAdjustKb: TimelineStateResult["paramFineAdjustKb"];
    pitchDragKb: TimelineStateResult["pitchDragKb"];
    kernelClipInterceptRef: KernelClipInterceptRef;
}

/** Clip pitch drag (`modifier.clipPitchDrag` + drag) delegated from the kernel's clip pointer-down. */
export function useKernelClipPitchIntercept({
    t,
    sessionRef,
    dispatch,
    paramFineAdjustKb,
    pitchDragKb,
    kernelClipInterceptRef,
}: KernelClipPitchInterceptArgs) {
    const formatClipPitchDragTooltip = React.useCallback(
        (cents: number) =>
            t("clip_pitch_drag_tooltip").replace("{delta}", formatPitchDragCents(cents)),
        [t],
    );
    const { startClipPitchDrag, pitchDragTooltip } = useClipPitchDrag({
        sessionRef,
        dispatch,
        fineAdjustKb: paramFineAdjustKb,
        formatDragTooltip: formatClipPitchDragTooltip,
    });

    /**
     * 内核 clip 左键按下拦截：`Alt + Shift`（`modifier.clipPitchDrag`）按住时
     * 把这次手势**整体交给旧实现的 `useClipPitchDrag`**。
     *
     * 【为什么委托而不是重写】该手势是一台带异步状态机的完整实现：先取基准参数帧、
     * 逐帧节流写后端预览、undo group 惰性开启、收尾提交 / 回滚、tooltip 发布。
     * 内核侧重写会产生第二份音高语义；委托则天然与旧实现一致（tooltip 浮层也已
     * 由面板渲染，与渲染模式无关）。
     *
     * 特殊说明：旧 hook 需要「React 合成事件」形态的入参（只用 button / pointerId /
     * clientX / clientY / preventDefault / stopPropagation / currentTarget），因此这里
     * 构造一个最小鸭子类型对象（与旧 `ClipHeader` 调用 `startEditDrag` 的手法一致）。
     */
    const handleKernelClipPointerDownIntercept = React.useCallback(
        (args: {
            clipId: string;
            clientX: number;
            clientY: number;
            pointerId: number;
            modifiers: { ctrlKey: boolean; shiftKey: boolean; altKey: boolean; metaKey: boolean };
            container: HTMLElement;
        }): boolean => {
            if (!isModifierActive(pitchDragKb, args.modifiers)) return false;
            const clip = sessionRef.current.clips.find((item) => item.id === args.clipId);
            if (clip === undefined) return false;
            startClipPitchDrag(
                {
                    button: 0,
                    pointerId: args.pointerId,
                    clientX: args.clientX,
                    clientY: args.clientY,
                    preventDefault: () => undefined,
                    stopPropagation: () => undefined,
                    currentTarget: args.container,
                } as unknown as React.PointerEvent<HTMLDivElement>,
                args.clipId,
            );
            return true;
        },
        [pitchDragKb, sessionRef, startClipPitchDrag],
    );
    kernelClipInterceptRef.current = handleKernelClipPointerDownIntercept;
    return { pitchDragTooltip };
}
