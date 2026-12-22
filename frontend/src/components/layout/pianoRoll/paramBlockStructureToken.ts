/**
 * Structural fingerprint of an edit set: answers "did a third party change the blocks' shape".
 * Excludes `value`, `revision`, `createdSeq` and array order.
 * Design notes: docs/frontend/components/layout/pianoRoll/paramBlockStructureToken.md
 */
import type { BlockGeometry, ParamBlockEditSet, UserParamBlock } from "./paramBlockTypes";

/** 秒域数值的稳定写法：抹掉浮点噪声，避免同一几何算出两个指纹。 */
function sec(value: number): string {
    if (!Number.isFinite(value)) return "nan";
    return String(Math.round(value * 1e9) / 1e9);
}

function geometryToken(geometry: BlockGeometry): string {
    if (geometry.kind === "root") {
        return `root:${sec(geometry.span.startSec)}-${sec(geometry.span.endSec)}`;
    }
    if (geometry.kind === "group") {
        const children = geometry.children.map(blockToken).sort();
        return `group:[${children.join(";")}]`;
    }
    const members = geometry.members
        .map(
            (member) =>
                `${member.clipId}/${member.takeId}/${member.cycle}/` +
                `${sec(member.sourceStartSec)}-${sec(member.sourceEndSec)}/` +
                `${member.label}${member.syllableId === undefined ? "" : `#${member.syllableId}`}`,
        )
        .sort();
    return `take:[${members.join(";")}]`;
}

function baseCoverToken(block: UserParamBlock): string {
    const cover = block.baseCover;
    if (cover === undefined) return "";
    const spans = cover.spans
        .map(
            (span) =>
                `${span.clipId}/${span.takeId}/${span.cycle}/` +
                `${sec(span.sourceStartSec)}-${sec(span.sourceEndSec)}`,
        )
        .sort();
    return `|cover:${cover.full ? "full" : "part"}[${spans.join(";")}]`;
}

function blockToken(block: UserParamBlock): string {
    return (
        `${block.id}|${block.deleted === true ? "del" : "live"}|#${geometryToken(block.geometry)}` +
        `|t:${block.transitionOutSec === undefined ? "" : sec(block.transitionOutSec)}` +
        baseCoverToken(block)
    );
}

/** FNV-1a（32 位）—— 只需要稳定与短，不需要抗碰撞。 */
function fnv1a(text: string): string {
    let hash = 0x811c9dc5;
    for (let index = 0; index < text.length; index += 1) {
        hash ^= text.charCodeAt(index);
        hash = Math.imul(hash, 0x01000193) >>> 0;
    }
    return hash.toString(16).padStart(8, "0");
}

/**
 * 编辑集的结构指纹。
 *
 * 【空集返回 `structure-empty` 而不是空串】空串与「没有令牌」不可区分，
 * 而 epoch 的判定必须能区分「还没算出来」与「确实没有块」。
 */
export function paramBlockStructureToken(edits: ParamBlockEditSet): string {
    if (edits.blocks.length === 0) return "structure-empty";
    const tokens = edits.blocks.map(blockToken).sort();
    return `structure-${fnv1a(tokens.join("\n"))}`;
}
