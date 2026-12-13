/**
 * Keyboard during a vibrato drag: pair resets, preset switching and
 * depth / rate steps.
 */

import { useEffect } from "react";
import {
    matchedVibratoResetSlots,
    resolveVibratoDragKeyboardAdjustment,
    resolveVibratoPairReset,
    resolveVibratoPresetSwitch,
    type VibratoAdjustTarget,
    type VibratoDragResetIntent,
    type VibratoDragResetBindings,
    type VibratoDragResetSlot,
} from "../vibratoDragAdjust";
import {
    cycleVibratoChoice,
    vibratoCycleAnchorId,
    type VibratoChoice,
} from "../../../../features/vibrato/vibratoPresetList";
import type { PianoRollInteractionsArgs, VibratoDragState } from "./types";
import type { RefObject } from "react";

export function useVibratoDragKeyboard(
    args: PianoRollInteractionsArgs,
    locals: {
        readonly vibratoStateRef: RefObject<VibratoDragState | null>;
        readonly vibratoResetSlotsRef: RefObject<Set<VibratoDragResetSlot>>;
        readonly applyVibratoReset: (
            intent: VibratoDragResetIntent,
            clientX?: number,
            clientY?: number,
        ) => boolean;
        readonly applyVibratoChoice: (
            choice: VibratoChoice,
            clientX?: number,
            clientY?: number,
        ) => boolean;
        readonly applyVibratoDragAdjustment: (input: {
            target: VibratoAdjustTarget;
            direction: 1 | -1;
            steps: number;
            shiftHeld: boolean;
            fineEvent: { ctrlKey: boolean; shiftKey: boolean; altKey: boolean; metaKey?: boolean };
            clientX?: number;
            clientY?: number;
        }) => boolean;
    },
) {
    const {
        vibratoPresetPrevKb,
        vibratoPresetNextKb,
        vibratoDragAmplitudeIncreaseKb,
        vibratoDragAmplitudeDecreaseKb,
        vibratoDragFrequencyIncreaseKb,
        vibratoDragFrequencyDecreaseKb,
        paramFineAdjustKb,
        vibratoPresetCycleList,
        toolMode,
    } = args;
    const {
        vibratoStateRef,
        vibratoResetSlotsRef,
        applyVibratoReset,
        applyVibratoChoice,
        applyVibratoDragAdjustment,
    } = locals;
    useEffect(() => {
        const resetBindings: VibratoDragResetBindings = {
            presetPrev: vibratoPresetPrevKb,
            presetNext: vibratoPresetNextKb,
            amplitudeIncrease: vibratoDragAmplitudeIncreaseKb,
            amplitudeDecrease: vibratoDragAmplitudeDecreaseKb,
            frequencyIncrease: vibratoDragFrequencyIncreaseKb,
            frequencyDecrease: vibratoDragFrequencyDecreaseKb,
        };

        const onKeyDown = (e: globalThis.KeyboardEvent) => {
            if (!vibratoStateRef.current) return;

            // ── 双键重置 ──────────────────────────────────────────────
            // 先登记这次按住了哪些绑定槽，再看是否凑成一对。放在最前是因为凑成
            // 一对时本次按键就是"重置"，不该再落进下面的单键切换 / 调参分支 ——
            // 否则会先切一次预设、再重置，两个动作叠在一起。
            const matched = matchedVibratoResetSlots(e, resetBindings, paramFineAdjustKb);
            for (const slot of matched) vibratoResetSlotsRef.current.add(slot);
            if (matched.length > 0 && !e.repeat) {
                const intent = resolveVibratoPairReset(vibratoResetSlotsRef.current);
                if (intent) {
                    e.preventDefault();
                    e.stopPropagation();
                    applyVibratoReset(intent);
                    return;
                }
            }

            // 预设切换先判：`,` / `.` 的命中与深度 / 速率的绑定互斥（默认值
            // 不重叠，但用户可能把它们绑到同一个键上），先把离散跳转判掉。
            const switchDirection = resolveVibratoPresetSwitch(
                e,
                vibratoPresetPrevKb,
                vibratoPresetNextKb,
                paramFineAdjustKb,
            );
            if (switchDirection) {
                e.preventDefault();
                e.stopPropagation();
                // 起点按**工具**推导：直线工具在序列里占着直线预设的位置，
                // 拿活动预设当起点会让"从直线工具轮转一步"跳到别处。
                const anchorId = vibratoCycleAnchorId({
                    lineTool: vibratoStateRef.current.tool === "line",
                    currentPresetId: vibratoStateRef.current.working.preset.id,
                });
                const choice = cycleVibratoChoice(
                    vibratoPresetCycleList,
                    anchorId,
                    switchDirection,
                );
                if (choice) applyVibratoChoice(choice);
                return;
            }

            const adjustment = resolveVibratoDragKeyboardAdjustment(
                e,
                {
                    amplitudeIncrease: vibratoDragAmplitudeIncreaseKb,
                    amplitudeDecrease: vibratoDragAmplitudeDecreaseKb,
                    frequencyIncrease: vibratoDragFrequencyIncreaseKb,
                    frequencyDecrease: vibratoDragFrequencyDecreaseKb,
                },
                paramFineAdjustKb,
            );
            if (!adjustment) return;

            e.preventDefault();
            e.stopPropagation();

            applyVibratoDragAdjustment({
                target: adjustment.target,
                direction: adjustment.direction,
                steps: 1,
                shiftHeld: e.shiftKey,
                fineEvent: e,
            });
        };

        // 松键即注销该槽。不依赖拖拽状态：拖拽可能在两次按键之间结束，
        // 那时仍要把槽清掉（拖拽结束本身也会整体清空，这里是兜底）。
        const onKeyUp = (e: globalThis.KeyboardEvent) => {
            const matched = matchedVibratoResetSlots(e, resetBindings, paramFineAdjustKb);
            for (const slot of matched) vibratoResetSlotsRef.current.delete(slot);
        };

        // 失焦（切到别的窗口）时按键状态会丢失：整体清空，避免残留把后续的
        // 单击误判成"双键"。
        const onBlur = () => vibratoResetSlotsRef.current.clear();

        window.addEventListener("keydown", onKeyDown, true);
        window.addEventListener("keyup", onKeyUp, true);
        window.addEventListener("blur", onBlur);
        return () => {
            window.removeEventListener("keydown", onKeyDown, true);
            window.removeEventListener("keyup", onKeyUp, true);
            window.removeEventListener("blur", onBlur);
        };
    }, [
        applyVibratoDragAdjustment,
        applyVibratoReset,
        applyVibratoChoice,
        toolMode,
        vibratoDragAmplitudeIncreaseKb,
        vibratoDragAmplitudeDecreaseKb,
        vibratoDragFrequencyIncreaseKb,
        vibratoDragFrequencyDecreaseKb,
        vibratoPresetPrevKb,
        vibratoPresetNextKb,
        vibratoPresetCycleList,
        paramFineAdjustKb,
        vibratoStateRef,
        vibratoResetSlotsRef,
    ]);
}
