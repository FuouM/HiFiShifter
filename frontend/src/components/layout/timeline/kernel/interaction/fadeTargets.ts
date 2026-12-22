/**
 * Timeline render kernel · fade hit targets (envelope-line blocks / region-edge vertical lines, fade-in or fade-out side).
 * Rule: geometry comes from `buildFadeHitTargets`, pixel-identical to drawing; shared by general hit testing and overlap resolution.
 * Design notes: docs/frontend/components/layout/timeline/kernel/interaction/fadeTargets.md
 */

import { CLIP_BODY_PADDING_Y, CLIP_HEADER_HEIGHT } from "../../constants";
import { buildFadeHitTargets } from "../../fadeHitTargets";
import type { HostFadeMetadata } from "../../../../../types/api";

/** 淡变命中所需的 clip 字段（全部可选：未设过淡变的 clip 缺省即为 0）。 */
export interface FadeTargetClip {
    readonly fadeInSec?: number;
    /** 自动交叉淡化长度（秒）：> 0 时覆盖手动值（与绘制端一致）。 */
    readonly autoFadeInSec?: number;
    readonly fadeInShape?: number;
    readonly fadeInDir?: number;
    readonly fadeOutSec?: number;
    readonly autoFadeOutSec?: number;
    readonly fadeOutShape?: number;
    readonly fadeOutDir?: number;
    /**
     * 宿主淡化轴（插件模式）。
     *
     * 【为什么命中判定必须拿到它】画布用 `visualFadeGain` 画宿主的两轴曲线；命中块
     * 若仍按 HFS 的 `(shape, dir)` 铺，用户就得离开看得见的曲线去抓 —— 违反本模块
     * 文件头那条"看到的 = 可点的"。缺省（独立 App）时两者是同一套曲线。
     */
    readonly hostFades?: HostFadeMetadata;
}

/**
 * 淡变有效长度：自动交叉淡化（> 0 时）覆盖手动淡变。
 *
 * 与绘制端 / 旧实现 `OverlapEditLayer.effectiveFadeInSec` 同一规则——自动交叉淡化
 * 是重叠区的派生结果，用户看不到也改不了"手动值"，因此它必须赢。
 *
 * @param manual 手动淡变长度（秒）。
 * @param auto 自动交叉淡化长度（秒）。
 * @returns 生效的淡变长度（秒）；两者都无效时为 0。
 */
export function effectiveFadeSec(manual: number | undefined, auto: number | undefined): number {
    const autoSec = typeof auto === "number" && Number.isFinite(auto) && auto > 0 ? auto : 0;
    if (autoSec > 0) return autoSec;
    return typeof manual === "number" && Number.isFinite(manual) && manual > 0 ? manual : 0;
}

/** 命中参数。 */
export interface ClipFadeTargetArgs {
    readonly clip: FadeTargetClip;
    /** clip 左缘的内容坐标（CSS px）。 */
    readonly clipLeftPx: number;
    /** clip 的像素宽度。 */
    readonly clipWidthPx: number;
    /** 指针的内容坐标 x。 */
    readonly contentX: number;
    /** 指针在该行内的局部 y（0 = 行顶）。 */
    readonly localY: number;
    readonly pxPerSec: number;
    readonly rowHeight: number;
    /** 可选的 x 范围裁剪（重叠区解析传入重叠区边界；通用命中不传）。 */
    readonly clipXFrom?: number;
    readonly clipXTo?: number;
}

/**
 * 淡变命中结果。
 *
 * `kind` 必须保留「包络线本体 / 区域边缘竖线」的区分：**双击重置曲率只对本体生效**
 * （旧实现 `OverlapEditLayer` 的 `zone.line` 与 `FadeHitLayer` 的 `isLine` 都以此为
 * 门槛）。少了它，用户在边缘竖线上双击会意外重置曲率。
 */
export interface ClipFadeTargetHit {
    readonly side: "in" | "out";
    readonly kind: "line" | "edge";
}

/**
 * 判定点是否落在该 clip 的淡变命中区内。
 *
 * @param args 见 `ClipFadeTargetArgs`。
 * @returns 命中的一侧与命中类型；未命中为 null。
 */
export function hitClipFadeTarget(args: ClipFadeTargetArgs): ClipFadeTargetHit | null {
    const pxPerSec = Number.isFinite(args.pxPerSec) ? Math.max(1e-9, args.pxPerSec) : 1e-9;
    const rowHeight = Number.isFinite(args.rowHeight) ? Math.max(1, args.rowHeight) : 1;
    const bodyTop = CLIP_HEADER_HEIGHT;
    const bodyHeight = Math.max(1, rowHeight - CLIP_BODY_PADDING_Y - CLIP_HEADER_HEIGHT);
    const clipWidthPx = Math.max(1, args.clipWidthPx);

    const fadeInSec = effectiveFadeSec(args.clip.fadeInSec, args.clip.autoFadeInSec);
    const fadeOutSec = effectiveFadeSec(args.clip.fadeOutSec, args.clip.autoFadeOutSec);
    if (fadeInSec <= 0 && fadeOutSec <= 0) return null;

    // 两侧一起算：同一段空间可能同时属于两条包络线（交叉淡化），交给
    // buildFadeHitTargets 的返回顺序决定（淡入在前、淡出在后，后者覆盖）。
    const targets = buildFadeHitTargets({
        clipLeftPx: args.clipLeftPx,
        clipWidthPx,
        bodyTop,
        bodyHeight,
        fadeInPx: fadeInSec * pxPerSec,
        fadeOutPx: fadeOutSec * pxPerSec,
        fadeInShape: args.clip.fadeInShape ?? 0,
        fadeInDir: args.clip.fadeInDir ?? 0,
        fadeOutShape: args.clip.fadeOutShape ?? 0,
        fadeOutDir: args.clip.fadeOutDir ?? 0,
        hostFades: args.clip.hostFades,
        clipXFrom: args.clipXFrom,
        clipXTo: args.clipXTo,
    });

    let hit: ClipFadeTargetHit | null = null;
    for (const target of targets) {
        if (
            args.contentX >= target.left &&
            args.contentX <= target.left + target.width &&
            args.localY >= target.top &&
            args.localY <= target.top + target.height
        ) {
            hit = {
                side: target.type === "fade_in" ? "in" : "out",
                kind: target.kind,
            };
        }
    }
    return hit;
}
