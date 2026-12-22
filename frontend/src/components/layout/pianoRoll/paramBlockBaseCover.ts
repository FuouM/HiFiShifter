/**
 * Param block base cover: clipping a baseCover to the source-domain members a run / fragment actually owns.
 * Any clipping downgrades `full` to false.
 * Design notes: docs/frontend/components/layout/pianoRoll/paramBlockBaseCover.md
 */
import type { BaseCover, TakeSpan } from "./paramBlockTypes";

const EPS = 1e-7;

type CoverMember = Pick<
    TakeSpan,
    "clipId" | "takeId" | "cycle" | "sourceStartSec" | "sourceEndSec"
>;

function sameSource(member: CoverMember, span: TakeSpan): boolean {
    return (
        member.clipId === span.clipId &&
        member.takeId === span.takeId &&
        member.cycle === span.cycle
    );
}

/** 成员区间是否完整覆盖某个 cover span（允许多个相邻成员拼接）。 */
function membersCoverSpan(members: readonly CoverMember[], span: TakeSpan): boolean {
    const intervals = members
        .filter((member) => sameSource(member, span))
        .map(
            (member) =>
                [
                    Math.max(span.sourceStartSec, member.sourceStartSec),
                    Math.min(span.sourceEndSec, member.sourceEndSec),
                ] as [number, number],
        )
        .filter(([start, end]) => end > start + EPS)
        .sort((a, b) => a[0] - b[0]);
    if (intervals.length === 0) return false;
    let cursor = span.sourceStartSec;
    for (const [start, end] of intervals) {
        if (start > cursor + EPS) return false;
        cursor = Math.max(cursor, end);
        if (cursor >= span.sourceEndSec - EPS) return true;
    }
    return cursor >= span.sourceEndSec - EPS;
}

/**
 * 把 cover 裁剪到成员集合。
 *
 * @returns 无任何交集时返回 undefined；否则返回新的 span 数组（不修改输入）。
 */
export function narrowBaseCoverToMembers(
    cover: BaseCover | undefined,
    members: readonly CoverMember[],
): BaseCover | undefined {
    if (cover === undefined || cover.spans.length === 0) return undefined;
    if (members.length === 0) return undefined;
    const spans: TakeSpan[] = [];
    for (const span of cover.spans) {
        for (const member of members) {
            if (!sameSource(member, span)) continue;
            const start = Math.max(span.sourceStartSec, member.sourceStartSec);
            const end = Math.min(span.sourceEndSec, member.sourceEndSec);
            if (end <= start + EPS) continue;
            spans.push({ ...span, sourceStartSec: start, sourceEndSec: end });
        }
    }
    if (spans.length === 0) return undefined;
    const full =
        cover.full === true && cover.spans.every((span) => membersCoverSpan(members, span));
    return { spans, full };
}
