/**
 * Timeline render kernel: type of the flat-rectangle instance (position / size + RGBA in content coordinates).
 * Single type shared by the CPU builders and the GL upload; clip bodies use a wider layout.
 * Design notes: docs/frontend/components/layout/renderKernel/instanceTypes.md
 */

/** RGBA 颜色（各分量 0..1）。 */
export type Rgba = readonly [number, number, number, number];

/** 平面矩形实例（内容坐标，CSS px）。 */
export interface FlatInstance {
    /** 左缘 x（内容坐标）。 */
    readonly x: number;
    /** 上缘 y（内容坐标）。 */
    readonly y: number;
    /** 宽度（CSS px，可为分数：线宽按物理像素折算）。 */
    readonly w: number;
    /** 高度（CSS px）。 */
    readonly h: number;
    /** 填充色。 */
    readonly rgba: Rgba;
}
