/**
 * Timeline kernel · decision for rebuilding the scene (GPU geometry).
 * Rule: the row height in the criterion must come from the same source as the one the geometry was built with (never the React mirror).
 * Design notes: docs/frontend/components/layout/timeline/kernel/input/sceneRebuildPolicy.md
 */

/** 场景重建判定入参（全部为标量，调用处现读）。 */
export interface SceneRebuildInputs {
    /** 显式标脏（内容 / 主题 / 数据镜像变化时由外部置位）。 */
    readonly sceneDirty: boolean;
    /** 构建当前几何时所用的水平缩放。 */
    readonly builtPxPerSec: number;
    /** 当前视口的水平缩放。 */
    readonly viewPxPerSec: number;
    /** 构建当前几何时所用的主题。 */
    readonly builtDarkMode: boolean;
    /** 当前主题。 */
    readonly darkMode: boolean;
    /**
     * 内容引用是否变化（clip / 轨道 / 工程长度 / 网格参数 / 选中态等）。
     *
     * 由宿主用**引用比较**算好传入（Redux/Immer 未变更时引用稳定），
     * 本函数不关心它由哪些字段组成。
     */
    readonly contentChanged: boolean;
    /** 构建当前几何时的水平位置。 */
    readonly builtScrollLeftPx: number;
    /** 当前水平位置。 */
    readonly viewScrollLeft: number;
    /** 构建当前几何时的竖直位置。 */
    readonly builtScrollTopPx: number;
    /** 当前竖直位置。 */
    readonly viewScrollTop: number;
    /**
     * **构建几何所用**的行高（内核真值 `view.rowHeight`）。
     *
     * 特殊说明：**不得**传 React 镜像行高。镜像会滞后一帧，用它当判据会让"内核已换行高、
     * 几何还是旧行高"的那一帧逃过重建（见文件头）。
     */
    readonly viewRowHeight: number;
    /** 构建当前几何时所用的行高（同源口径，取内核值）。 */
    readonly builtRowHeight: number;
    /** 水平方向"免重建"余量（CSS px）。 */
    readonly horizontalMarginPx: number;
    /** 竖直方向"免重建"余量（行数）。 */
    readonly verticalOverscanRows: number;
}

/**
 * 判定本帧是否需要重建场景几何。
 *
 * 流程（任一成立即重建）：
 * 1. 显式标脏；
 * 2. 水平缩放变化（网格 / clip 的横向投影变了）；
 * 3. 主题变化（配色进了实例缓冲）；
 * 4. 内容引用变化（含**行高**：行高变了所有行的内容坐标都变，必须重建）；
 * 5. 水平位置超出余量；
 * 6. 竖直位置超出余量（轨道窗口按 `scrollTop` 构建，不重建会缺行）。
 *
 * 特殊说明：竖直余量按 `viewRowHeight` 换算（与几何的竖直步长同源）。
 * 水平余量是绝对像素（内容宽度与行高无关），竖直余量是行数。
 *
 * @param input 见 {@link SceneRebuildInputs}。
 * @returns 需要重建时为 true。
 */
export function shouldRebuildScene(input: SceneRebuildInputs): boolean {
    return (
        input.sceneDirty ||
        input.builtPxPerSec !== input.viewPxPerSec ||
        input.builtDarkMode !== input.darkMode ||
        input.contentChanged ||
        // 行高：判据与几何同源（都用内核值）。镜像值不参与，见文件头。
        input.builtRowHeight !== input.viewRowHeight ||
        Math.abs(input.viewScrollLeft - input.builtScrollLeftPx) > input.horizontalMarginPx ||
        Math.abs(input.viewScrollTop - input.builtScrollTopPx) >
            input.viewRowHeight * input.verticalOverscanRows
    );
}
