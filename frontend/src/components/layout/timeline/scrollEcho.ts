/**
 * Mirror-echo decision for native scroll containers (shared by the timeline track header and the parameter editor scroller).
 * Rule: compare the reported offset with the last mirror-written value, not with the kernel's current value; decide the source, not the distance to the truth.
 * Design notes: docs/frontend/components/layout/timeline/scrollEcho.md
 */

/** 镜像回声判定入参。 */
export interface MirrorEchoArgs {
    /**
     * **上一次镜像写入容器**的值（同一轴）。
     *
     * 特殊说明：从未写过时为 `NaN`（内核尚在起步），此时一律判"不是回声"——
     * 宁可多采纳一次真实输入，也不要在首帧前把用户操作吞掉。
     */
    readonly mirroredPx: number;
    /** 事件报来的容器当前偏移。 */
    readonly nativePx: number;
    /** 视为"同一个值"的容差（CSS px）。 */
    readonly tolerancePx?: number;
}

/**
 * 容差默认值（CSS px）。
 *
 * 取 0.5：与镜像写入方的去重容差同量级。
 *
 * 【为什么必须是 0.5 而不是更小——量化误差是常规情形，不是罕见情形】
 * 浏览器把原生偏移按设备像素量化，**写→读**的误差有界但普遍存在，且量级随 dpr
 * 变化（均为实测）：
 * - dpr 1 → 最大 0.5（如写 20.5 读回 21；写 10.37 读回 10.5）
 * - dpr 2 → 最大 0.25（如写 540.694 读回 540.5；写 124.4 读回 124.5）
 * - dpr 3 → 约 0.167
 *
 * 因此"回声事件值 == 上次写入值"只在部分 dpr 下逐值成立，容差承担的是**吸收常规
 * 量化误差**的职责。推论：容差不能再小（dpr 1 时误差正好触到 0.5），也不宜放大
 * （真实输入会被误判为回声而吞掉）。
 *
 * 特殊说明 1：0.5 是 dpr 1 的**恰好上界**，`<=` 的闭区间语义在这里是承重的——
 * 改成 `<` 会让 dpr 1 边界情形漏判。`scrollEcho.test.ts` 用实测的三个 dpr 值钉住了
 * 两侧边界。
 *
 * 特殊说明 2（已知边界，未验证可达性）：dpr < 1（系统缩放低于 100%）时量化误差会
 * **超过** 0.5 —— 约 0.625 @0.8、0.746 @0.67、1.0 @0.5。此时落在该误差带内的真实
 * 输入会被误判为回声而吞掉（后果有界：内核仍是权威值，最多漏掉一次 ≤1px 的修正）。
 * 未按 dpr 动态调整容差，原因有二：一是尚未确认 Tauri 外壳下 dpr < 1 是否可达
 * （需要操作系统缩放低于 100%，未发现应用内浏览器缩放入口）；二是动态容差会把
 * "写入去重"（写入方）与"回声判定"（此处）两处口径绑在一起，改动面大于收益。
 * 若将来确认低缩放可达，应改为按设备像素量子（1/dpr）推导，而不是继续硬编码。
 */
const DEFAULT_TOLERANCE_PX = 0.5;

/**
 * 判定容器报来的原生偏移是否为镜像回声。
 *
 * 流程：从未回写过（NaN）→ 非回声；否则与上次镜像写入值比较，在容差内判为回声。
 *
 * 特殊说明 1：**取反写法是刻意的**。`Math.abs(x - NaN) <= eps` 恒为 false，
 * 正着写会把"从未回写"误判成回声，从而吞掉首帧前的真实滚动。
 *
 * 特殊说明 2：本函数只回答"是否回声"，**不做钳制**。钳制由 `ScrollKernel` 统一
 * 负责（单一职责），这里再夹一次会出现两份上限来源。
 *
 * @param args 见 `MirrorEchoArgs`。
 * @returns 是镜像回声时为 true（调用方**不得**据此采纳为用户输入）。
 */
export function isMirrorEcho(args: MirrorEchoArgs): boolean {
    const tolerance = Number.isFinite(args.tolerancePx)
        ? Math.max(0, args.tolerancePx as number)
        : DEFAULT_TOLERANCE_PX;
    const mirrored = args.mirroredPx;
    const native = args.nativePx;
    if (!Number.isFinite(mirrored) || !Number.isFinite(native)) return false;
    return Math.abs(native - mirrored) <= tolerance;
}
