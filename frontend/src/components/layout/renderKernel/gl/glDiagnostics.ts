/**
 * Render kernel: WebGL availability diagnostics, collected in an environment that has already failed.
 * Never throws; does not report GPU model because that probe also returns null there.
 * Design notes: docs/frontend/components/layout/renderKernel/gl/glDiagnostics.md
 */

/** 诊断结果。 */
export interface GlDiagnostics {
    /** 能否创建 WebGL2 上下文。 */
    readonly webgl2: boolean;
    /** 能否创建 WebGL1 上下文（用于判断"是否完全无 GL"）。 */
    readonly webgl1: boolean;
    /** 浏览器标识（Tauri 下为 WebView 的 UA）。 */
    readonly userAgent: string;
    /** 设备像素比（影响渲染成本，排障常需）。 */
    readonly devicePixelRatio: number;
}

/**
 * 探测某个 WebGL 上下文类型是否可用。
 *
 * 流程：取 `document` → `createElement("canvas")` → `getContext(type)` → 非 null 即可用。
 *
 * 特殊说明：`createElement` / `getContext` 都可能不存在或抛错（非浏览器环境、老驱动
 * 的异常路径），一律按不可用处理，不向上抛。
 *
 * @param type 上下文类型（`"webgl2"` / `"webgl"`）。
 * @returns 可创建时为 true。
 */
function canCreateContext(type: string): boolean {
    try {
        const doc = globalThis.document;
        if (doc == null || typeof doc.createElement !== "function") return false;
        const canvas = doc.createElement("canvas") as HTMLCanvasElement;
        if (canvas == null || typeof canvas.getContext !== "function") return false;
        return canvas.getContext(type) != null;
    } catch {
        return false;
    }
}

/**
 * 收集 GL 诊断信息。
 *
 * 流程：分别探测 webgl2 / webgl1 → 读取 userAgent 与 devicePixelRatio（缺失时给安全
 * 默认值）→ 组装成可直接展示 / 复制的对象。
 *
 * @returns 见 `GlDiagnostics`。
 */
export function collectGlDiagnostics(): GlDiagnostics {
    return {
        webgl2: canCreateContext("webgl2"),
        webgl1: canCreateContext("webgl"),
        userAgent:
            typeof globalThis.navigator?.userAgent === "string"
                ? globalThis.navigator.userAgent
                : "unknown",
        devicePixelRatio:
            typeof globalThis.devicePixelRatio === "number" ? globalThis.devicePixelRatio : 1,
    };
}
