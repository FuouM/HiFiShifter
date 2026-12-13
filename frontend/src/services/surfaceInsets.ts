/**
 * Safe-area insets: writes the REAL system-bar heights (from native `WindowInsets`) into `--qt-inset-*`; CSS `env()` only covers the notch.
 * Design notes: docs/frontend/services/surfaceInsets.md
 */
import { invoke } from "./invoke";

/** 四边内边距，单位是 CSS px。 */
export interface SurfaceInsets {
    top: number;
    right: number;
    bottom: number;
    left: number;
}

const ZERO: SurfaceInsets = { top: 0, right: 0, bottom: 0, left: 0 };

/** CSS 自定义属性名。与 `index.css` 的 `--qt-inset-*` 逐字一致。 */
const PROPERTIES: Array<[keyof SurfaceInsets, string]> = [
    ["top", "--qt-inset-top"],
    ["right", "--qt-inset-right"],
    ["bottom", "--qt-inset-bottom"],
    ["left", "--qt-inset-left"],
];

function sanitize(value: unknown): SurfaceInsets {
    if (!value || typeof value !== "object") return ZERO;
    const raw = value as Partial<SurfaceInsets>;
    const pick = (candidate: unknown): number => {
        const number = typeof candidate === "number" ? candidate : Number(candidate);
        // 负值没有意义（内边距不能为负），非有限值同样丢弃 —— 一个 NaN 写进
        // CSS 会让整条 `padding` 声明失效，表现为"安全区完全没生效"。
        return Number.isFinite(number) && number > 0 ? number : 0;
    };
    return {
        top: pick(raw.top),
        right: pick(raw.right),
        bottom: pick(raw.bottom),
        left: pick(raw.left),
    };
}

/**
 * 把内边距写进 `<html>` 的样式。
 *
 * 【为什么写在 `documentElement` 上】`--qt-safe-*` 的消费点遍布全应用（外壳、
 * 抽屉、对话框、菜单、Toast），而它们分属不同的 React 子树与 portal 容器。
 * 只有 `html` 是它们共同的祖先。
 */
export function applySurfaceInsets(insets: unknown): void {
    const value = sanitize(insets);
    const style = document.documentElement.style;
    for (const [key, property] of PROPERTIES) {
        style.setProperty(property, `${value[key]}px`);
    }
}

/**
 * 应用一次并保持更新；返回卸载函数。
 *
 * 【为什么还要订阅 resize】原生侧的内边距会随**旋转**、**折叠屏展开**、**分屏
 * 尺寸变化**而改变，而这些都不会重新加载页面。桌面形态下这个订阅是空操作
 * （内边距恒为 0，命令也不存在），因此不需要额外的形态判断。
 *
 * 【为什么是防抖 120ms 而不是每次事件都问】旋转时 `resize` 会连续触发十几帧，
 * 每次一次 IPC 纯属浪费；而 120ms 远小于用户能察觉的延迟。
 */
export function installSurfaceInsets(initial?: unknown): () => void {
    applySurfaceInsets(initial);
    if (typeof window === "undefined") return () => undefined;

    let timer: number | null = null;
    let disposed = false;

    const refresh = () => {
        if (disposed) return;
        void invoke("get_surface_insets")
            .then((value) => {
                if (!disposed) applySurfaceInsets(value);
            })
            .catch(() => {
                // 命令不存在（旧后端 / 浏览器预览）或移动端没有原生桥：保留上一次
                // 的值。宁可沿用旧内边距，也不要把它清成 0 —— 那会让界面在旋转后
                // 突然压到状态栏底下。
            });
    };

    const schedule = () => {
        if (timer !== null) window.clearTimeout(timer);
        timer = window.setTimeout(() => {
            timer = null;
            refresh();
        }, 120);
    };

    window.addEventListener("resize", schedule);
    window.addEventListener("orientationchange", schedule);

    return () => {
        disposed = true;
        if (timer !== null) window.clearTimeout(timer);
        window.removeEventListener("resize", schedule);
        window.removeEventListener("orientationchange", schedule);
    };
}
