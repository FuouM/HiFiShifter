/**
 * Vibrato / line drag controls: preview repaint, HUD reporting, depth / rate
 * adjustment, preset switching and pair resets during a drag.
 */

import { useCallback, useRef } from "react";
import { persistUiSettings } from "../../../../features/session/thunks/runtimeThunks";
import { setActiveVibratoPreset } from "../../../../features/session/slices/presetsSlice";
import { setToolModePersistent } from "../../../../features/session/thunks/toolModeThunks";
import { createPinchStepState, type PinchStepState } from "../../../../utils/pinchGesture";
import {
    buildDragVibratoCurve,
    computeVibratoDragAdjustment,
    createDragWorking,
    resetVibratoDragDepth,
    resetVibratoDragRate,
    switchDragPreset,
    type VibratoAdjustTarget,
    type VibratoDragResetIntent,
    type VibratoDragResetSlot,
    type VibratoDragWorking,
} from "../vibratoDragAdjust";
import {
    findVibratoPreset,
    type VibratoChoice,
} from "../../../../features/vibrato/vibratoPresetList";
import { vibratoSeedForPreset } from "../../../../features/vibrato/vibratoSeed";
import { nextVibratoHudAnchor, vibratoHudState, type VibratoHudAnchor } from "../vibratoHudState";
import type { VibratoPreset } from "../../../../features/vibrato/vibratoTypes";
import type { PianoRollInteractionsArgs, VibratoDragState } from "./types";
import type { RefObject } from "react";

export function useVibratoDragControls(
    args: PianoRollInteractionsArgs,
    locals: {
        readonly snapDrawValue: (v: number, snapToggleHeld?: boolean, frame?: number) => number;
        readonly vibratoStateRef: RefObject<VibratoDragState | null>;
        readonly pointerFineWheelScale: (ev: {
            ctrlKey: boolean;
            shiftKey: boolean;
            altKey: boolean;
            metaKey?: boolean;
        }) => 1 | 0.1;
        readonly vibratoResetSlotsRef: RefObject<Set<VibratoDragResetSlot>>;
        readonly vibratoPinchRef: RefObject<PinchStepState>;
    },
) {
    const {
        editParam,
        paramViewRef,
        currentParamRange,
        strokeRef,
        resetLiveEditPreview,
        applyDenseToLiveEdit,
        invalidate,
        requestWaveformRepaint,
        onVibratoDragStateChange,
        dispatch,
        straightVibratoPreset,
        vibratoPresetCycleList,
        onVibratoDragEnd,
    } = args;
    const {
        snapDrawValue,
        vibratoStateRef,
        pointerFineWheelScale,
        vibratoResetSlotsRef,
        vibratoPinchRef,
    } = locals;
    /**
     * 按拖拽工作副本渲染整段颤音。
     *
     * 走 `buildDragVibratoCurve`（→ `buildVibratoCurve`）：波形、包络（渐入 /
     * 渐强 / 渐出）、速率渐变、不规则度、基线模式全部来自预设，只有深度与速率
     * 是本次拖拽覆盖的。
     *
     * 吸附仍按**合成后的值**逐帧作用 —— 这是刻意保留的行为：开着吸附时用户
     * 可以快速画出一条量化的参数线。
     */
    const buildVibratoDense = useCallback(
        (
            startFrame: number,
            startValue: number,
            endFrame: number,
            endValue: number,
            working: VibratoDragWorking,
            shiftHeld: boolean,
            seed: number,
        ) => {
            return buildDragVibratoCurve({
                working,
                startFrame,
                startValue,
                endFrame,
                endValue,
                param: editParam,
                framePeriodMs: paramViewRef.current?.framePeriodMs ?? 5,
                range: currentParamRange,
                snapFinalValue: (value, frame) => snapDrawValue(value, shiftHeld, frame),
                seed,
            });
        },
        [editParam, currentParamRange, paramViewRef, snapDrawValue],
    );

    /**
     * 重画拖拽预览（参数或预设变更后调用）。
     *
     * 先擦掉**上一帧写过的区间**（而不是丢弃整份覆盖层再整份拷贝 —— 那是每帧
     * 一次 O(窗口) 的拷贝），再按当前工作副本写入。`applyDenseToLiveEdit`
     * 内部会按需重建基准。
     */
    const repaintVibratoDragPreview = useCallback(
        (shiftHeld: boolean): boolean => {
            const vib = vibratoStateRef.current;
            if (!vib) return false;

            const st = strokeRef.current;
            const pvNow = paramViewRef.current;
            if (!st || !pvNow || st.pointerId !== vib.pointerId) return false;

            resetLiveEditPreview(pvNow);
            const built = buildVibratoDense(
                vib.startFrame,
                vib.startValue,
                vib.currentFrame,
                vib.currentValue,
                vib.working,
                shiftHeld,
                vib.seed,
            );
            vib.shiftHeld = shiftHeld;
            st.points = [
                { frame: vib.startFrame, value: vib.startValue },
                { frame: vib.currentFrame, value: vib.currentValue },
            ];
            applyDenseToLiveEdit(
                pvNow,
                built.minF,
                st.mode === "restore" ? null : built.dense,
                built.minF,
                built.maxF,
                st.mode,
            );
            invalidate();
            // 同上：live 覆盖只改 ref，波形面需显式重绘。
            requestWaveformRepaint();
            return true;
        },
        [
            vibratoStateRef,
            strokeRef,
            paramViewRef,
            resetLiveEditPreview,
            buildVibratoDense,
            applyDenseToLiveEdit,
            invalidate,
            requestWaveformRepaint,
        ],
    );

    /**
     * HUD 气泡的锚点（指针坐标）。
     *
     * 【为什么记下来】深度 / 速率也能由滚轮与方向键改，而**键盘事件没有指针坐标** ——
     * 若上报必须带上坐标，键盘调参就只能等下一次指针移动才刷新读数，用户看到的是
     * "气泡里的数字比曲线慢一拍"。这里存住最近一次指针位置，让所有调参路径都能
     * 立即上报（见 `nextVibratoHudAnchor`）。
     */
    const vibratoHudAnchorRef = useRef<VibratoHudAnchor | null>(null);

    /**
     * 把当前工作副本上报给面板（仅 HUD —— 切换的持久化走 dispatch）。
     *
     * @param clientX 新的指针横坐标；省略则沿用上一次的位置（滚轮 / 方向键调参）。
     * @param clientY 同上，纵坐标。
     */
    const reportVibratoDragState = useCallback(
        (clientX?: number, clientY?: number) => {
            const vib = vibratoStateRef.current;
            if (!vib || !onVibratoDragStateChange) return;
            vibratoHudAnchorRef.current = nextVibratoHudAnchor(
                vibratoHudAnchorRef.current,
                clientX,
                clientY,
            );
            const next = vibratoHudState(
                {
                    presetId: vib.working.preset.id,
                    depthCents: vib.working.depthCents,
                    rateHz: vib.working.rateHz,
                    depthAdjusted: vib.working.depthAdjusted,
                    rateAdjusted: vib.working.rateAdjusted,
                },
                vibratoHudAnchorRef.current,
            );
            if (next) onVibratoDragStateChange(next);
        },
        [onVibratoDragStateChange, vibratoStateRef],
    );

    const applyVibratoDragAdjustment = useCallback(
        (input: {
            target: VibratoAdjustTarget;
            direction: 1 | -1;
            steps: number;
            shiftHeld: boolean;
            fineEvent: {
                ctrlKey: boolean;
                shiftKey: boolean;
                altKey: boolean;
                metaKey?: boolean;
            };
            clientX?: number;
            clientY?: number;
        }): boolean => {
            const vib = vibratoStateRef.current;
            if (!vib) return false;

            const fineScale = pointerFineWheelScale(input.fineEvent);
            const next = computeVibratoDragAdjustment({
                editParam,
                currentParamRange,
                depthCents: vib.working.depthCents,
                rateHz: vib.working.rateHz,
                target: input.target,
                direction: input.direction,
                steps: input.steps,
                fineScale,
            });
            vib.working = {
                ...vib.working,
                depthCents: next.depthCents,
                rateHz: next.rateHz,
                // 只标记被调的那一个：另一个在切换预设时仍取新预设自带的值。
                depthAdjusted: vib.working.depthAdjusted || input.target === "depth",
                rateAdjusted: vib.working.rateAdjusted || input.target === "rate",
            };

            repaintVibratoDragPreview(input.shiftHeld);
            // 曲线是命令式重画的（立即生效），读数走 React 状态。这里**无条件**上报：
            // 滚轮 / 方向键改的也是深度与速率，若因为"没有指针坐标"就跳过，气泡里的
            // 数字要等下一次指针移动才追上 —— 那正是"读数比曲线慢一拍"。
            reportVibratoDragState(input.clientX, input.clientY);
            return true;
        },
        [
            vibratoStateRef,
            pointerFineWheelScale,
            editParam,
            currentParamRange,
            repaintVibratoDragPreview,
            reportVibratoDragState,
        ],
    );

    /**
     * 切换拖拽中的颤音预设。
     *
     * 波形 / 包络 / 摆放换成新预设（换的是"音色"）；本次手势若调过深度或速率，
     * 则这两个量跟着走（见 `switchDragPreset`）。切换后立刻按新预设重画 ——
     * 不重画的话用户要等下一次指针移动才看到变化。
     */
    const switchVibratoDragPreset = useCallback(
        (next: VibratoPreset, clientX?: number, clientY?: number): boolean => {
            const vib = vibratoStateRef.current;
            if (!vib) return false;
            vib.working = switchDragPreset(vib.working, next, editParam, currentParamRange);
            // 不规则度的种子跟着预设换：不同预设的"随机味"不一样，沿用旧种子
            // 会让两个预设的抖动图案完全相同。
            vib.seed = vibratoSeedForPreset(next);
            repaintVibratoDragPreview(vib.shiftHeld);
            // 与滚轮 / 方向键同理：换预设也要立刻刷新读数（预设名就在气泡里）。
            reportVibratoDragState(clientX, clientY);
            return true;
        },
        [
            vibratoStateRef,
            editParam,
            currentParamRange,
            repaintVibratoDragPreview,
            reportVibratoDragState,
        ],
    );

    /**
     * 把本次手势切到直线工具：工具、工作副本与种子一起换。
     *
     * 【为什么不写活动预设】直线工具是**工具**，不是音色。顺手把用户记住的活动
     * 预设改成直线预设，等于"我只是画条直线，你把我选的音色忘了" —— 下次切回
     * 颤音工具时，他会发现自己挑的预设没了。工具与预设是两条独立的记忆。
     */
    const switchDragToLineTool = useCallback(
        (clientX?: number, clientY?: number): boolean => {
            const vib = vibratoStateRef.current;
            if (!vib) return false;
            // 无条件断言：手势画的是什么，工具就必须是什么。重复断言由
            // `setToolModePersistent` 判重后跳过写盘，因此这里是免费的。
            vib.tool = "line";
            void dispatch(setToolModePersistent("line"));
            vib.working = createDragWorking(straightVibratoPreset, editParam, currentParamRange);
            vib.seed = vibratoSeedForPreset(straightVibratoPreset);
            repaintVibratoDragPreview(vib.shiftHeld);
            reportVibratoDragState(clientX, clientY);
            return true;
        },
        [
            vibratoStateRef,
            dispatch,
            straightVibratoPreset,
            editParam,
            currentParamRange,
            repaintVibratoDragPreview,
            reportVibratoDragState,
        ],
    );

    /**
     * 应用一次预设选择：要么切到直线工具，要么切到"颤音工具 + 某个预设"。
     *
     * 【语义】侧键 / `,` `.` / 预设子菜单与管理器是同一个动作 —— "我换了预设"。
     * 落在直线预设上时按 `VibratoChoice` 的规则变成"切到直线工具"（直线工具 ≡
     * 颤音工具 + 直线预设），因此**不必**在各调用点各写一份判断。
     *
     * 工作副本按 `switchDragPreset` 的规则更新：调过深度 / 速率就沿用本次手势的
     * 值（换音色不改幅度），没调过则取新预设自带的值。
     */
    const applyVibratoChoice = useCallback(
        (choice: VibratoChoice, clientX?: number, clientY?: number): boolean => {
            const vib = vibratoStateRef.current;
            if (!vib) return false;
            if (choice.tool === "line") return switchDragToLineTool(clientX, clientY);

            const next = findVibratoPreset(vibratoPresetCycleList, choice.presetId);
            if (!next) return false;
            // 从直线工具轮转出去 = 换回颤音工具：工具与预设一起变，否则会停在
            // "直线工具 + 一个颤音预设"这种既非此也非彼的状态上。
            //
            // 【为什么是断言而不是"仅当需要时切换"】手势的按键监听是 pointerdown
            // 时装上的，闭包里的 `toolMode` 属性停留在那一刻 —— 拿它做判断，从直线
            // 工具切回颤音预设时就会漏掉回切，出现"画的是颤音、工具却停在直线"。
            // 干脆每次都断言，重复的那次由 `setToolModePersistent` 判重跳过。
            vib.tool = "vibrato";
            void dispatch(setToolModePersistent("vibrato"));
            dispatch(setActiveVibratoPreset(next.id));
            void dispatch(persistUiSettings());
            return switchVibratoDragPreset(next, clientX, clientY);
        },
        [
            vibratoStateRef,
            switchDragToLineTool,
            vibratoPresetCycleList,
            dispatch,
            switchVibratoDragPreset,
        ],
    );

    /**
     * 双键重置：把本次手势的某个量（或整个工具）拉回已知状态。
     *
     * - `line`：切到直线工具并清掉两条调整记录 —— 直接画一条直线，不必先切走再切回。
     * - `depth` / `rate`：撤销本次手势对该量的微调（回到预设自带值）并清掉记录，
     *   于是下一次切换预设时该量会取新预设自己的值。
     */
    const applyVibratoReset = useCallback(
        (intent: VibratoDragResetIntent, clientX?: number, clientY?: number): boolean => {
            const vib = vibratoStateRef.current;
            if (!vib) return false;

            if (intent === "line") {
                return switchDragToLineTool(clientX, clientY);
            }
            if (intent === "depth") {
                vib.working = resetVibratoDragDepth(vib.working, editParam, currentParamRange);
            } else {
                vib.working = resetVibratoDragRate(vib.working);
            }

            repaintVibratoDragPreview(vib.shiftHeld);
            // 重置同样立刻刷新读数：深度 / 速率回到预设值，气泡不能停在旧数字上。
            reportVibratoDragState(clientX, clientY);
            return true;
        },
        [
            vibratoStateRef,
            repaintVibratoDragPreview,
            reportVibratoDragState,
            switchDragToLineTool,
            editParam,
            currentParamRange,
        ],
    );

    /** 拖拽结束时的收尾：清掉双键记录与气泡锚点并上报（面板据此清掉 HUD）。 */
    const finishVibratoDrag = useCallback(() => {
        vibratoResetSlotsRef.current.clear();
        // 锚点属于本次手势：留着会让下一次起手在"还没动过指针"时先用旧位置闪一下。
        vibratoHudAnchorRef.current = null;
        // 步进累加器同样属于本次手势：残留的不足一步的余量会带进下一次
        // 滚轮手势，让第一档提前（或跳过）一步。
        vibratoPinchRef.current = createPinchStepState();
        if (!onVibratoDragEnd) return;
        onVibratoDragEnd();
    }, [onVibratoDragEnd, vibratoPinchRef, vibratoResetSlotsRef]);
    return {
        buildVibratoDense,
        vibratoHudAnchorRef,
        reportVibratoDragState,
        applyVibratoDragAdjustment,
        applyVibratoChoice,
        applyVibratoReset,
        finishVibratoDrag,
    };
}
