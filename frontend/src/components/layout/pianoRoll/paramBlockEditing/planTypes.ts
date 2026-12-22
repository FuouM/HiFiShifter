/**
 * Split / resize plan result types and the typed plan error.
 * Split out of `../paramBlockEditing.ts`; importers keep using that module.
 */

import { composeParamBlockView } from "../paramBlockComposition";
import { type ParamBlockEditSet } from "../paramBlockTypes";

export type ParamBlockPlanErrorCode =
    | "block_not_found"
    | "block_deleted"
    | "split_outside_block"
    | "split_too_close_to_edge"
    | "split_at_block_edge"
    | "resize_outside_clip"
    | "resize_too_short"
    | "resize_blocked_by_other_source"
    | "loop_span_crosses_cycle"
    | "internal";

export class ParamBlockPlanError extends Error {
    readonly code: ParamBlockPlanErrorCode;
    readonly detail?: string;

    constructor(code: ParamBlockPlanErrorCode, detail?: string) {
        super(detail === undefined ? code : `${code}: ${detail}`);
        this.name = "ParamBlockPlanError";
        this.code = code;
        this.detail = detail;
    }
}

export interface FrameSpan {
    readonly startFrame: number;
    readonly endFrameExclusive: number;
}

export interface SplitProjectedBlockPlan {
    readonly edits: ParamBlockEditSet;
    readonly viewAfter: ReturnType<typeof composeParamBlockView>;
    readonly leftBlockId: string;
    readonly rightBlockId: string;
    readonly leftSpan: FrameSpan;
    readonly rightSpan: FrameSpan;
}

export interface ResizeProjectedBlockPlan {
    readonly edits: ParamBlockEditSet;
    readonly viewAfter: ReturnType<typeof composeParamBlockView>;
    /** 目标块的新区间；null = 目标块已被删除。 */
    readonly targetSpan: FrameSpan | null;
    readonly removedIds: readonly string[];
    readonly warnings: readonly string[];
    /** 目标边缘是否因 Clip / 周期 / 不同源邻居而被钳制。 */
    readonly clamped: boolean;
}
