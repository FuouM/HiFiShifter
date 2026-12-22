/**
 * The "plan" for parameter-block writes: read baseline → compute patch → write, all inside one queue slot.
 * `prepare()` may be re-invoked on conflict, so it must have no cross-call side effects.
 * Design notes: docs/frontend/components/layout/pianoRoll/paramBlockWritePlan.md
 */
import type { ParamBlockState } from "./paramBlocks";
import type { ParamBlockCommitKind } from "./paramBlockCommitCoordinator";
import type { ParamCurveCommitAuthority } from "./paramBlockCommitPolicy";

/** 一次写入携带的曲线补丁（帧域绝对值）。 */
export interface ParamBlockCurvePatch {
    readonly param: string;
    readonly startFrame: number;
    readonly values: readonly number[];
}

/** 一次写入的「准备阶段」结果。 */
export interface ParamBlockWritePreparation {
    /** 要落盘的编辑集（整集覆盖）。 */
    readonly state: ParamBlockState;
    /** 是否打撤销点；缺省 true。 */
    readonly checkpoint?: boolean;
    /** 曲线补丁；空 = 纯布局提交。 */
    readonly patches?: readonly ParamBlockCurvePatch[];
    /** 有补丁时**必须**提供，否则后端必然拒绝。 */
    readonly authority?: ParamCurveCommitAuthority | null;
    /**
     * 「只写曲线」的降级路径（`set_param_frames`，无 CAS）。
     *
     * 【什么时候用】新建块时**块图层尚未就绪**（没有 `paramBlockView`）但曲线
     * 已经加载：这时没有可写的编辑集，曲线却必须落盘。它仍然要进队列 ——
     * 它同样会推进 `param_curve_revision`，绕过队列就会暗算别人的 CAS 基准。
     */
    readonly curveOnly?: {
        readonly param: string;
        readonly segments: readonly {
            readonly startFrame: number;
            readonly values: readonly number[];
        }[];
    };
}

/**
 * 一次写入成功后的回包摘要。
 *
 * 【只有 curveRevision】调用方需要的唯一事实是「这次写入之后后端的曲线代次」——
 * 预览释放判据拿它和已落地的权威代次比（见 `paramBlockPreviewRelease`）。
 */
export interface ParamBlockWriteResult {
    readonly curveRevision: number;
}

/** 一次块写入的完整意图。 */
export interface ParamBlockWritePlan {
    readonly kind: ParamBlockCommitKind;
    /** 队列键。缺省 = 当前根。 */
    readonly rootTrackId?: string | null;
    /** 在队列槽内执行；冲突重基时会**再调一次**。 */
    readonly prepare: () => Promise<ParamBlockWritePreparation>;
}
