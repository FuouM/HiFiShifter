/**
 * Timeline kernel host · the single modifier snapshot every kernel drag reports
 * (`dragModifiersOf`), routed through `modifierView` so on-screen modifier chips count.
 */
import { modifierView } from "../../../../../../features/keybindings/modifierState";
import type { KernelDragModifiers } from "../hostTypes";

/**
 * 取修饰键快照（指针 / 键盘事件都带这四个字段）。
 *
 * @param event 事件。
 * @returns 快照，形状与 `isModifierActive` 的 `event` 参数一致。
 */
export function dragModifiersOf(event: {
    ctrlKey: boolean;
    shiftKey: boolean;
    altKey: boolean;
    metaKey: boolean;
}): KernelDragModifiers {
    // 走 `modifierView`：移动端的虚拟修饰键（屏幕上的芯片）必须与桌面上
    // 按住的 Ctrl 产生**同一份**快照。这里是内核所有拖拽（移动 / 修剪 /
    // 淡变 / 增益 / 交叉淡化抓手）的**唯一**修饰键入口 —— 换掉这一处，
    // 复制拖动、slip 编辑、边缘拉伸在触摸形态下才第一次可达。
    const view = modifierView(event);
    return {
        ctrlKey: view.ctrlKey,
        shiftKey: view.shiftKey,
        altKey: view.altKey,
        metaKey: view.metaKey === true,
    };
}
