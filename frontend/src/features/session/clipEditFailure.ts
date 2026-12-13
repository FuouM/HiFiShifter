/**
 * Clip-edit failure classification: backend self-converging vs. needs user action.
 * Unknown text defaults to `permanent`.
 * Design notes: docs/frontend/features/session/clipEditFailure.md
 */
export type ClipEditFailureKind = "transient" | "permanent";

/**
 * 瞬时失败的文案标记（后端会自行收敛，前端不提示）：
 * - 宿主尚未把几何/媒体/身份回流给插件（`…has not caught up` / `is not ready`）；
 * - 插件自己的写回触发的重载窗口（`Conflict: host …`，见会话侧 `editing_session`）；
 * - 重试预算耗尽（`budget exceeded`）——继续提示也无法让用户做任何事；
 * - 编辑租约在编辑期间被撤销（`lease revoked`），下一次操作会重新取得。
 */
const TRANSIENT_MARKERS: readonly string[] = [
    // 单复数都覆盖：`clip … has not caught up` / `both clips … have not caught up`。
    "not caught up",
    "is not ready",
    "not ready",
    "Conflict: host",
    // 【为什么加这一条】后端的提交闸在"宿主在我编辑期间动过"时会报
    // `Conflict: workspace …`（此前是 `Conflict: workspace scope or curves changed`，
    // 现在是 `Conflict: workspace edits could not be rebased`）。两者都是**可重基**的
    // 瞬时状态：后端自己会换基线重放，用户不需要做任何事。此前它落在白名单外，
    // 于是每次"移动 item 后顺手调一下参数"都闪一次"音频块编辑被拒绝" —— 而编辑
    // 其实已经生效。
    "Conflict: workspace",
    "could not be rebased",
    "refresh required",
    "budget exceeded",
    "lease revoked",
    "host PCM unavailable",
    "host model not ready",
];

/** 一次片段编辑失败的**可分类信息**（由 thunk 的 `rejectWithValue` 提供）。 */
export interface ClipEditFailureInput {
    /** 插件协议给出的分类：`terminal` = 会话已结束。 */
    kind?: string;
    /** 通用包装文案（`Backend invoke failed: …`），拿不到后端原文时的兜底。 */
    message?: string;
    /** 后端原文（沿 `cause` 链取到的最内层 message）。 */
    detail?: string;
}

/**
 * 把一次片段编辑失败归类为瞬时或永久。空/未知文案一律按永久处理。
 *
 * 判据顺序：
 * 1. `kind === "terminal"` ⇒ 永久（会话已结束，重试无意义）；
 * 2. 有后端原文就按白名单判 —— 白名单本来就是为这些原文写的；
 * 3. 没有原文（旧后端 / 非插件形态）退回包装文案，仍然匹配不到 ⇒ 永久（保守）。
 *
 * 【为什么不直接按 `kind === "transient"` 静默】协议的 `kind` 只回答"会话是否还能
 * 继续"，**不是**"这条错误该不该给用户看"。`invalid host channel mode` 这类校验失败
 * 同样被判成 transient，按 kind 静默就会把"你的输入不被支持"一起吞掉 —— 比误报更糟。
 */
export function classifyClipEditFailure(input: unknown): ClipEditFailureKind {
    if (typeof input === "string") {
        // 兼容旧调用点：纯字符串按文案判（等价于"没有 kind、没有 detail"）。
        return classifyByText(input);
    }
    if (!input || typeof input !== "object") {
        return "permanent";
    }
    const { kind, message, detail } = input as ClipEditFailureInput;
    if (kind === "terminal") {
        return "permanent";
    }
    return classifyByText(detail ?? message ?? "");
}

function classifyByText(value: unknown): ClipEditFailureKind {
    const text = typeof value === "string" ? value.trim() : "";
    if (!text) {
        return "permanent";
    }
    return TRANSIENT_MARKERS.some((marker) => text.includes(marker)) ? "transient" : "permanent";
}
