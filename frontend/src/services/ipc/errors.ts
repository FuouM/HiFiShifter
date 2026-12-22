// Errors raised by the IPC layer, shared by every transport.

import { PluginInvokeError } from "../pluginHost";

/** Which transport carried a failed call. */
export type InvokeMode = "plugin" | "tauri" | "ts" | "mock" | "none";

export class BackendInvokeError extends Error {
    public readonly mode: InvokeMode;
    public readonly method: string;
    public readonly args?: unknown;
    /**
     * 失败是否**可恢复**。
     *
     * 【为什么需要它】此前调用方只能拿到一个错误对象，无法区分"稍后重试会好"与
     * "这个会话已经永久结束"。用户报障的 Cubase 场景是后者：后端把同一个终态错误
     * 答了 19,056 次。轮询方据 `terminal` **停止**重试，是这条信息的唯一用途。
     * 分类由插件后端随回执给出（`errorKind`），前端**不解析错误文本**。
     */
    public readonly kind: "terminal" | "transient";
    /**
     * 后端协议码（仅插件模式有值）。
     *
     * 【为什么需要它】`kind` 区分"可重试 / 永久结束"，但说不出是**哪一种**结束。
     * 界面要按码给出不同指引（"关窗重开" vs "宿主尚未接入 ARA"），而按错误文本分支
     * 是被明令禁止的（见 `pluginHost.ts` 的说明）。旧后端不带该字段时为 `null`。
     */
    public readonly code: number | null;

    constructor(params: {
        mode: InvokeMode;
        method: string;
        args?: unknown;
        cause?: unknown;
        kind?: "terminal" | "transient";
        code?: number | null;
    }) {
        super(`Backend invoke failed: ${params.mode}:${params.method}`, {
            cause: params.cause,
        });
        this.name = "BackendInvokeError";
        this.mode = params.mode;
        this.method = params.method;
        this.args = params.args;
        this.kind = params.kind ?? "transient";
        this.code = params.code ?? null;
    }
}

/**
 * 取出后端**原文**（沿 `cause` 链取最内层的一条 message）。
 *
 * 【为什么需要它】`BackendInvokeError.message` 是通用包装（`Backend invoke failed: plugin:x`），
 * 后端真正那句话在 `cause` 里；RTK 的 `miniSerializeError` 又会把 `cause` 丢掉。
 * 需要按文案分类的调用方（见 `features/session/clipEditFailure`）必须在 thunk 里
 * **趁错误还完整**时把原文取出来，随 `rejectWithValue` 一起传下去。
 *
 * 链上出现循环（`error.cause === error`）时立刻停下 —— 诊断信息不值得死循环。
 */
export function backendDetail(error: unknown): string | undefined {
    let current: unknown = error;
    let innermost: string | undefined;
    const seen = new Set<unknown>();
    for (let depth = 0; depth < 8 && current != null; depth += 1) {
        if (typeof current === "string") {
            if (current.trim()) innermost = current.trim();
            break;
        }
        if (typeof current !== "object") break;
        if (seen.has(current)) break;
        seen.add(current);
        const message = (current as { message?: unknown }).message;
        if (typeof message === "string" && message.trim()) {
            innermost = message.trim();
        }
        current = (current as { cause?: unknown }).cause;
    }
    return innermost;
}

/** 从任意错误对象里取出后端给出的分类；非插件错误一律视为 `transient`。 */
export function invokeErrorKind(error: unknown): "terminal" | "transient" {
    if (error instanceof BackendInvokeError) return error.kind;
    if (
        error &&
        typeof error === "object" &&
        "kind" in error &&
        (error as { kind?: unknown }).kind === "terminal"
    ) {
        return "terminal";
    }
    return "transient";
}

/** 从任意错误对象里取出后端协议码；取不到时为 `null`（旧后端 / 非插件错误）。 */
export function invokeErrorCode(error: unknown): number | null {
    if (error instanceof BackendInvokeError) return error.code;
    if (error instanceof PluginInvokeError) return error.code;
    return null;
}
