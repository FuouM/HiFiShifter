/**
 * Creating user blocks from a timeline range and setting block transitions.
 * Split out of `../paramBlockEditing.ts`; importers keep using that module.
 */

import {
    type ParamBlockSourceClip,
    projectionForClip,
    toFrame,
    sourceAtProjectedFrame,
    normalizeLoopTakeSpans,
    toSec,
} from "../paramBlockProjection";
import {
    type TakeSpan,
    type ParamBlockEditSet,
    type BlockGeometry,
    type ProjectedParamBlock,
} from "../paramBlockTypes";
import { MAX_LOOP_CYCLES, EPS, orderSpansByProjection, newParamBlockId, nextSeq } from "./spans";
import { placeUserBlock, ensureLogicalUserBlock } from "./placement";

function sourceSpansForTimelineRange(
    clip: ParamBlockSourceClip,
    startFrame: number,
    endFrame: number,
    framePeriodMs: number,
): TakeSpan[] {
    const projection = projectionForClip(clip);
    const rate = Math.max(1e-9, projection.rate);
    const maxCycles =
        projection.loopEnabled && projection.loopCycleSec !== null
            ? Math.min(
                  MAX_LOOP_CYCLES,
                  Math.ceil(clip.lengthSec / Math.max(1e-9, projection.loopCycleSec / rate)) + 2,
              )
            : 1;
    const out: TakeSpan[] = [];
    for (let cycle = 0; cycle < maxCycles; cycle += 1) {
        const cycleTimeline =
            projection.loopEnabled && projection.loopCycleSec !== null
                ? projection.loopCycleSec / rate
                : clip.lengthSec;
        const cycleStartFrame = toFrame(clip.startSec + cycle * cycleTimeline, framePeriodMs);
        const cycleEndFrame = toFrame(clip.startSec + (cycle + 1) * cycleTimeline, framePeriodMs);
        const a = Math.max(startFrame, cycleStartFrame, toFrame(clip.startSec, framePeriodMs));
        const b = Math.min(
            endFrame,
            cycleEndFrame,
            toFrame(clip.startSec + clip.lengthSec, framePeriodMs),
        );
        if (b <= a) continue;
        /*
         * 覆盖整个周期时，源域是 [anchor, media] + [0, anchor] 两段；只算
         * sourceAt(a/b) 会得到 [anchor, media]，漏掉回绕后的尾部。
         */
        if (
            projection.loopEnabled &&
            !projection.reversed &&
            a <= cycleStartFrame &&
            b >= cycleEndFrame
        ) {
            const anchor = projection.sourceWindowStartSec;
            const media = projection.mediaDurationSec ?? anchor + cycleTimeline * rate;
            if (media > anchor + EPS) {
                out.push({
                    clipId: clip.id,
                    takeId: projection.takeId,
                    cycle,
                    sourceStartSec: anchor,
                    sourceEndSec: media,
                    label: "manual",
                });
            }
            if (anchor > EPS) {
                out.push({
                    clipId: clip.id,
                    takeId: projection.takeId,
                    cycle,
                    sourceStartSec: 0,
                    sourceEndSec: anchor,
                    label: "manual",
                });
            }
            continue;
        }
        const sourceA = sourceAtProjectedFrame(projection, a, cycle, framePeriodMs);
        const sourceB = sourceAtProjectedFrame(projection, b, cycle, framePeriodMs);
        if (sourceA === null || sourceB === null) continue;
        /*
         * 正放时 sourceA > sourceB 表示区间跨过媒体末尾回绕；必须拆成
         * [sourceA, media] + [0, sourceB]，否则会被当成一条从 0 到 media 的巨段。
         */
        if (projection.loopEnabled && !projection.reversed && sourceA > sourceB + EPS) {
            const media =
                projection.mediaDurationSec ??
                projection.sourceWindowStartSec + cycleTimeline * rate;
            if (media > sourceA + EPS) {
                out.push({
                    clipId: clip.id,
                    takeId: projection.takeId,
                    cycle,
                    sourceStartSec: sourceA,
                    sourceEndSec: media,
                    label: "manual",
                });
            }
            if (sourceB > EPS) {
                out.push({
                    clipId: clip.id,
                    takeId: projection.takeId,
                    cycle,
                    sourceStartSec: 0,
                    sourceEndSec: sourceB,
                    label: "manual",
                });
            }
            continue;
        }
        let lo = Math.min(sourceA, sourceB);
        let hi = Math.max(sourceA, sourceB);
        /*
         * 周期末帧对应的源坐标是“未回绕”的 anchor±cycle；在媒体域归一化后可能
         * 落到另一侧。先钳到 [0, media]，再由 normalizeLoopTakeSpans 补回回绕段。
         */
        const media = projection.mediaDurationSec;
        if (media !== null) {
            if (lo < 0) lo = 0;
            if (hi > media) hi = media;
        }
        if (!(hi > lo + EPS)) continue;
        const span: TakeSpan = {
            clipId: clip.id,
            takeId: projection.takeId,
            cycle,
            sourceStartSec: lo,
            sourceEndSec: hi,
            label: "manual",
        };
        out.push(...normalizeLoopTakeSpans(projection, span));
    }
    return orderSpansByProjection(clipsOf(clip), out, framePeriodMs);
}

function clipsOf(clip: ParamBlockSourceClip): readonly ParamBlockSourceClip[] {
    return [clip];
}

/**
 * 新建块的两条显式失败原因（不再用裸 `Error` + 文案匹配）。
 *
 * 只在同文件内作为 `ParamBlockEditError` 的 `code` 使用，因此不导出。
 */
type ParamBlockCreateFailure = "too_short" | "no_source";

/**
 * 新建块失败。
 *
 * 【为什么要有类型】旧实现抛裸 `Error("created block too short")`，再由上层用
 * `message.includes(...)` 猜原因。文案一改，失败就被归到 `unknown` —— 用户看到
 * "参数块操作失败"却不知道是"太短"还是"没有源"。带 code 之后映射是编译期的事。
 */
export class ParamBlockEditError extends Error {
    readonly code: ParamBlockCreateFailure;
    constructor(code: ParamBlockCreateFailure) {
        super(`param block create failed: ${code}`);
        this.name = "ParamBlockEditError";
        this.code = code;
    }
}

export function createUserBlock(
    clips: readonly ParamBlockSourceClip[],
    edits: ParamBlockEditSet,
    startFrame: number,
    endFrame: number,
    value: number | null,
    framePeriodMs: number,
    blockId?: string,
): ParamBlockEditSet {
    if (endFrame <= startFrame) throw new ParamBlockEditError("too_short");
    const startSec = toSec(startFrame, framePeriodMs);
    const endSec = toSec(endFrame, framePeriodMs);
    const members: TakeSpan[] = [];
    for (const clip of clips) {
        if (clip.startSec + clip.lengthSec <= startSec || clip.startSec >= endSec) continue;
        members.push(...sourceSpansForTimelineRange(clip, startFrame, endFrame, framePeriodMs));
    }
    if (
        members.length === 0 &&
        clips.some((clip) => clip.startSec < endSec && clip.startSec + clip.lengthSec > startSec)
    ) {
        throw new ParamBlockEditError("no_source");
    }
    const geometry: BlockGeometry =
        members.length > 0
            ? { kind: "take", members }
            : { kind: "root", span: { startSec, endSec } };
    return placeUserBlock(
        edits,
        {
            id: blockId ?? newParamBlockId("create"),
            geometry,
            deleted: false,
            manual: true,
            value,
            createdSeq: nextSeq(edits),
        },
        { clips, framePeriodMs },
    );
}

export function setProjectedBlockTransition(
    clips: readonly ParamBlockSourceClip[],
    edits: ParamBlockEditSet,
    block: ProjectedParamBlock,
    widthSec: number,
    framePeriodMs: number,
): ParamBlockEditSet {
    const ensured = ensureLogicalUserBlock(clips, edits, block, framePeriodMs);
    return {
        ...ensured.edits,
        revision: edits.revision + 1,
        blocks: ensured.edits.blocks.map((item) =>
            item.id === ensured.user.id
                ? { ...item, transitionOutSec: Math.max(0, widthSec) }
                : item,
        ),
    };
}
