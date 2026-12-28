/**
 * Piano-roll panel model: composes the ordered section hooks in `./model/` and returns
 * one group per view consumer (`view`, `toolbar`, `editor`, `overlays`).
 */
import { usePianoRollCoreState } from "./model/usePianoRollCoreState";
import { usePianoRollViewportState } from "./model/usePianoRollViewportState";
import { usePianoRollCurveState } from "./model/usePianoRollCurveState";
import { usePianoRollInteractionState } from "./model/usePianoRollInteractionState";
import { useParamBlockStateModel } from "./model/useParamBlockStateModel";
import { useParamBlockEditingModel } from "./model/useParamBlockEditingModel";
import { useParamBlockGestureModel } from "./model/useParamBlockGestureModel";
import { usePianoRollViewModel } from "./model/usePianoRollViewModel";
import { usePianoRollToolbarModel } from "./model/usePianoRollToolbarModel";
import { usePianoRollEditorModel } from "./model/usePianoRollEditorModel";
import { usePianoRollOverlaysModel } from "./model/usePianoRollOverlaysModel";

/**
 * 装配参数编辑器面板的模型。
 *
 * @param dockFormId 本窗体在停靠布局里的 id（判断是否与时间轴上下堆叠）。
 * @returns 面板视图层需要的全部状态、派生值与回调。
 */
export function usePianoRollPanelModel(dockFormId: string | undefined) {
    // Section hooks run in the original statement order: later sections read earlier
    // results, and their effects depend on running in this order. Do not reorder.
    const core = usePianoRollCoreState();
    const viewport = usePianoRollViewportState(dockFormId, core);
    const curves = usePianoRollCurveState(core, viewport);
    const interaction = usePianoRollInteractionState(core, viewport, curves);
    const blockState = useParamBlockStateModel(dockFormId, core, viewport, curves, interaction);
    const blockEditing = useParamBlockEditingModel(core, viewport, curves, interaction, blockState);
    const blockGestures = useParamBlockGestureModel(
        core,
        viewport,
        curves,
        interaction,
        blockState,
        blockEditing,
    );
    const view = usePianoRollViewModel(core, viewport);
    const toolbar = usePianoRollToolbarModel(core, viewport, curves, blockState);
    const editor = usePianoRollEditorModel(
        core,
        viewport,
        curves,
        interaction,
        blockState,
        blockGestures,
    );
    const overlays = usePianoRollOverlaysModel(
        core,
        viewport,
        curves,
        blockState,
        blockEditing,
        blockGestures,
    );

    /*
     * 【这个返回对象就是视图层的全部输入】One group per view consumer: `view` (outer frame +
     * playhead bridge), `toolbar` (ParamToolbar and its controls), `editor` (EditorArea),
     * `overlays` (PanelOverlays). A new field goes into the group of the view that reads it.
     */
    return { view, toolbar, editor, overlays };
}
/** 模型对象的类型：由实现推出，视图层据此声明 `Pick<>`。 */
export type PianoRollPanelModel = ReturnType<typeof usePianoRollPanelModel>;
/** Panel shell inputs: the outer frame and the playhead bridge. */
export type PianoRollViewModel = PianoRollPanelModel["view"];
/** Inputs of `ParamToolbar` and every control it renders. */
export type PianoRollToolbarModel = PianoRollPanelModel["toolbar"];
/** Inputs of `EditorArea` (ruler, canvases, scrollbars, previews). */
export type PianoRollEditorModel = PianoRollPanelModel["editor"];
/** Inputs of `PanelOverlays` (context menus and dialogs). */
export type PianoRollOverlaysModel = PianoRollPanelModel["overlays"];
