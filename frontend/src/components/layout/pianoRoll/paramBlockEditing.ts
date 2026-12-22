/**
 * 参数块编辑原语（Rust `param_blocks::editing` 的预览端口）。
 *
 * 【职责】所有编辑只改写 `ParamBlockEditSet`，不写绝对帧。
 * 【约束】新块必须经过 `placeUserBlock`，由它裁剪被覆盖的旧用户块。
 */

import { takeSpanKey } from "./paramBlockTypes";

export { newParamBlockId, nextSeq } from "./paramBlockEditing/spans";
export { ParamBlockPlanError } from "./paramBlockEditing/planTypes";
export type {
    ParamBlockPlanErrorCode,
    FrameSpan,
    SplitProjectedBlockPlan,
    ResizeProjectedBlockPlan,
} from "./paramBlockEditing/planTypes";
export {
    placeUserBlock,
    ensureEditableUserBlock,
    groupProjectedBlocks,
    ungroupUserBlock,
} from "./paramBlockEditing/placement";
export {
    splitBaseCoverAtFrame,
    planSplitProjectedBlock,
    splitProjectedBlock,
} from "./paramBlockEditing/split";
export { planResizeProjectedBlock } from "./paramBlockEditing/resize";
export { deleteProjectedBlocks, restoreDeletedBlocks } from "./paramBlockEditing/deletion";
export type { DeletedParamBlockSnapshot } from "./paramBlockEditing/deletion";
export {
    ParamBlockEditError,
    createUserBlock,
    setProjectedBlockTransition,
} from "./paramBlockEditing/creation";

export { takeSpanKey };
