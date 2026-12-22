// Session 状态类型。拆自 sessionSlice，供 reducer / helper / thunk 共享。
import type {
    ClipInfo,
    ClipTemplate,
    DrawToolMode,
    DragDirection,
    DrawDragDirection,
    EditParam,
    GridSize,
    SelectToolMode,
    ToolMode,
    TrackInfo,
} from "../sessionTypes";

export type { FadeCurveType } from "../sessionTypes";
export type {
    ClipInfo,
    ClipTemplate,
    DrawToolMode,
    DragDirection,
    DrawDragDirection,
    EditParam,
    GridSize,
    ToolMode,
    SelectToolMode,
    TrackInfo,
};

export type ClipColor = ClipInfo["color"];
export type StretchAlgorithmOption = "linear" | "signalsmith" | "soundtouch";
/**
 * 参数编辑器选区快照（**帧**单位：`[startFrame, frameCount]`）。
 *
 * 与选区的内部单位、后端 `get/set_param_frames` 的契约同形（见 `paramSelection.ts`）。
 * 帧栅格是工程级常量，因此这份快照与 BPM 无关。
 */
export type ParamSelectionSnapshot = Array<{ startFrame: number; frameCount: number }>;

/**
 * 一条「宿主已建好 item、ARA 还没认领」的导入。
 *
 * 【它回答什么】`item` 是回执与 `import_ready` 之间的唯一关联键（GUID 由宿主给出，
 * 与位置、名字都无关）；`normalizeAfterImport` 是用户勾了但**必须延后**执行的那一步。
 */
export interface PendingImportRecord {
    /** 宿主 item GUID。 */
    item: string;
    /** 回执里已经能解析出的 clip id（解析不出来时由 `import_ready` 补上）。 */
    clipId?: string;
    /** 导入时勾选的「导入后规格化」：要等到有源音频才做。 */
    normalizeAfterImport?: boolean;
    /** 导入的源路径（诊断与规格化都要用）。 */
    sourcePath?: string;
}
