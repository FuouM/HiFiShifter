/**
 * Pure derivation model of the parameter editor's "syllable blocks".
 * Works in project seconds; blocks are built only within the current root-track group.
 * Design notes: docs/frontend/components/layout/pianoRoll/paramBlocks.md
 */

import { newParamBlockId, type DeletedParamBlockSnapshot } from "./paramBlockEditing";
import { type ParamBlockSourceClip } from "./paramBlockProjection";
import { type ProjectedParamBlock, type ParamBlockEditSet } from "./paramBlockTypes";

export {
    materializeParamBlocks,
    logicalBlockKey,
    sortParamBlocksByTime,
    blocksFromViewForPanel,
} from "./paramBlocks/materialize";
export {
    paramBlockCursorForHover,
    paramBlockEdgeCandidates,
    hitTestParamBlockEdges,
    hitTestParamBlockTransitionHandles,
    PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_X_PX,
    PARAM_BLOCK_TRANSITION_HANDLE_OUTSET_Y_PX,
    PARAM_BLOCK_TRANSITION_HANDLE_LINE_LENGTH_PX,
    paramBlockTransitionHandleY,
    paramBlockTransitionHandles,
    hitTestParamBlocks,
    hitTestParamBlocksAtPoint,
    nearestParamBlockByTime,
} from "./paramBlocks/hitTesting";
export {
    resolveParamBlockResizeTarget,
    shouldUseParamBlockDragSnapshotForRender,
    resolveParamBlockCreateSpan,
    resolveParamBlockSplitTarget,
    resolveSplittableParamBlockAt,
    isStrictlyInsideParamBlock,
    resolveParamBlockSplitSec,
} from "./paramBlocks/gestureTargets";
export {
    EMPTY_PARAM_BLOCK_STATE,
    canGroupParamBlocks,
    groupParamBlocks,
    ungroupParamBlocks,
    splitParamBlock,
    createParamBlock,
    deleteParamBlocks,
    restoreDeletedParamBlocks,
    clearParamBlockValues,
    setParamBlockLogicalCenters,
    setParamBlockTransition,
} from "./paramBlocks/editState";
export {
    clampParamBlockDragValue,
    buildParamBlockTransitionSegments,
    buildParamBlockTransitionPreview,
    applyFullResSegmentsToParamView,
    paramViewContainsCommittedSegments,
    resolveParamBlockDragRelease,
    projectParamBlockDragDisplayValue,
    shiftParamBlockCurveValuesToTarget,
    buildParamBlockDragSegments,
    buildParamBlockPreviewSegments,
} from "./paramBlocks/dragSegments";
export {
    projectParamBlockCreatePreviewFromBase,
    resolveCreatedParamBlockValue,
    clipAtParamBlockCreateSpan,
} from "./paramBlocks/createPreview";
export {
    PARAM_BLOCK_ROW_HEIGHT_MULTIPLIER,
    paramBlockFrameSpan,
    averageParamValueInSpan,
    modeCenterOfValues,
    modeCenterOfValuesInSamples,
    blockRowHeightPx,
    projectParamBlockCenterY,
    formatParamBlockLabel,
} from "./paramBlocks/valueCenter";

export type { ParamBlockSourceClip } from "./paramBlockProjection";
export { newParamBlockId };

export interface ParamBlockMember {
    readonly clipId: string;
    readonly takeId?: string;
    readonly syllableId?: string;
    /** 该成员对应的源域区间；块的唯一身份锚点。 */
    readonly sourceStartSec?: number;
    readonly sourceEndSec?: number;
    /** Loop 周期；非 Loop 为 0。 */
    readonly cycle?: number;
    readonly startSec: number;
    readonly endSec: number;
}

export interface ParamBlock {
    /** 派生视图块；只读，不是持久化权威。 */
    readonly projected?: ProjectedParamBlock;
    /** 多 run 用户块所属的父块 id；base 块没有。 */
    readonly userBlockId?: string;
    readonly id: string;
    readonly rootTrackId: string;
    readonly kind: "auto" | "grouped" | "user" | "manual";
    readonly members: readonly ParamBlockMember[];
    readonly startSec: number;
    readonly endSec: number;
    /**
     * 块的代表参数值（**密度众数中心**，不是算术均值）。
     *
     * 用块内出现最密集的参数区间代表块的高度位置；颤音、短滑音与少量离群点
     * 不会被拉平。字段名保留 `averageValue` 以兼容既有宿主 / 测试载荷。
     */
    readonly averageValue: number | null;
    /** 音高块显式保存的 MIDI 中心；其他参数必须从各自曲线派生位置。 */
    readonly manualValue?: number | null;
    /** Read-only source note (single-member block); never persisted in edits. */
    readonly sourceNote?: number | null;
    /** Visible interval starts/ends inside its source span. */
    readonly cutStart?: boolean;
    readonly cutEnd?: boolean;
    /** `clipId|takeId|cycle` identity for transition/contiguous pairing. */
    readonly sourceKey?: string;
    /** Stable full-source note-event identity; view-only. */
    readonly sourceEventId?: string;
    /** Explicit display-only fallback value (never written to the curve). */
    readonly fallbackValue?: number | null;
    /** Whether the displayed center came from a fallback. */
    readonly centerPolicy?: "live" | "locked" | "fallback";
    /**
     * 块间圆滑宽度（秒）：向两侧各 blend 这么多秒，跨越相邻块边界做线性过渡。
     * 只对同一 Clip/Take 内**首尾相接**的块生效；缺省 0 = 硬切换。
     */
    readonly transitionSec?: number;
    /** 实时拖动 / 过渡预览时显式保持连续中心；缺省吸附到半音行心。 */
    readonly displayCenterSnapToSemitone?: boolean;
}

/** 块边界命中结果：像素热区优先，避免窄块只能点中 1px 边线。 */
export interface ParamBlockEdgeHit<T> {
    readonly block: T;
    readonly edge: "left" | "right";
}

/** 块上的指针反馈：决定光标与手柄可见度。 */
export type ParamBlockHoverKind = "body" | "left-edge" | "right-edge" | "transition";

export type ParamBlockDragCommitReleaseState =
    "waiting-for-curve" | "waiting-for-paint" | "released";

/**
 * 参数块编辑状态。
 *
 * 【唯一权威是 `editSet`】用户只声明"哪些源域区间属于同一个块"。
 *
 * 【这里**没有** `view`】块几何是 `(clips, editSet, framePeriodMs)` 的纯函数
 * （`composeParamBlockView`）。把它存进状态就有两个写入者 —— 本地合成与后端
 * 回读 —— 而回读在手势期间拿到的是旧几何：于是块在新旧位置之间逐帧来回跳
 * （闪烁），切分 / 伸缩读到过期边界（"切分点离边缘太近"）。派生值不该被存下来。
 *
 * 【这里**也没有** `clips`】同一份 clip 快照存两处，合成用的与调用方传入的迟早
 * 分叉；几何一律现算，编辑函数一律由调用方显式传 `clips`。
 */
export interface ParamBlockState {
    readonly editSet: ParamBlockEditSet;
    readonly rootTrackId?: string;
    /** 帧周期（工程常量）；由后端回包播种，缺省 5ms。 */
    readonly framePeriodMs: number;
    /** 上一批被删除的块源域快照，供用户一键恢复；仅会话内有效。 */
    readonly lastDeletedBlocks?: readonly DeletedParamBlockSnapshot[];
}

export type BlockGroupResult =
    | { readonly ok: true; readonly state: ParamBlockState }
    | { readonly ok: false; readonly reason: BlockGroupFailure };

export type BlockGroupFailure =
    | "empty"
    | "different_root"
    | "overlap"
    | "already_grouped"
    | "mixed_geometry"
    | "nothing_to_group";

export type ParamBlockEditFailureReason =
    | "not_found"
    | "too_short"
    | "too_close_to_edge"
    | "resize_blocked"
    | "no_members"
    | "multi_fragment_unsupported"
    /** 未分类异常。**不要**兜底成 `too_short`：那会把真错误伪装成"离边缘太近"。 */
    | "unknown";

export type ParamBlockEditResult =
    | { readonly ok: true; readonly state: ParamBlockState; readonly blockId: string }
    | { readonly ok: false; readonly reason: ParamBlockEditFailureReason };

export interface ParamBlockSplitInput {
    readonly state: ParamBlockState;
    readonly block: ParamBlock;
    readonly sec: number;
    /**
     * **与派生视图同源**的 clip 快照。
     *
     * 块是源域锚定的，切点要反投影回源域才能改写成员区间；用另一份 clips
     * （例如上一次提交留下的副本）会让边界判定与块几何分叉。
     */
    readonly clips: readonly ParamBlockSourceClip[];
}

export interface ParamBlockResizeNeighborPlan {
    readonly id: string;
    readonly startSec: number;
    readonly endSec: number;
    /** 被拖块已经完整越过该块，松手时应删除它。 */
    readonly remove: boolean;
}

export interface ParamBlockResizePlan {
    /** 被拖块的新区间。 */
    readonly block: { readonly startSec: number; readonly endSec: number };
    /** 被部分缩短或完整覆盖的右侧 / 左侧块，按拖动方向排列。 */
    readonly neighbors: readonly ParamBlockResizeNeighborPlan[];
    /** 当前块已缩到最小宽度以下，松手时应删除。 */
    readonly removeBlock: boolean;
}
export interface ParamBlockResizeInput {
    readonly state: ParamBlockState;
    readonly block: ParamBlock;
    readonly edge: "left" | "right";
    readonly targetSec: number;
    readonly clips: readonly ParamBlockSourceClip[];
    readonly targetSpan?: { readonly startSec: number; readonly endSec: number } | null;
    readonly neighborSpan?: { readonly startSec: number; readonly endSec: number } | null;
    readonly neighborSpans?: readonly {
        readonly id: string;
        readonly startSec: number;
        readonly endSec: number;
        readonly remove?: boolean;
    }[];
    readonly neighborBlocks?: readonly ParamBlock[];
    readonly neighborStartSec?: number | null;
    readonly neighborEndSec?: number | null;
    readonly neighbor?: ParamBlock | null;
    readonly minBlockSec?: number;
}

export interface ParamBlockCreateInput {
    readonly state: ParamBlockState;
    readonly clip?: ParamBlockSourceClip;
    readonly clips?: readonly ParamBlockSourceClip[];
    readonly startSec: number;
    readonly endSec: number;
    readonly value: number | null;
    readonly blockId?: string;
    readonly minBlockSec?: number;
}
