/**
 * Playhead element writer: writes the same viewport-left value to the playhead line and its triangle.
 * Dedup key is element identity + position; each element has its own slot.
 * Design notes: docs/frontend/components/layout/renderKernel/playheadElements.md
 */

/** 位置去重阈值（CSS px）：亚像素抖动不产生视觉变化，不必写。 */
const POSITION_EPSILON_PX = 0.01;

/** 播放头元素写入器。 */
export interface PlayheadElementWriter {
    /** 写 `style.left`（标尺竖线 / 倒三角）。 */
    writeLeft(slot: string, element: HTMLElement | null, leftPx: number): void;
    /** 写 `style.transform = translateX()`（轨道区 / 编辑器主体竖线）。 */
    writeTranslateX(slot: string, element: HTMLElement | null, leftPx: number): void;
    /** 清空全部槽位缓存（宿主重建后调用，使下一帧无条件写一次）。 */
    reset(): void;
}

/**
 * 创建写入器。
 *
 * @returns 写入器（无状态外泄：槽位缓存只在本闭包内）。
 */
export function createPlayheadElementWriter(): PlayheadElementWriter {
    const slots = new Map<string, { element: HTMLElement; leftPx: number }>();

    const write = (
        slot: string,
        element: HTMLElement | null,
        leftPx: number,
        apply: (target: HTMLElement, x: number) => void,
    ): void => {
        // 非有限值（数据未就绪 / 视口退化）绝不落地：写进去会得到 `NaNpx`，
        // 元素直接失去定位，比"保持上一次位置"更糟。
        if (!Number.isFinite(leftPx)) return;
        if (element === null) {
            // 元素暂不可用（未挂载 / 已被移出文档）：丢掉槽位，等它回来时无条件写一次。
            slots.delete(slot);
            return;
        }
        const previous = slots.get(slot);
        if (
            previous !== undefined &&
            previous.element === element &&
            Math.abs(previous.leftPx - leftPx) <= POSITION_EPSILON_PX
        ) {
            return;
        }
        slots.set(slot, { element, leftPx });
        apply(element, leftPx);
    };

    return {
        writeLeft(slot, element, leftPx) {
            write(slot, element, leftPx, (target, x) => {
                target.style.left = `${x}px`;
            });
        },
        writeTranslateX(slot, element, leftPx) {
            write(slot, element, leftPx, (target, x) => {
                target.style.transform = `translateX(${x}px)`;
            });
        },
        reset() {
            slots.clear();
        },
    };
}
