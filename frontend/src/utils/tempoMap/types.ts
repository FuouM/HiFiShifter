/**
 * Tempo Map data types: change points, time signatures, scale data and grid lines.
 * Part of the `utils/tempoMap.ts` barrel; import from there.
 */

// ────────────────────────────────────────────────────────────────────────────
// 类型
// ────────────────────────────────────────────────────────────────────────────

/** 变化点携带的音阶数据；null 表示跟随之前的音阶（透明，见模块注释）。 */
export interface TempoMapScaleData {
    /** 内置音阶键名（如 "C"、"Db"）。 */
    key?: string;
    /** 自定义音阶名称。 */
    name?: string;
    /** 自定义音阶音级集合（0-11）。 */
    notes?: number[];
}

/** 拍号（如 3/4 的分子 3、分母 4）。 */
export interface TempoTimeSignature {
    numerator: number;
    denominator: number;
}

export interface TempoPoint {
    id: string;
    /** 绝对秒位置（时间锚定）。 */
    positionSec: number;
    /** BPM。 */
    bpm: number;
    /** 拍号；null = 跟随之前的拍号（0 位置初始点必须显式）。 */
    timeSignature: TempoTimeSignature | null;
    /** 音阶覆盖；null = 跟随工程音阶。 */
    scale: TempoMapScaleData | null;
}

export interface TempoMap {
    /** 按 positionSec 升序排列；第一个点必须位于 0。 */
    points: TempoPoint[];
}

/** 拍.小节分解结果（bar/beat 均为 1 起始）。 */
export interface BarBeat {
    /** 小节号，1 起始。 */
    bar: number;
    /** 小节内拍号，1 起始。 */
    beat: number;
    /** 拍内余量（0..1，以拍为单位）。 */
    sub: number;
}

export interface TempoAtSec {
    bpm: number;
    numerator: number;
    denominator: number;
}

export interface TempoGridLine {
    sec: number;
    isBar: boolean;
    /**
     * 弱线的**全局单调**索引（沿时间递增，无 Tempo Map 时与均匀网格同义）。
     *
     * 【为什么必须由生成方给出】标尺标签的栅格必须按索引判定
     * （`index % stride === 0`），不能按"秒 ÷ 步长是否整除"判定：
     * - Swing 会把奇数索引的线整体平移最多半步，按秒判定时这些线的拍值不再是
     *   整数，于是永远拿不到标签 —— 标签间距被悄悄放大一倍（实测 swing 50%
     *   时出现 2.00× 的空洞）；
     * - Tempo Map 下段内秒位与拍不是线性关系，按秒整除判定同样不可靠。
     *
     * 【为什么是全局而不是段内】网格虽然逐段局部对齐（每个变化点处重新起拍），
     * 但索引若在每段重新从 0 编号，`index % stride === 0` 就会让**每个段起点**
     * （index 恒为 0）无条件获得标签、完全忽略 `minLabelSpacingPx`：变化点区与
     * 尾段的真实栅格首尾拼接，标尺在"某段之内"显得空白。索引全局单调后，段起点
     * 只在其恰好落在栅格上时才带标签；变化点标签改由 `buildTimelineTicks` §4 显式
     * 补充（见 `TempoGridLine` 的消费者）。
     *
     * 小节线（`isBar`）若恰好落在弱线栅格上，也带上等价的弱线索引；否则为
     * `undefined`（不参与标签栅格，只作为网格强线）。
     */
    index?: number;
}
