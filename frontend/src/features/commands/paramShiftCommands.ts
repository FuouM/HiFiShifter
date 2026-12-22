/**
 * Parameter-editor commands of the app command table (`appCommands.ts`):
 * shifting the parameter line of the selected clips, shifting the range
 * selection, and cycling the drag direction.
 */
import { getParamShiftStep } from "../../components/layout/pianoRoll/paramShiftStep";
import { withParamUndoGroup } from "../../components/layout/pianoRoll/withParamUndoGroup";
import { paramsApi } from "../../services/api";
import type { ParamFramesPayload, ProcessorParamDescriptor } from "../../types/api";
import { resolveParamShiftIntent } from "../keybindings/paramShiftActions";
import type { ActionId } from "../keybindings/types";
import { resolveDragDirectionTool } from "../session/dragDirection";
import { isSelectionParamEditInFlight } from "../session/selectionEditInFlight";
import { persistUiSettings } from "../session/thunks/runtimeThunks";
import { cycleDragDirection } from "../session/slices/paramEditorPrefsSlice";
import { checkpointHistory } from "../session/sessionActions";
import { resolveRootTrackId } from "../session/trackUtils";
import { emitWindowCommand, fireWithHoldRepeat, type AppCommand } from "./commandContext";
import { applyParamShift, planParamShiftWindow } from "./paramShiftMath";
import { selectClips, selectTracks } from "../session/selectors/document";
import {
    selectEdgeSmoothnessPercent,
    selectEditParam,
    selectToolModes,
} from "../session/selectors/editorPrefs";
import {
    selectMultiSelectedClipIds,
    selectParamSelectionActive,
    selectSelectedClipId,
    selectSelectedTrackId,
} from "../session/selectors/selection";

const shiftParamLine: AppCommand = (ctx) => {
    // 三档幅度：默认 / 大幅（Shift，音高 = 一个八度等）/
    // 微调（Ctrl，音高 = 1 音分等），步长见 getParamShiftStep。
    // 方向/幅度由 resolveParamShiftIntent 统一解析（变体 id
    // 以 Large/Small 结尾，方向判定不能用 endsWith）。
    const intent = resolveParamShiftIntent(ctx.actionId);
    if (!intent || intent.selectionOp) return;
    const isUp = intent.isUp;
    const magnitude = intent.magnitude;
    const busyRef = ctx.ui.paramShiftBusy;
    const processorParamCache = ctx.ui.processorParamCache;
    // 长按 "=" / "-" / Shift+=" / Ctrl+=" = 连续上移/下移
    // 参数线。异步链路进行中时跳过本拍，避免 50ms 节奏下
    // IPC 与历史检查点堆积。
    fireWithHoldRepeat(ctx, ctx.actionId, (): boolean => {
        if (busyRef.current) return false;
        const state = ctx.getState();
        const rootTrkId = resolveRootTrackId(selectTracks(state), selectSelectedTrackId(state));
        if (!rootTrkId) return false;
        const editP = selectEditParam(state);
        const rootTrk = selectTracks(state).find((tr) => tr.id === rootTrkId);
        // pitch 参数需要 pitch 分析可用才能操作
        if (editP === "pitch") {
            if (!rootTrk?.composeEnabled || rootTrk.pitchAnalysisAlgo === "none") {
                return false;
            }
        }
        const selClipId = selectSelectedClipId(state);
        // 优先使用多选 clip 列表，否则 fallback 到单选
        const multiIds = selectMultiSelectedClipIds(state);
        const clipIds = multiIds.length >= 1 ? multiIds : selClipId ? [selClipId] : [];
        if (clipIds.length === 0) return false;
        const selClips = selectClips(state).filter((c) => clipIds.includes(c.id));
        if (selClips.length === 0) return false;
        const minSec = Math.min(...selClips.map((c) => c.startSec));
        const maxSec = Math.max(...selClips.map((c) => c.startSec + c.lengthSec));
        const plan = planParamShiftWindow(minSec, maxSec, selectEdgeSmoothnessPercent(state));
        busyRef.current = true;
        void (async () => {
            try {
                let descriptor: ProcessorParamDescriptor | undefined;
                if (editP !== "pitch" && rootTrk?.pitchAnalysisAlgo) {
                    const algo = rootTrk.pitchAnalysisAlgo;
                    let descriptors = processorParamCache.get(algo);
                    if (!descriptors) {
                        try {
                            descriptors = await paramsApi.getProcessorParams(algo);
                            processorParamCache.set(algo, descriptors);
                        } catch {
                            descriptors = undefined;
                        }
                    }
                    descriptor = descriptors?.find((param) => param.id === editP);
                }
                const step = getParamShiftStep(editP, descriptor, magnitude);
                const delta = isUp ? step : -step;

                const extRes = await paramsApi.getParamFrames(
                    rootTrkId,
                    editP,
                    plan.extStart,
                    plan.extCount,
                    1,
                );
                if (!extRes?.ok) return;
                const extPayload = extRes as ParamFramesPayload;
                const beforeDense = (extPayload.edit ?? []).map((v) => Number(v) || 0);
                const editedDense = applyParamShift(beforeDense, plan, delta, editP === "pitch");
                if (!editedDense) return;

                // 一次按键（含长按连发的一拍）= 一个宿主撤销块。
                // 这条路径是「整体上移 / 下移参数线」的全局快捷键
                // 兜底，整条命令只有这一次写入，因此分组直接包住它。
                const writeResult = await withParamUndoGroup("param_curve", () =>
                    paramsApi.setParamFrames(
                        rootTrkId,
                        editP,
                        plan.extStart,
                        editedDense,
                        true,
                        // 这一笔整段都改过（选区平滑），每一帧都是显式编辑。
                        new Array<boolean>(editedDense.length).fill(true),
                    ),
                );
                if (!writeResult?.ok) return;
                // 通知 PianoRoll 刷新曲线
                ctx.dispatch(checkpointHistory());
            } finally {
                busyRef.current = false;
            }
        })();
        return true;
    });
};

const shiftParamSelection: AppCommand = (ctx) => {
    // 选择范围平移同样分三档幅度；op 名沿用消费端（PianoRollPanel）
    // 的既有契约，幅度经事件 detail 透传（解析同上）。
    const intent = resolveParamShiftIntent(ctx.actionId);
    if (!intent || !intent.selectionOp) return;
    const op = intent.selectionOp;
    const magnitude = intent.magnitude;
    // 长按 "]" / "["（及 Shift/Ctrl 变体）= 连续上移/下移选区
    // 范围参数线。执行体在 PianoRollPanel，在途标记经
    // selectionEditInFlight 共享 —— 上一拍未完成时跳过本拍。
    // 首拍与音频块范围平移同构的守卫：无选区 / 无根轨道 /
    // pitch 不可用时不布防长按（否则空转重复直至松键）。
    fireWithHoldRepeat(ctx, ctx.actionId, (): boolean => {
        if (isSelectionParamEditInFlight()) return false;
        const state = ctx.getState();
        if (!selectParamSelectionActive(state)) return false;
        const rootTrkId = resolveRootTrackId(selectTracks(state), selectSelectedTrackId(state));
        if (!rootTrkId) return false;
        if (selectEditParam(state) === "pitch") {
            const rootTrk = selectTracks(state).find((tr) => tr.id === rootTrkId);
            if (!rootTrk?.composeEnabled || rootTrk.pitchAnalysisAlgo === "none") {
                return false;
            }
        }
        emitWindowCommand("hifi:editOp", { op, magnitude });
        return true;
    });
};

export const PARAM_SHIFT_COMMANDS: Partial<Record<ActionId, AppCommand>> = {
    "pianoRoll.cycleDragDirection": (ctx) => {
        // 与工具栏方向按钮同源（`resolveDragDirectionTool`：直线 / 颤音共用
        // vibrato 档，它们是同一条"起点 → 终点"手势）。
        ctx.dispatch(cycleDragDirection(resolveDragDirectionTool(selectToolModes(ctx.getState()))));
        void ctx.dispatch(persistUiSettings());
    },
    "pianoRoll.shiftParamUp": shiftParamLine,
    "pianoRoll.shiftParamDown": shiftParamLine,
    "pianoRoll.shiftParamUpLarge": shiftParamLine,
    "pianoRoll.shiftParamDownLarge": shiftParamLine,
    "pianoRoll.shiftParamUpSmall": shiftParamLine,
    "pianoRoll.shiftParamDownSmall": shiftParamLine,
    "pianoRoll.shiftParamUpSelection": shiftParamSelection,
    "pianoRoll.shiftParamDownSelection": shiftParamSelection,
    "pianoRoll.shiftParamUpSelectionLarge": shiftParamSelection,
    "pianoRoll.shiftParamDownSelectionLarge": shiftParamSelection,
    "pianoRoll.shiftParamUpSelectionSmall": shiftParamSelection,
    "pianoRoll.shiftParamDownSelectionSmall": shiftParamSelection,
};
