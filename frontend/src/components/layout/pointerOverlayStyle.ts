/**
 * Positioning style for pointer-following overlays: compositor-layer transform, no JS rounding.
 * Design notes: docs/frontend/components/layout/pointerOverlayStyle.md
 */
export function pointerOverlayStyle(
    anchor: { clientX: number; clientY: number },
    rect: { left: number; top: number },
): {
    left: number;
    top: number;
    transform: string;
    willChange: "transform";
} {
    const x = Number.isFinite(anchor.clientX - rect.left) ? anchor.clientX - rect.left : 0;
    const y = Number.isFinite(anchor.clientY - rect.top) ? anchor.clientY - rect.top : 0;
    return {
        // 布局位置归零，位移全部由 transform 承担 —— 这样它才是合成层的属性，
        // 而不是每帧触发重排 / 重绘的 `left` / `top`。
        left: 0,
        top: 0,
        // `translateY(-100%)` 把浮层的**底边**对齐到指针（百分比相对自身高度）。
        transform: `translate3d(${x}px, ${y}px, 0) translateY(-100%)`,
        willChange: "transform",
    };
}
